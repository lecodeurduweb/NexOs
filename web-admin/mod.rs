//! NexOS Authenticated HTTP/1.1 (:80) & TLS 1.3 HTTPS (:443) Web Admin Server.
//!
//! Exposes live kernel telemetry, scheduler tasks, VFS storage, network stats,
//! RBAC user management, service lifecycle control, and AI Core control endpoints.
//! Serves the NexOS Control (React) static bundle from the VFS (/disk) under /control/*.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::arch::smp;
use crate::arch::timer;
use crate::drivers::dtb;
use crate::filesystem::vfs;
use crate::klog;
use crate::log::{self, LogLevel};
use crate::memory::{heap, phys};
use crate::network::{self, tcp::TcpState, tls::TlsServerConn};
use crate::scheduler;
use crate::security::{
    self, AuthSession, Role, SecurityError, PERM_AI_ADMIN, PERM_MANAGE_SERVICES,
    PERM_READ_METRICS, PERM_WRITE_VFS,
};
use crate::services::{self, RestartPolicy};

// Déclaration du module dashboard pour l'accès à DASHBOARD_HTML
mod dashboard;
use dashboard::DASHBOARD_HTML;

pub fn start() {
    if let Err(e) = services::register_daemon(
        "web-admin",
        "Authenticated HTTP/1.1 (:80) & HTTPS TLS 1.3 (:443) Admin API",
        Some("net-stack"),
        145,
        RestartPolicy::Always,
        0,
        web_admin_worker,
        0,
    ) {
        klog!(LogLevel::Error, "web", "Failed to start web-admin: {}", e);
    }
}

fn web_admin_worker(_: usize) -> ! {
    let http_listener = match network::tcp_listen(80) {
        Some(id) => id,
        None => {
            klog!(LogLevel::Error, "web", "Failed to bind TCP :80");
            scheduler::exit_current();
        }
    };
    let https_listener = network::tcp_listen(443);
    klog!(LogLevel::Info, "web", "HTTP/1.1 Admin server listening on TCP :80");
    if https_listener.is_some() {
        klog!(
            LogLevel::Info,
            "web",
            "HTTPS TLS 1.3 Admin server listening on TCP :443 (TLS_CHACHA20_POLY1305_SHA256 / Ed25519)"
        );
    }

    loop {
        if let Some(sock) = network::tcp_accept(http_listener) {
            handle_http_connection(sock);
        }
        if let Some(hl) = https_listener {
            if let Some(tls_sock) = network::tcp_accept(hl) {
                handle_https_connection(tls_sock);
            }
        }
        services::heartbeat("web-admin");
        scheduler::sleep_ms(10);
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            c => out.push(c),
        }
    }
    out
}

fn url_decode_param(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            let val = ((hi << 4) | lo) as u8;
            if val == 0 || val < 0x20 {
                return None;
            }
            raw.push(val);
            i += 3;
        } else if bytes[i] == b'+' {
            raw.push(b' ');
            i += 1;
        } else {
            if bytes[i] == 0 || bytes[i] < 0x20 {
                return None;
            }
            raw.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(raw).ok()
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<String> {
    for kv in query.split('&') {
        if let Some((k, v)) = kv.split_once('=') {
            if k == key {
                return url_decode_param(v);
            }
        }
    }
    None
}

fn parse_content_length(hdr_str: &str) -> Result<usize, ()> {
    for line in hdr_str.split("\r\n").skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                return v.trim().parse::<usize>().map_err(|_| ());
            }
        }
    }
    Ok(0)
}

/// Map a NexOS Control URL asset ("index.html", "app.js") to its FAT32 8.3
/// name on the boot partition ("/disk/INDEX.HTM", "/disk/APP.JS").
fn control_vfs_path(rel: &str) -> String {
    let (base, ext) = rel.split_once('.').unwrap_or((rel, ""));
    let base8: String = base.chars().take(8).map(|c| c.to_ascii_uppercase()).collect();
    let mut name = String::with_capacity(16);
    name.push_str(&base8);
    if !ext.is_empty() {
        name.push('.');
        let ext3: String = ext.chars().take(3).map(|c| c.to_ascii_uppercase()).collect();
        name.push_str(&ext3);
    }
    format!("/disk/{}", name)
}

fn mime_for(path: &str) -> &'static str {
    if path.ends_with(".HTM") || path.ends_with(".HTML") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".JS") {
        "text/javascript; charset=utf-8"
    } else if path.ends_with(".CSS") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".SVG") {
        "image/svg+xml"
    } else if path.ends_with(".PNG") {
        "image/png"
    } else if path.ends_with(".ICO") {
        "image/x-icon"
    } else if path.ends_with(".JSON") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}

/// Serve a NexOS Control static asset from the VFS boot partition.
/// The bundle is only a shell: every data call still goes through the
/// authenticated /api/v1/* endpoints, so no kernel data leaks unauthenticated.
fn serve_control_asset(rel: &str) -> Vec<u8> {
    if rel.is_empty() || rel.contains("..") || rel.contains('/') || rel.contains('\\') {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"bad_path\"}\n",
        );
    }
    let vfs_path = control_vfs_path(rel);
    match vfs::read_file(&vfs_path) {
        Ok(data) => http_response(
            "200 OK",
            mime_for(&vfs_path),
            Some("Cache-Control: no-store\r\n"),
            &data,
        ),
        Err(_) => http_response(
            "404 Not Found",
            "application/json",
            None,
            b"{\"error\":\"not_found\"}\n",
        ),
    }
}

fn handle_http_connection(sock: usize) {
    let mut req_buf = alloc::vec![0u8; 4096];
    let mut total = 0usize;
    let mut hdr_end: Option<usize> = None;

    for _ in 0..35 {
        let n = network::tcp_recv(sock, &mut req_buf[total..]);
        if n > 0 {
            total += n;
            if hdr_end.is_none() {
                if let Some(pos) = req_buf[..total].windows(4).position(|w| w == b"\r\n\r\n") {
                    hdr_end = Some(pos);
                    if pos >= 2048 {
                        break;
                    }
                    if let Ok(hdr_str) = core::str::from_utf8(&req_buf[..pos]) {
                        if let Ok(cl) = parse_content_length(hdr_str) {
                            if pos + 4 + cl <= total {
                                break;
                            }
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            } else if let Some(pos) = hdr_end {
                if let Ok(hdr_str) = core::str::from_utf8(&req_buf[..pos]) {
                    if let Ok(cl) = parse_content_length(hdr_str) {
                        if pos + 4 + cl <= total {
                            break;
                        }
                    }
                }
            }
            if total >= req_buf.len() {
                break;
            }
        }
        if matches!(
            network::tcp_state(sock),
            None | Some(TcpState::Closed | TcpState::CloseWait)
        ) && total > 0
        {
            break;
        }
        scheduler::sleep_ms(10);
    }

    if total > 0 {
        let resp = process_raw_http(&req_buf[..total], hdr_end, false);
        network::tcp_send(sock, &resp);
        scheduler::sleep_ms(if resp.len() > 4096 { 40 } else { 20 });
    }
    network::tcp_close(sock);
}

fn handle_https_connection(sock: usize) {
    let Some(mut tls) = TlsServerConn::handshake_accept(sock) else {
        network::tcp_close(sock);
        return;
    };

    let mut req_buf = Vec::new();
    let mut hdr_end: Option<usize> = None;

    for _ in 0..8 {
        let Some(chunk) = tls.read_app_data(350) else {
            break;
        };
        req_buf.extend_from_slice(&chunk);
        if hdr_end.is_none() {
            if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                hdr_end = Some(pos);
                if pos >= 2048 || req_buf.len() > 8192 {
                    break;
                }
                if let Ok(hdr_str) = core::str::from_utf8(&req_buf[..pos]) {
                    if let Ok(cl) = parse_content_length(hdr_str) {
                        if pos + 4 + cl <= req_buf.len() {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            } else if req_buf.len() >= 2048 {
                break;
            }
        } else if let Some(pos) = hdr_end {
            if let Ok(hdr_str) = core::str::from_utf8(&req_buf[..pos]) {
                if let Ok(cl) = parse_content_length(hdr_str) {
                    if pos + 4 + cl <= req_buf.len() {
                        break;
                    }
                }
            }
        }
    }

    if !req_buf.is_empty() {
        let resp = process_raw_http(&req_buf, hdr_end, true);
        tls.write_app_data(&resp);
        scheduler::sleep_ms(if resp.len() > 4096 { 40 } else { 15 });
    }
    tls.close();
}

fn process_raw_http(buf: &[u8], hdr_end: Option<usize>, is_tls: bool) -> Vec<u8> {
    let Some(pos) = hdr_end else {
        return if buf.len() >= 2048 {
            http_response(
                "413 Payload Too Large",
                "application/json",
                None,
                b"{\"error\":\"request_too_large\"}\n",
            )
        } else {
            http_response(
                "400 Bad Request",
                "application/json",
                None,
                b"{\"error\":\"incomplete_request\"}\n",
            )
        };
    };

    if pos >= 2048 {
        return http_response(
            "413 Payload Too Large",
            "application/json",
            None,
            b"{\"error\":\"request_too_large\"}\n",
        );
    }

    let Ok(hdr_str) = core::str::from_utf8(&buf[..pos]) else {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"invalid_utf8\"}\n",
        );
    };
    let body = &buf[pos + 4..];
    dispatch_http_request(hdr_str, body, is_tls)
}

fn extract_json_str(body_str: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let idx = body_str.find(&needle)?;
    let rest = &body_str[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut esc = false;
    for ch in after[1..].chars() {
        if esc {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                c => out.push(c),
            }
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_json_uint(body_str: &str, key: &str) -> Result<Option<u64>, ()> {
    let needle = format!("\"{}\"", key);
    let Some(idx) = body_str.find(&needle) else {
        return Ok(None);
    };
    let rest = &body_str[idx + needle.len()..];
    let Some(colon) = rest.find(':') else {
        return Err(());
    };
    let after = rest[colon + 1..].trim_start();
    let (value, suffix) = if let Some(quoted) = after.strip_prefix('"') {
        let Some(end) = quoted.find('"') else {
            return Err(());
        };
        (&quoted[..end], &quoted[end + 1..])
    } else {
        let end = after
            .find(|ch: char| !ch.is_ascii_digit())
            .unwrap_or(after.len());
        (&after[..end], &after[end..])
    };
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || !matches!(suffix.trim_start().chars().next(), Some(',') | Some('}'))
    {
        return Err(());
    }
    value.parse::<u64>().map(Some).map_err(|_| ())
}

fn dispatch_http_request(hdr_str: &str, body_bytes: &[u8], is_tls: bool) -> Vec<u8> {
    let mut lines = hdr_str.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let Some(method) = parts.next() else {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"bad_request_line\"}\n",
        );
    };
    let Some(full_path) = parts.next() else {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"missing_target\"}\n",
        );
    };
    let Some(version) = parts.next() else {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"missing_http_version\"}\n",
        );
    };
    if parts.next().is_some() || !version.starts_with("HTTP/1.") {
        return http_response(
            "400 Bad Request",
            "application/json",
            None,
            b"{\"error\":\"unsupported_http_version\"}\n",
        );
    }
    let (path, query) = full_path.split_once('?').unwrap_or((full_path, ""));

    let mut auth_header: Option<&str> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else {
            return http_response(
                "400 Bad Request",
                "application/json",
                None,
                b"{\"error\":\"malformed_header\"}\n",
            );
        };
        if k.eq_ignore_ascii_case("authorization") {
            auth_header = Some(v.trim());
        } else if k.eq_ignore_ascii_case("content-length") {
            match v.trim().parse::<usize>() {
                Ok(len) if len <= 2048 => {}
                Ok(_) => {
                    return http_response(
                        "413 Payload Too Large",
                        "application/json",
                        None,
                        b"{\"error\":\"content_too_large\"}\n",
                    );
                }
                Err(_) => {
                    return http_response(
                        "400 Bad Request",
                        "application/json",
                        None,
                        b"{\"error\":\"invalid_content_length\"}\n",
                    );
                }
            }
        }
    }

    let body_str = core::str::from_utf8(body_bytes).unwrap_or("");

    // Public bootstrap & UI routes (zero kernel telemetry exposed without authentication)
    match (method, path) {
        ("GET", "/") => {
            return http_response("200 OK", "text/html; charset=utf-8", None, DASHBOARD_HTML);
        }
        ("GET", "/control") | ("GET", "/control/") => {
            // NexOS Control entry point: serve the React bundle index from the
            // boot partition; fall back to the embedded dashboard if absent.
            return match vfs::read_file("/disk/INDEX.HTM") {
                Ok(data) => http_response(
                    "200 OK",
                    "text/html; charset=utf-8",
                    Some("Cache-Control: no-store\r\n"),
                    &data,
                ),
                Err(_) => http_response("200 OK", "text/html; charset=utf-8", None, DASHBOARD_HTML),
            };
        }
        ("GET", p) if p.starts_with("/control/") => {
            return serve_control_asset(&p["/control/".len()..]);
        }
        ("GET", "/api/v1/setup/status") => {
            let body = format!(
                "{{\"needs_setup\":{},\"csprng_seeded\":{},\"csprng_source\":\"{}\"}}\n",
                security::needs_setup(),
                security::csprng::is_seeded(),
                security::csprng::source_name()
            );
            return http_response("200 OK", "application/json", None, body.as_bytes());
        }
        ("POST", "/api/v1/setup") => {
            if !security::needs_setup() {
                return http_response(
                    "409 Conflict",
                    "application/json",
                    None,
                    b"{\"error\":\"setup_locked\"}\n",
                );
            }
            let tok = query_param(query, "token")
                .or_else(|| extract_json_str(body_str, "token"))
                .or_else(|| extract_json_str(body_str, "setup_token"));
            let uname = query_param(query, "username")
                .or_else(|| query_param(query, "user"))
                .or_else(|| extract_json_str(body_str, "username"))
                .or_else(|| extract_json_str(body_str, "user"));
            let pass = query_param(query, "password")
                .or_else(|| query_param(query, "pass"))
                .or_else(|| extract_json_str(body_str, "password"))
                .or_else(|| extract_json_str(body_str, "pass"));
            let (Some(t), Some(u), Some(p)) = (tok, uname, pass) else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"missing_token_username_or_password\"}\n",
                );
            };
            return match security::complete_initial_setup_with_token(&t, &u, &p) {
                Ok(()) => {
                    let body = format!(
                        "{{\"status\":\"setup_complete\",\"username\":\"{}\",\"role\":\"admin\"}}\n",
                        json_escape(&u)
                    );
                    http_response("201 Created", "application/json", None, body.as_bytes())
                }
                Err(SecurityError::AlreadyExists) => http_response(
                    "409 Conflict",
                    "application/json",
                    None,
                    b"{\"error\":\"setup_locked\"}\n",
                ),
                Err(SecurityError::InvalidInput) => http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"invalid_username_or_password\"}\n",
                ),
                Err(_) => http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"invalid_setup_token\"}\n",
                ),
            };
        }
        (_, "/api/v1/setup/status") => {
            return http_response(
                "405 Method Not Allowed",
                "application/json",
                Some("Allow: GET\r\n"),
                b"{\"error\":\"method_not_allowed\"}\n",
            );
        }
        (_, "/api/v1/setup") => {
            return http_response(
                "405 Method Not Allowed",
                "application/json",
                Some("Allow: POST\r\n"),
                b"{\"error\":\"method_not_allowed\"}\n",
            );
        }
        _ => {}
    }

    let session: AuthSession = match auth_header.map(security::authenticate_http_header) {
        Some(Ok(s)) => s,
        Some(Err(SecurityError::AccountLocked)) => {
            return http_response(
                "429 Too Many Requests",
                "application/json",
                Some("Retry-After: 2\r\n"),
                b"{\"error\":\"account_locked\"}\n",
            );
        }
        Some(Err(_)) => {
            security::record_http_auth_fail("invalid_authorization");
            return http_response(
                "401 Unauthorized",
                "application/json",
                Some("WWW-Authenticate: Basic realm=\"NexOS Admin\"\r\n"),
                b"{\"error\":\"unauthorized\"}\n",
            );
        }
        None => {
            security::record_http_auth_fail("missing_authorization");
            return http_response(
                "401 Unauthorized",
                "application/json",
                Some("WWW-Authenticate: Basic realm=\"NexOS Admin\"\r\n"),
                b"{\"error\":\"unauthorized\"}\n",
            );
        }
    };

    if security::authorize(&session, PERM_READ_METRICS, "http_read").is_err() {
        return http_response(
            "403 Forbidden",
            "application/json",
            None,
            b"{\"error\":\"forbidden\"}\n",
        );
    }

    http_response("404 Not Found", "text/plain", None, b"Not found\n")
}

fn http_response(
    status: &str,
    content_type: &str,
    extra_hdrs: Option<&str>,
    body: &[u8],
) -> Vec<u8> {
    let hdr = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
        status,
        content_type,
        body.len(),
        extra_hdrs.unwrap_or("")
    );
    let mut out = Vec::with_capacity(hdr.len() + body.len());
    out.extend_from_slice(hdr.as_bytes());
    out.extend_from_slice(body);
    out
}
