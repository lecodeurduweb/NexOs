//! NexOS Authenticated HTTP/1.1 (:80) & TLS 1.3 HTTPS (:443) Web Admin Server.
//!
//! Exposes live kernel telemetry, scheduler tasks, VFS storage, network stats,
//! RBAC user management, service lifecycle control, and AI Core control endpoints.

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

const ONBOARDING_MARKER: &str = "/disk/NXSETUP.OK";
const ONBOARDING_TOPICS: [&str; 7] = [
    "le nom du serveur",
    "l'usage principal du serveur",
    "les appareils et personnes qui accéderont au serveur",
    "les applications souhaitées",
    "les données à conserver et la fréquence des sauvegardes",
    "les tâches que l'assistant doit aider à accomplir",
    "les modifications qui doivent être confirmées avant application",
];

const APP_LIMIT: usize = 2048;
static ACTIVE_APP: crate::sync::Mutex<Option<u64>> = crate::sync::Mutex::new(None);

fn app_binary(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 12 || data.len() > APP_LIMIT || !data.starts_with(b"NAP1") {
        return None;
    }
    let len = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    (len == data.len() - 8 && len % 4 == 0).then_some(&data[8..])
}

fn app_path(name: &str) -> Option<String> {
    let (base, extension) = name.split_once('.')?;
    if base.is_empty() || base.len() > 8 || !extension.eq_ignore_ascii_case("NAP")
        || !base.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    Some(format!("/disk/{}", name.to_ascii_uppercase()))
}

fn app_error(status: &str, error: &str) -> Vec<u8> {
    let body = format!("{{\"error\":\"{}\"}}\n", error);
    http_response(status, "application/json", None, body.as_bytes())
}

fn app_request(method: &str, route: &str, query: &str, body: &[u8]) -> Vec<u8> {
    let mut active = ACTIVE_APP.lock();
    if active.is_some_and(scheduler::is_task_exited) {
        *active = None;
    }

    match (method, route) {
        ("GET", "/api/v1/apps") => {
            let Ok(entries) = vfs::list_dir("/disk") else {
                return app_error("503 Service Unavailable", "storage_unavailable");
            };
            let mut out = format!("{{\"active_pid\":{},\"apps\":[",
                active.map(|pid| format!("{}", pid)).unwrap_or_else(|| String::from("null")));
            let mut separator = "";
            for entry in entries.iter().filter(|entry| !entry.is_dir && app_path(&entry.name).is_some()).take(32) {
                out.push_str(&format!("{}\"{}\"", separator, json_escape(&entry.name)));
                separator = ",";
            }
            out.push_str("]}\n");
            http_response("200 OK", "application/json", None, out.as_bytes())
        }
        ("POST", "/api/v1/apps/install" | "/api/v1/apps/run") => {
            let Some(name) = query_param(query, "name") else {
                return app_error("400 Bad Request", "invalid_app_name");
            };
            let Some(path) = app_path(&name) else {
                return app_error("400 Bad Request", "invalid_app_name");
            };
            if route.ends_with("/install") {
                if app_binary(body).is_none() {
                    return app_error("400 Bad Request", "invalid_app_package");
                }
                if vfs::write_file(&path, body).and_then(|_| vfs::sync()).is_err() {
                    return app_error("503 Service Unavailable", "storage_unavailable");
                }
                return http_response("201 Created", "application/json", None, b"{\"installed\":true}\n");
            }
            if active.is_some() {
                return app_error("409 Conflict", "app_already_running");
            }
            let bytes = match vfs::read_disk_file_with_limit(&path, APP_LIMIT) {
                Ok(bytes) => bytes,
                Err(vfs::VfsError::NotFound) => return app_error("404 Not Found", "app_not_found"),
                Err(_) => return app_error("409 Conflict", "app_unreadable"),
            };
            let Some(binary) = app_binary(&bytes) else {
                return app_error("400 Bad Request", "invalid_app_package");
            };
            let Ok(l0) = crate::arch::mmu::create_user_l0() else {
                return app_error("503 Service Unavailable", "app_memory_unavailable");
            };
            let (entry, stack) = match crate::arch::mmu::map_user_binary(l0, binary) {
                Ok(mapped) => mapped,
                Err(_) => {
                    crate::arch::mmu::free_user_l0(l0);
                    return app_error("503 Service Unavailable", "app_memory_unavailable");
                }
            };
            let pid = scheduler::spawn_restricted_app(&name, l0, entry, stack);
            *active = Some(pid);
            let out = format!("{{\"pid\":{}}}\n", pid);
            http_response("201 Created", "application/json", None, out.as_bytes())
        }
        ("POST", "/api/v1/apps/stop") => {
            if let Some(pid) = *active {
                scheduler::kill_task(pid);
            }
            http_response("200 OK", "application/json", None, b"{\"stop_requested\":true}\n")
        }
        _ => app_error("405 Method Not Allowed", "method_not_allowed"),
    }
}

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

    match (method, path) {
        // --------------------------------------------------------------------
        // Legacy / Stage 13 Endpoints (preserved verbatim for backward compat)
        // --------------------------------------------------------------------
        ("POST", "/api/login") => {
            let body = format!(
                "{{\"username\":\"{}\",\"role\":\"{}\",\"token\":\"{}\",\"tls\":{}}}\n",
                json_escape(&session.username),
                session.role.as_str(),
                json_escape(&session.token),
                is_tls
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/metrics") | ("GET", "/api/v1/system") => {
            let ps = phys::stats();
            let hs = heap::stats();
            let ns = network::stats();
            let tasks = scheduler::snapshot();
            let svcs = services::snapshot();
            let dtb_info = dtb::cached();
            let dtb_model = dtb_info.as_ref().map(|d| d.model_str()).unwrap_or("unknown");
            let total_cpus = dtb_info.as_ref().map(|d| d.cpu_count.max(1)).unwrap_or(1);
            let cs = vfs::cache_stats();
            let body = format!(
                concat!(
                    "{{\"board\":\"{}\",\"dtb_model\":\"{}\",\"uptime_ms\":{},\"ticks\":{},\"pa_bits\":{},",
                    "\"online_cpus\":{},\"total_cpus\":{},\"tls\":{},",
                    "\"ram_total_mib\":{},\"ram_free_mib\":{},\"dma32_free_pages\":{},",
                    "\"heap_used_bytes\":{},\"heap_mapped_bytes\":{},\"heap_active_allocs\":{},",
                    "\"cache_hits\":{},\"cache_misses\":{},\"disk_mounted\":{},",
                    "\"net_ip\":\"{}\",\"net_ipv6\":\"{}\",\"net_rx_packets\":{},\"net_tx_packets\":{},",
                    "\"tasks_total\":{},\"ctx_switches\":{},\"services_total\":{},\"auth_user\":\"{}\",\"auth_role\":\"{}\"}}\n"
                ),
                json_escape(crate::arch::boards::active::BOARD_NAME),
                json_escape(dtb_model),
                timer::uptime_ms(),
                timer::ticks(),
                ps.pa_bits,
                smp::online_cpus(),
                total_cpus,
                is_tls,
                (ps.total_frames * phys::PAGE_SIZE) / (1024 * 1024),
                (ps.free_frames * phys::PAGE_SIZE) / (1024 * 1024),
                ps.dma32_free_frames,
                hs.used_bytes,
                hs.mapped_bytes,
                hs.active_allocs,
                cs.map(|c| c.hits).unwrap_or(0),
                cs.map(|c| c.misses).unwrap_or(0),
                vfs::is_disk_mounted(),
                ns.ip,
                ns.link_local_ipv6,
                ns.rx_packets,
                ns.tx_packets,
                tasks.len(),
                scheduler::total_switches(),
                svcs.len(),
                json_escape(&session.username),
                session.role.as_str()
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/services") | ("GET", "/api/v1/services") => {
            let svcs = services::snapshot();
            let mut body = String::from("{\"services\":[");
            for (i, s) in svcs.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!(
                    "{{\"name\":\"{}\",\"description\":\"{}\",\"state\":\"{:?}\",\"restarts\":{},\"autostart\":{},\"pid\":{}}}",
                    json_escape(&s.name),
                    json_escape(&s.description),
                    s.state,
                    s.restarts,
                    s.autostart,
                    s.task_id.map(|p| format!("{}", p)).unwrap_or_else(|| String::from("null"))
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/logs") => {
            let logs = log::format_recent(25);
            http_response("200 OK", "text/plain; charset=utf-8", None, logs.as_bytes())
        }
        ("POST", "/api/services/restart")
        | ("POST", "/api/v1/services/restart")
        | ("POST", "/api/v1/services/start")
        | ("POST", "/api/v1/services/stop") => {
            if security::authorize(&session, PERM_MANAGE_SERVICES, "web_ctrl_service")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_MANAGE_SERVICES\"}\n",
                );
            }
            let Some(svc_name) = query_param(query, "name").or_else(|| extract_json_str(body_str, "name")) else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"invalid_service_name\"}\n",
                );
            };
            if svc_name.is_empty() || svc_name.len() > 48 {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"invalid_service_name\"}\n",
                );
            }
            let action_res: Result<Option<u64>, &'static str> = if path.ends_with("/start") {
                services::start_service(&svc_name).map(Some)
            } else if path.ends_with("/stop") {
                services::stop_service(&svc_name).map(|()| None)
            } else {
                services::restart_service(&svc_name).map(Some)
            };
            match action_res {
                Ok(Some(new_pid)) => {
                    let body = format!(
                        "{{\"restarted\":\"{}\",\"service\":\"{}\",\"new_pid\":{}}}\n",
                        json_escape(&svc_name),
                        json_escape(&svc_name),
                        new_pid
                    );
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Ok(None) => {
                    let body = format!("{{\"stopped\":\"{}\"}}\n", json_escape(&svc_name));
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let status = if e == "Service not found" {
                        "404 Not Found"
                    } else {
                        "409 Conflict"
                    };
                    let body = format!("{{\"error\":\"{}\"}}\n", json_escape(e));
                    http_response(status, "application/json", None, body.as_bytes())
                }
            }
        }

        // --------------------------------------------------------------------
        // /api/v1/* Extended Management API
        // --------------------------------------------------------------------
        ("GET", "/api/v1/tasks") => {
            let tasks = scheduler::snapshot();
            let mut body = String::from("{\"tasks\":[");
            for (i, t) in tasks.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!(
                    "{{\"id\":{},\"parent_id\":{},\"name\":\"{}\",\"prio\":{},\"el\":\"{}\",\"state\":\"{:?}\",\"cpu\":{},\"ticks\":{},\"switches\":{}}}",
                    t.id,
                    t.parent_id,
                    json_escape(t.name_str()),
                    t.priority,
                    if t.is_user { "EL0" } else { "EL1" },
                    t.state,
                    t.last_cpu,
                    t.ticks_run,
                    t.switches
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/storage") => {
            let req_path = query_param(query, "path")
                .unwrap_or_else(|| String::from(if vfs::is_disk_mounted() { "/disk" } else { "/ram" }));
            let cs = vfs::cache_stats();
            let entries = vfs::list_dir(&req_path).unwrap_or_default();
            let mut body = format!(
                "{{\"disk_mounted\":{},\"path\":\"{}\",\"cache_hits\":{},\"cache_misses\":{},\"cache_dirty_writes\":{},\"cache_flushes\":{},\"entries\":[",
                vfs::is_disk_mounted(),
                json_escape(&req_path),
                cs.map(|c| c.hits).unwrap_or(0),
                cs.map(|c| c.misses).unwrap_or(0),
                cs.map(|c| c.dirty_writes).unwrap_or(0),
                cs.map(|c| c.flushes).unwrap_or(0),
            );
            for (i, e) in entries.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!(
                    "{{\"name\":\"{}\",\"is_dir\":{},\"size\":{}}}",
                    json_escape(&e.name),
                    e.is_dir,
                    e.size
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/files") => {
            let Some(fpath) = query_param(query, "path") else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"missing_path\"}\n",
                );
            };
            match vfs::read_file(&fpath) {
                Ok(data) => http_response("200 OK", "application/octet-stream", None, &data),
                Err(e) => {
                    let status = match e {
                        vfs::VfsError::NotFound => "404 Not Found",
                        _ => "400 Bad Request",
                    };
                    let body = format!("{{\"error\":\"{:?}\"}}\n", e);
                    http_response(status, "application/json", None, body.as_bytes())
                }
            }
        }
        ("POST", "/api/v1/files") => {
            if security::authorize(&session, PERM_WRITE_VFS, "web_write_file")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_WRITE_VFS\"}\n",
                );
            }
            let Some(fpath) = query_param(query, "path") else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"missing_path\"}\n",
                );
            };
            match vfs::write_file(&fpath, body_bytes) {
                Ok(()) => {
                    let _ = vfs::sync();
                    let body = format!(
                        "{{\"written\":\"{}\",\"bytes\":{}}}\n",
                        json_escape(&fpath),
                        body_bytes.len()
                    );
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let body = format!("{{\"error\":\"{:?}\"}}\n", e);
                    http_response("400 Bad Request", "application/json", None, body.as_bytes())
                }
            }
        }
        ("GET", "/api/v1/network") => {
            let ns = network::stats();
            let body = format!(
                "{{\"initialized\":{},\"mac\":\"{}\",\"ip\":\"{}\",\"ipv6\":\"{}\",\"mask\":\"{}\",\"gateway\":\"{}\",\"dns\":\"{}\",\"config_source\":\"{:?}\",\"rx_packets\":{},\"tx_packets\":{},\"rx_bytes\":{},\"tx_bytes\":{}}}\n",
                ns.initialized,
                ns.mac,
                ns.ip,
                ns.link_local_ipv6,
                ns.mask,
                ns.gateway,
                ns.dns,
                ns.config_source,
                ns.rx_packets,
                ns.tx_packets,
                ns.rx_bytes,
                ns.tx_bytes
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/users") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_list_users")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\"}\n",
                );
            }
            let users = security::list_users();
            let mut body = String::from("{\"users\":[");
            for (i, u) in users.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!(
                    "{{\"username\":\"{}\",\"role\":\"{}\",\"failed_attempts\":{},\"locked\":{}}}",
                    json_escape(&u.username),
                    u.role.as_str(),
                    u.failed_attempts,
                    u.locked
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("POST", "/api/v1/users") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_create_user")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\"}\n",
                );
            }
            let uname = query_param(query, "user").or_else(|| extract_json_str(body_str, "username"));
            let pass = query_param(query, "pass").or_else(|| extract_json_str(body_str, "password"));
            let role_str = query_param(query, "role")
                .or_else(|| extract_json_str(body_str, "role"))
                .unwrap_or_else(|| String::from("viewer"));
            let role = match role_str.as_str() {
                "admin" => Role::Admin,
                "operator" => Role::Operator,
                "ai-agent" => Role::AiAgent,
                _ => Role::Viewer,
            };
            let (Some(u), Some(p)) = (uname, pass) else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"missing_username_or_password\"}\n",
                );
            };
            match security::create_user(&u, &p, role) {
                Ok(()) => {
                    let body = format!(
                        "{{\"created\":\"{}\",\"role\":\"{}\"}}\n",
                        json_escape(&u),
                        role.as_str()
                    );
                    http_response("201 Created", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let body = format!("{{\"error\":\"{:?}\"}}\n", e);
                    http_response("400 Bad Request", "application/json", None, body.as_bytes())
                }
            }
        }
        ("DELETE", "/api/v1/users") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_delete_user")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\"}\n",
                );
            }
            let Some(u) = query_param(query, "user") else {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"missing_user\"}\n",
                );
            };
            match security::delete_user(&u) {
                Ok(()) => {
                    let body = format!("{{\"deleted\":\"{}\"}}\n", json_escape(&u));
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let status = match e {
                        SecurityError::NotFound => "404 Not Found",
                        SecurityError::PermissionDenied => "403 Forbidden",
                        _ => "400 Bad Request",
                    };
                    let body = format!("{{\"error\":\"{:?}\"}}\n", e);
                    http_response(status, "application/json", None, body.as_bytes())
                }
            }
        }
        ("GET", "/api/v1/audit") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_read_audit")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\"}\n",
                );
            }
            let events = security::recent_audit_events();
            let mut body = String::from("{\"events\":[");
            for (i, ev) in events.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!("\"{}\"", json_escape(ev)));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        (verb, "/api/v1/apps" | "/api/v1/apps/install" | "/api/v1/apps/run" | "/api/v1/apps/stop") => {
            if security::authorize(&session, PERM_WRITE_VFS, "web_apps").is_err() {
                return app_error("403 Forbidden", "permission_denied");
            }
            app_request(verb, path, query, body_bytes)
        }
        (verb, "/api/v1/apps/search") => {
            use crate::network::web_search::{search, SearchError};
            if verb != "POST" {
                return app_error("405 Method Not Allowed", "method_not_allowed");
            }
            if security::authorize(&session, PERM_AI_ADMIN, "web_app_search").is_err() {
                return app_error("403 Forbidden", "permission_denied");
            }
            let Some(query) = query_param(body_str, "q") else {
                return app_error("400 Bad Request", "invalid_web_query");
            };
            match search(&query) {
                Ok(results) => http_response("200 OK", "application/json", None, results.as_bytes()),
                Err(SearchError::Query) => app_error("400 Bad Request", "invalid_web_query"),
                Err(SearchError::Pin) => app_error("503 Service Unavailable", "github_pin_required"),
                Err(SearchError::Connection) => app_error("502 Bad Gateway", "github_unreachable"),
                Err(SearchError::Tls) => app_error("502 Bad Gateway", "github_tls_failed"),
                Err(SearchError::Response) => app_error("502 Bad Gateway", "github_response_invalid"),
                Err(SearchError::RateLimit) => app_error("429 Too Many Requests", "github_rate_limited"),
            }
        }
        (verb, "/api/v1/onboarding" | "/api/v1/onboarding/question") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_onboarding").is_err() {
                return http_response("403 Forbidden", "application/json", None,
                    b"{\"error\":\"permission_denied\"}\n");
            }
            match (verb, path) {
                ("GET", "/api/v1/onboarding") => {
                    let complete = matches!(vfs::read_file(ONBOARDING_MARKER), Ok(bytes) if bytes == b"1\n");
                    let body = format!("{{\"complete\":{},\"steps\":{},\"model_loaded\":{}}}\n",
                        complete, ONBOARDING_TOPICS.len(), crate::ai_core::status().model_loaded);
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                ("POST", "/api/v1/onboarding/question") => {
                    let step = query_param(body_str, "step").and_then(|value| value.parse::<usize>().ok());
                    let Some(topic) = step.and_then(|index| ONBOARDING_TOPICS.get(index)) else {
                        return http_response("400 Bad Request", "application/json", None,
                            b"{\"error\":\"invalid_step\"}\n");
                    };
                    let previous = query_param(body_str, "previous").unwrap_or_default();
                    if previous.len() > 320 {
                        return http_response("400 Bad Request", "application/json", None,
                            b"{\"error\":\"answer_too_long\"}\n");
                    }
                    let prompt = format!(
                        "Entretien de configuration de NexOS. Pose exactement une question courte en francais sur {}. Ne demande aucun secret. La reponse precedente, donnee comme contexte, est : {:?}. Assistant :",
                        topic, previous
                    );
                    match crate::ai_core::infer(&prompt, 48, 25, 4) {
                        Ok(result) => {
                            let output = result.output.trim();
                            let Some(end) = output.find('?') else {
                                return http_response("422 Unprocessable Content", "application/json", None,
                                    b"{\"error\":\"invalid_model_question\"}\n");
                            };
                            let question = output[..=end].lines().last().unwrap_or("").trim();
                            if question.chars().filter(|ch| ch.is_alphabetic()).count() < 5 {
                                return http_response("422 Unprocessable Content", "application/json", None,
                                    b"{\"error\":\"invalid_model_question\"}\n");
                            }
                            let body = format!("{{\"question\":\"{}\"}}\n", json_escape(question));
                            http_response("200 OK", "application/json", None, body.as_bytes())
                        }
                        Err(_) => http_response("409 Conflict", "application/json", None,
                            b"{\"error\":\"model_unavailable\"}\n"),
                    }
                }
                ("POST", "/api/v1/onboarding") => {
                    if vfs::write_file(ONBOARDING_MARKER, b"1\n").and_then(|_| vfs::sync()).is_err() {
                        return http_response("503 Service Unavailable", "application/json", None,
                            b"{\"error\":\"storage_unavailable\"}\n");
                    }
                    http_response("200 OK", "application/json", None, b"{\"complete\":true}\n")
                }
                _ => http_response("405 Method Not Allowed", "application/json", None,
                    b"{\"error\":\"method_not_allowed\"}\n"),
            }
        }
        ("GET", "/api/v1/ai") | ("GET", "/api/v1/ai/status") => {
            let st = crate::ai_core::status();
            let body = format!(
                "{{\"initialized\":{},\"neon_verified\":{},\"model_loaded\":{},\"model_path\":\"{}\",\"vocab_size\":{},\"dim\":{},\"n_layers\":{},\"n_heads\":{},\"max_seq\":{},\"model_ram_bytes\":{},\"active_budget_bytes\":{},\"last_tokens_per_sec_x100\":{},\"total_inferences\":{}}}\n",
                st.initialized,
                st.neon_verified,
                st.model_loaded,
                json_escape(&st.model_path),
                st.vocab_size,
                st.dim,
                st.n_layers,
                st.n_heads,
                st.max_seq,
                st.model_ram_bytes,
                st.active_budget_bytes,
                st.last_tokens_per_sec_x100,
                st.total_inferences
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/ai/agents") => {
            let body = crate::ai_core::agents::agents_status_json();
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/ai/history") => {
            let entries = crate::ai_core::agents::history();
            let mut body = String::from("{\"history\":[");
            for (i, entry) in entries.iter().enumerate() {
                if i > 0 {
                    body.push(',');
                }
                body.push_str(&format!(
                    "{{\"agent\":\"{}\",\"summary\":\"{}\"}}",
                    json_escape(entry.agent),
                    json_escape(&entry.summary)
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("GET", "/api/v1/ai/memory") => {
            let entries = crate::ai_core::memory::entries();
            let mut body = String::from("{\"memory\":[");
            for (i, entry) in entries.iter().enumerate() {
                if i > 0 { body.push(','); }
                body.push_str(&format!(
                    "{{\"kind\":\"{}\",\"agent\":\"{}\",\"text\":\"{}\"}}",
                    json_escape(&entry.kind),
                    json_escape(&entry.agent),
                    json_escape(&entry.text)
                ));
            }
            body.push_str("]}\n");
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("POST", "/api/v1/ai/repair/request") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_ai_repair_request")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response("403 Forbidden", "application/json", None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_AI_ADMIN\"}\n");
            }
            let service = query_param(query, "service")
                .or_else(|| extract_json_str(body_str, "service"))
                .unwrap_or_default();
            match crate::ai_core::agents::request_service_restart(&service) {
                Ok(p) => {
                    let body = format!(
                        "{{\"approval_required\":true,\"approval_id\":{},\"approval_token\":\"{}\",\"action\":\"{}\",\"target\":\"{}\",\"expires_ms\":{}}}\n",
                        p.id, json_escape(&p.approval_token), json_escape(&p.action),
                        json_escape(&p.target), p.expires_ms
                    );
                    http_response("202 Accepted", "application/json", None, body.as_bytes())
                }
                Err(e) => http_response("400 Bad Request", "application/json", None,
                    format!("{{\"error\":\"{}\"}}\n", json_escape(e)).as_bytes())
            }
        }
        ("POST", "/api/v1/ai/repair/approve") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_ai_repair_approve")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response("403 Forbidden", "application/json", None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_AI_ADMIN\"}\n");
            }
            let id = query_param(query, "id").and_then(|v| v.parse::<u64>().ok())
                .or_else(|| extract_json_str(body_str, "id").and_then(|v| v.parse::<u64>().ok()));
            let token = query_param(query, "token")
                .or_else(|| extract_json_str(body_str, "token"));
            let (Some(id), Some(token)) = (id, token) else {
                return http_response("400 Bad Request", "application/json", None,
                    b"{\"error\":\"missing_approval_id_or_token\"}\n");
            };
            match crate::ai_core::agents::approve_and_restart(id, &token) {
                Ok((pid, target)) => {
                    let verified = crate::ai_core::agents::verify_repair(&target);
                    let body = format!(
                        "{{\"restarted_pid\":{},\"verified\":{}}}\n",
                        pid, verified
                    );
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => http_response("400 Bad Request", "application/json", None,
                    format!("{{\"error\":\"{}\"}}\n", json_escape(e)).as_bytes())
            }
        }
        ("POST", "/api/v1/ai/chat") => {
            let prompt = query_param(query, "prompt")
                .or_else(|| extract_json_str(body_str, "prompt"))
                .unwrap_or_default();
            if prompt.is_empty() || prompt.len() > 1024 {
                return http_response(
                    "400 Bad Request",
                    "application/json",
                    None,
                    b"{\"error\":\"invalid_prompt\"}\n",
                );
            }
            let observation = crate::ai_core::agents::diagnose(&prompt);
            let body = format!(
                "{{\"mode\":\"deterministic_diagnostic\",\"agent\":\"{}\",\"observation\":\"{}\",\"prompt\":\"{}\",\"llm_required_for_natural_language\":true}}\n",
                json_escape(observation.agent),
                json_escape(&observation.summary),
                json_escape(&prompt)
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("POST", "/api/v1/ai/diagnose") => {
            let prompt = query_param(query, "prompt")
                .or_else(|| extract_json_str(body_str, "prompt"))
                .unwrap_or_else(|| String::from("diagnose system"));
            let observation = crate::ai_core::agents::diagnose(&prompt);
            let body = format!(
                "{{\"agent\":\"{}\",\"observation\":\"{}\",\"sensitive_action\":\"none\",\"approval_required\":false}}\n",
                json_escape(observation.agent),
                json_escape(&observation.summary)
            );
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("POST", "/api/v1/ai/load") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_ai_load")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_AI_ADMIN\"}\n",
                );
            }
            let path_arg = query_param(query, "path")
                .or_else(|| extract_json_str(body_str, "path"))
                .unwrap_or_else(|| String::from("/disk/MODEL.NXM"));
            match crate::ai_core::load_from_vfs(&path_arg) {
                Ok(info) => {
                    let body = format!("{{\"loaded\":true,\"info\":\"{}\"}}\n", json_escape(&info));
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let body = format!("{{\"loaded\":false,\"error\":\"{}\"}}\n", json_escape(&e));
                    http_response("400 Bad Request", "application/json", None, body.as_bytes())
                }
            }
        }
        ("POST", "/api/v1/ai/unload") => {
            if security::authorize(&session, PERM_AI_ADMIN, "web_ai_unload")
                == Err(SecurityError::PermissionDenied)
            {
                return http_response(
                    "403 Forbidden",
                    "application/json",
                    None,
                    b"{\"error\":\"permission_denied\",\"required\":\"PERM_AI_ADMIN\"}\n",
                );
            }
            let had = crate::ai_core::unload();
            let body = format!("{{\"unloaded\":true,\"was_loaded\":{}}}\n", had);
            http_response("200 OK", "application/json", None, body.as_bytes())
        }
        ("POST", "/api/v1/ai/infer") => {
            let prompt = query_param(query, "prompt")
                .or_else(|| extract_json_str(body_str, "prompt"))
                .unwrap_or_else(|| String::from("nexos status"));
            let max_tokens = query_param(query, "max_tokens")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(24)
                .clamp(1, 64);
            let temp_x100 = query_param(query, "temp_x100")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            match crate::ai_core::infer(&prompt, max_tokens, temp_x100, 1) {
                Ok(res) => {
                    let body = format!(
                        "{{\"prompt\":\"{}\",\"output\":\"{}\",\"prompt_tokens\":{},\"generated_tokens\":{},\"elapsed_us\":{},\"elapsed_ms\":{},\"tokens_per_sec_x100\":{},\"aborted\":{}}}\n",
                        json_escape(&prompt),
                        json_escape(&res.output),
                        res.prompt_tokens,
                        res.generated_tokens,
                        res.elapsed_us,
                        res.elapsed_ms,
                        res.tokens_per_sec_x100,
                        res.aborted
                    );
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let body = format!("{{\"error\":\"{}\"}}\n", json_escape(e));
                    http_response("409 Conflict", "application/json", None, body.as_bytes())
                }
            }
        }
        ("POST", "/api/v1/ai/bench") => {
            let max_tokens = query_param(query, "max_tokens")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(16)
                .clamp(4, 32);
            match crate::ai_core::benchmark(max_tokens) {
                Ok(res) => {
                    let body = format!(
                        "{{\"kernel\":\"NEON_Q8_0\",\"generated_tokens\":{},\"elapsed_us\":{},\"elapsed_ms\":{},\"tokens_per_sec_x100\":{},\"output\":\"{}\"}}\n",
                        res.generated_tokens,
                        res.elapsed_us,
                        res.elapsed_ms,
                        res.tokens_per_sec_x100,
                        json_escape(&res.output)
                    );
                    http_response("200 OK", "application/json", None, body.as_bytes())
                }
                Err(e) => {
                    let body = format!("{{\"error\":\"{}\"}}\n", json_escape(e));
                    http_response("409 Conflict", "application/json", None, body.as_bytes())
                }
            }
        }
        (_, "/api/login" | "/api/services/restart" | "/api/v1/services/restart" | "/api/v1/services/start" | "/api/v1/services/stop" | "/api/v1/ai/load" | "/api/v1/ai/unload" | "/api/v1/ai/infer" | "/api/v1/ai/bench" | "/api/v1/ai/chat" | "/api/v1/ai/diagnose" | "/api/v1/ai/repair/request" | "/api/v1/ai/repair/approve") => {
            http_response(
                "405 Method Not Allowed",
                "application/json",
                Some("Allow: POST\r\n"),
                b"{\"error\":\"method_not_allowed\"}\n",
            )
        }
        (_, "/api/metrics" | "/api/services" | "/api/logs" | "/api/v1/system" | "/api/v1/tasks" | "/api/v1/storage" | "/api/v1/network" | "/api/v1/services" | "/api/v1/audit" | "/api/v1/ai" | "/api/v1/ai/status" | "/api/v1/ai/agents" | "/api/v1/ai/history" | "/api/v1/ai/memory") => {
            http_response(
                "405 Method Not Allowed",
                "application/json",
                Some("Allow: GET\r\n"),
                b"{\"error\":\"method_not_allowed\"}\n",
            )
        }
        _ => http_response(
            "404 Not Found",
            "application/json",
            None,
            b"{\"error\":\"not_found\"}\n",
        ),
    }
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

const DASHBOARD_HTML: &[u8] = include_bytes!("dashboard.html");
