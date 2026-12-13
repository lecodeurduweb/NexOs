//! Store packages are bounded NXF data, never native executable images.
use super::{http_response, query_param, security, vfs, AuthSession, PERM_WRITE_VFS};
use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use security::sha256::{crc32, sha256};

static PENDING: AtomicU32 = AtomicU32::new(0);

pub fn take_job() -> u32 {
    PENDING.swap(0, Ordering::AcqRel)
}

fn number(id: &str) -> Option<u32> {
    let digits = id.strip_prefix("NX")?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n != 0)
}

fn valid(data: &[u8]) -> bool {
    (16..4096).contains(&data.len())
        && data.starts_with(b"NXF1")
        && (1..=64).contains(&data[8])
        && data[9] < data[8]
        && data[10] <= 64
        && crc32(&data[8..]).to_le_bytes() == data[4..8]
}

fn digest(data: &[u8]) -> String {
    use core::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in sha256(data) {
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn reply(status: &str, body: &str) -> Vec<u8> {
    http_response(
        status,
        "application/json",
        Some("Cache-Control: no-store\r\n"),
        body.as_bytes(),
    )
}

pub fn dispatch(
    session: &AuthSession,
    tls: bool,
    method: &str,
    path: &str,
    query: &str,
    body: &[u8],
) -> Vec<u8> {
    if !tls || security::authorize(session, PERM_WRITE_VFS, path).is_err() {
        return reply("403 Forbidden", r#"{"error":"https_admin_required"}"#);
    }
    let io = || reply("503 Service Unavailable", r#"{"error":"disk_error"}"#);
    let invalid = || reply("400 Bad Request", r#"{"error":"invalid_package"}"#);
    let conflict = || reply("409 Conflict", r#"{"error":"busy_or_changed"}"#);
    let Ok(files) = vfs::list_dir("/disk") else {
        return io();
    };
    if method == "GET" && path == "/api/v1/store" {
        let mut list = Vec::new();
        for entry in &files {
            let name = entry.name.to_ascii_uppercase();
            let Some(id) = name.strip_suffix(".NXF") else {
                continue;
            };
            if number(id).is_none() || entry.is_dir || entry.size >= 4096 {
                continue;
            }
            if let Ok(data) = vfs::read_file(&format!("/disk/{name}")) {
                if valid(&data) {
                    list.push(format!(r#""{}":"{}""#, id, digest(&data)));
                }
            }
        }
        return reply("200 OK", &format!("{{{}}}", list.join(",")));
    }
    if method != "POST" {
        return invalid();
    }
    let Some(id) = query_param(query, "id") else {
        return invalid();
    };
    let Some(job) = number(&id) else {
        return invalid();
    };
    let name = format!("{id}.NXF");
    let file = format!("/disk/{name}");
    let old = match files.iter().find(|f| f.name.eq_ignore_ascii_case(&name)) {
        Some(f) if !f.is_dir && f.size < 4096 => match vfs::read_file(&file) {
            Ok(data) if valid(&data) => Some(data),
            _ => return conflict(),
        },
        Some(_) => return conflict(),
        None => None,
    };
    if query_param(query, "previous").unwrap_or_default()
        != old.as_deref().map(digest).unwrap_or_default()
        || PENDING.load(Ordering::Acquire) == job
    {
        return conflict();
    }
    match path {
        "/api/v1/store/install" => {
            if !valid(body) || query_param(query, "sha256") != Some(digest(body)) {
                return invalid();
            }
            if vfs::write_file(&file, body).is_err()
                || vfs::sync().is_err()
                || vfs::read_file(&file).as_deref() != Ok(body)
            {
                if let Some(data) = old {
                    let _ = vfs::write_file(&file, &data);
                }
                let _ = vfs::sync();
                return io();
            }
        }
        "/api/v1/store/remove" if old.is_some() => {
            if vfs::remove(&file).is_err() || vfs::sync().is_err() {
                return io();
            }
        }
        "/api/v1/store/run" if old.is_some() => {
            if PENDING
                .compare_exchange(0, job, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return conflict();
            }
            return reply("202 Accepted", r#"{"queued":true}"#);
        }
        _ => return invalid(),
    }
    reply("200 OK", r#"{"ok":true}"#)
}
