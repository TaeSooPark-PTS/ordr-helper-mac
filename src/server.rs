use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use crate::json::escape_json;
use crate::map_extract::{is_safe_fourcc, MapCatalog};
use crate::pins::{parse_pins_segment, PinStore};
use crate::reader::Snapshot;

pub const DEFAULT_PORT: u16 = 25625;

/// Embedded self-contained local ORDR mix helper UI (0 external network dependencies).
const HELPER_UI_HTML: &str = include_str!("helper_ui.html");

/// Upper bound on concurrently handled connections; extra connections are closed immediately.
const MAX_CONNECTIONS: usize = 32;
/// Upper bound on request head size (request line + headers).
const MAX_REQUEST_BYTES: usize = 8 * 1024;

const ALLOWED_ORIGINS: [&str; 2] = ["https://tmo.gg", "https://www.tmo.gg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostChatOutcome {
    CopiedOnly,
    AutoTyped,
}

pub type PostChatHandler = Arc<dyn Fn(&Snapshot, &str) -> PostChatOutcome + Send + Sync>;

pub struct LocalServer {
    stop_flag: Arc<AtomicBool>,
    port: u16,
}

impl LocalServer {
    /// Binds `127.0.0.1:port` (port 0 picks a free port, see [`LocalServer::port`]).
    pub fn start(
        port: u16,
        shared: Arc<RwLock<Snapshot>>,
        catalog: Arc<RwLock<MapCatalog>>,
        pins: Arc<PinStore>,
        on_postchat: PostChatHandler,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("127.0.0.1:{} 바인드 실패: {}", port, e))?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| format!("local_addr 실패: {}", e))?
            .port();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let active = Arc::new(AtomicUsize::new(0));

        thread::Builder::new()
            .name("tmo-http".into())
            .spawn(move || {
                // Blocking accept: no idle wakeups. `stop()` unblocks it with a self-connection.
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let stream = match incoming {
                        Ok(s) => s,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        }
                    };
                    if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                        active.fetch_sub(1, Ordering::AcqRel);
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let guard = ActiveGuard(Arc::clone(&active));
                    let snap_ref = Arc::clone(&shared);
                    let cat_ref = Arc::clone(&catalog);
                    let pins_ref = Arc::clone(&pins);
                    let chat_ref = Arc::clone(&on_postchat);
                    // If spawning fails the closure (and `guard`) is dropped, releasing the slot.
                    let _ = thread::Builder::new().name("tmo-http-conn".into()).spawn(move || {
                        let _guard = guard;
                        handle_client(stream, bound_port, &snap_ref, &cat_ref, &pins_ref, &chat_ref);
                    });
                }
            })
            .map_err(|e| format!("서버 스레드 생성 실패: {}", e))?;

        Ok(Self {
            stop_flag,
            port: bound_port,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stop(&self) {
        if !self.stop_flag.swap(true, Ordering::AcqRel) {
            // Wake the blocking accept() so the listener thread can observe the stop flag.
            let _ = TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], self.port)),
                Duration::from_millis(200),
            );
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ActiveGuard(Arc<AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Reads until the end of the request head (`\r\n\r\n`), EOF, timeout or the size limit.
fn read_request_head(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= MAX_REQUEST_BYTES {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf)
    }
}

/// `true` only for loopback host names, compared exactly (port optional). Rejects look-alikes such
/// as `127.0.0.1.evil.example`, which is what a DNS-rebinding page would send.
pub fn is_allowed_host(raw: &str) -> bool {
    let h = raw.trim().to_ascii_lowercase();
    let valid_port = |p: &str| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit());
    if let Some(rest) = h.strip_prefix('[') {
        let Some((inner, tail)) = rest.split_once(']') else {
            return false;
        };
        let port_ok = tail.is_empty() || tail.strip_prefix(':').map(valid_port).unwrap_or(false);
        return port_ok && inner == "::1";
    }
    let name = match h.rsplit_once(':') {
        Some((name, port)) => {
            if !valid_port(port) {
                return false;
            }
            name
        }
        None => h.as_str(),
    };
    name == "127.0.0.1" || name == "localhost"
}

fn is_local_ui_origin(origin: &str, bound_port: u16) -> bool {
    let o = origin.trim();
    o == format!("http://127.0.0.1:{}", bound_port)
        || o == format!("http://localhost:{}", bound_port)
}

fn resolve_allowed_origin(origin: &str, bound_port: u16) -> Option<String> {
    if let Some(o) = ALLOWED_ORIGINS.iter().copied().find(|o| *o == origin) {
        return Some(o.to_string());
    }
    if is_local_ui_origin(origin, bound_port) {
        return Some(origin.to_string());
    }
    None
}

fn handle_client(
    mut stream: TcpStream,
    bound_port: u16,
    shared: &Arc<RwLock<Snapshot>>,
    catalog: &Arc<RwLock<MapCatalog>>,
    pins: &Arc<PinStore>,
    on_postchat: &PostChatHandler,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let Some(raw) = read_request_head(&mut stream) else {
        return;
    };
    let req = String::from_utf8_lossy(&raw);
    let mut lines = req.split("\r\n");
    let Some(first) = lines.next() else { return };
    let mut parts = first.split_whitespace();
    let Some(method) = parts.next() else { return };
    let Some(full_path) = parts.next() else { return };
    let path = full_path.split('?').next().unwrap_or(full_path);

    let mut host = None;
    let mut origin = None;
    let mut has_local_hdr = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "host" {
                host = Some(val.to_string());
            } else if kl == "origin" {
                origin = Some(val.to_string());
            } else if kl == "x-ordr-local" && val == "1" {
                has_local_hdr = true;
            }
        }
    }

    // Host guard (anti DNS-rebinding): exact loopback names only.
    if let Some(ref h) = host {
        if !is_allowed_host(h) {
            write_response(&mut stream, "403 Forbidden", ALLOWED_ORIGINS[0], r#"{"error":"Host not allowed"}"#);
            return;
        }
    }
    // Origin guard: reject untrusted cross-origin callers.
    let reply_origin = match origin.as_deref() {
        Some(o) => match resolve_allowed_origin(o, bound_port) {
            Some(allowed) => allowed,
            None => {
                write_response(&mut stream, "403 Forbidden", ALLOWED_ORIGINS[0], r#"{"error":"Origin not allowed"}"#);
                return;
            }
        },
        None => ALLOWED_ORIGINS[0].to_string(),
    };

    if method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", &reply_origin, "");
        return;
    }

    // Local helper UI mutating POST endpoints (requires trusted local origin AND X-ORDR-Local header)
    if method == "POST" {
        if let Some(raw_cmd) = path.strip_prefix("/api/postchat/") {
            let origin_ok = origin
                .as_deref()
                .map(|o| is_local_ui_origin(o, bound_port))
                .unwrap_or(false);
            if !origin_ok || !has_local_hdr {
                write_response(
                    &mut stream,
                    "403 Forbidden",
                    &reply_origin,
                    r#"{"error":"Local UI origin required"}"#,
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            handle_postchat(&mut stream, &reply_origin, raw_cmd, shared, on_postchat);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        if path == "/api/pins" || path.starts_with("/api/pins/") {
            let origin_ok = origin
                .as_deref()
                .map(|o| is_local_ui_origin(o, bound_port))
                .unwrap_or(false);
            if !origin_ok || !has_local_hdr {
                write_response(
                    &mut stream,
                    "403 Forbidden",
                    &reply_origin,
                    r#"{"error":"Local UI origin required"}"#,
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let raw_pins = path.strip_prefix("/api/pins/").unwrap_or("");
            handle_set_pins(&mut stream, &reply_origin, raw_pins, pins);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }

    // Legacy / TMO.GG compatible GET /warcraft3/postchat/:cmd
    if method == "GET" {
        if let Some(raw_cmd) = path
            .strip_prefix("/warcraft3/postchat/")
            .or_else(|| path.strip_prefix("/postchat/"))
        {
            // postchat has side effects (clipboard + optional keystrokes into WC3). It must come
            // from a trusted page itself: a no-Origin GET is what an <img>/<script> tag on any
            // other website would produce.
            if origin.is_none() {
                write_response(
                    &mut stream,
                    "403 Forbidden",
                    &reply_origin,
                    r#"{"error":"Origin required"}"#,
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            handle_postchat(&mut stream, &reply_origin, raw_cmd, shared, on_postchat);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }

        // Local icon files: GET /api/icons/<4CC>.png
        if let Some(rest) = path.strip_prefix("/api/icons/") {
            if let Some(unit_id) = rest.strip_suffix(".png") {
                if is_safe_fourcc(unit_id) {
                    let icon_path = catalog
                        .read()
                        .ok()
                        .filter(|c| c.ready)
                        .map(|c| c.cache_dir.join("icons").join(format!("{}.png", unit_id)));
                    if let Some(p) = icon_path {
                        if let Ok(bytes) = std::fs::read(&p) {
                            write_binary_response(
                                &mut stream,
                                "200 OK",
                                "image/png",
                                "public, max-age=86400",
                                &bytes,
                            );
                            let _ = stream.shutdown(Shutdown::Both);
                            return;
                        }
                    }
                }
            }
            write_response(&mut stream, "404 Not Found", &reply_origin, r#"{"error":"Icon not found"}"#);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }

    match (method, path) {
        ("GET", "/") | ("GET", "/helper") => {
            write_html_response(&mut stream, HELPER_UI_HTML);
        }
        ("GET", "/api/catalog") => {
            let body = catalog
                .read()
                .map(|c| c.catalog_json.clone())
                .unwrap_or_else(|_| r#"{"ready":false,"units":{},"recipes":[]}"#.to_string());
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("GET", "/api/live") => {
            let snap = shared.read().map(|g| g.clone()).unwrap_or_default();
            let (map_label, map_ver, map_status) = catalog
                .read()
                .map(|c| (c.map_label.clone(), c.catalog_version.clone(), c.status_line.clone()))
                .unwrap_or_default();
            let (cur_pins, pins_rev) = pins.snapshot();
            let body = format_live_json(&snap, &map_label, &map_ver, &map_status, &cur_pins, pins_rev);
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("GET", "/status") => {
            let body = format!(
                r#"{{"client":"native","version":"{}","isSignin":false,"modules":[{{"id":"warcraft3","version":"1.1.0.0"}}]}}"#,
                env!("CARGO_PKG_VERSION")
            );
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("GET", "/warcraft3/datas") | ("GET", "/datas") => {
            let snap = shared.read().map(|g| g.clone()).unwrap_or_default();
            let body = format_datas_json(&snap);
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("GET", "/warcraft3/info") | ("GET", "/info") => {
            let snap = shared.read().map(|g| g.clone()).unwrap_or_default();
            let body = format!(
                r#"{{"inGame":{},"attached":{},"playerId":{},"platform":"macos-rust","offsets":"{}"}}"#,
                snap.in_game,
                snap.attached,
                snap.local_player_id,
                escape_json(&snap.offset_summary)
            );
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("POST", "/warcraft3/build-helper/overlay") => {
            write_response(&mut stream, "200 OK", &reply_origin, r#"{"ok":true}"#);
        }
        _ => {
            write_response(&mut stream, "404 Not Found", &reply_origin, r#"{"error":"Not found"}"#);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn handle_set_pins(
    stream: &mut TcpStream,
    reply_origin: &str,
    raw_pins: &str,
    pins: &Arc<PinStore>,
) {
    match parse_pins_segment(raw_pins) {
        Ok(parsed) => match pins.set_pins(parsed) {
            Ok((saved, rev)) => {
                let mut body = String::with_capacity(96);
                body.push_str(r#"{"ok":true,"pins":["#);
                for (idx, id) in saved.iter().enumerate() {
                    if idx > 0 {
                        body.push(',');
                    }
                    body.push('"');
                    body.push_str(&escape_json(id));
                    body.push('"');
                }
                body.push_str(r#"],"pinsRev":"#);
                body.push_str(&rev.to_string());
                body.push('}');
                write_response(stream, "200 OK", reply_origin, &body);
            }
            Err(_) => {
                write_response(
                    stream,
                    "500 Internal Server Error",
                    reply_origin,
                    r#"{"error":"Failed to persist pins"}"#,
                );
            }
        },
        Err(_) => {
            write_response(
                stream,
                "400 Bad Request",
                reply_origin,
                r#"{"error":"Invalid pins"}"#,
            );
        }
    }
}

fn handle_postchat(
    stream: &mut TcpStream,
    reply_origin: &str,
    raw_cmd: &str,
    shared: &Arc<RwLock<Snapshot>>,
    on_postchat: &PostChatHandler,
) {
    match sanitize_postchat_command(raw_cmd) {
        Some(cmd) => {
            let snap = shared.read().map(|g| g.clone()).unwrap_or_default();
            let outcome = on_postchat(&snap, &cmd);
            let mode = match outcome {
                PostChatOutcome::AutoTyped => "typed",
                PostChatOutcome::CopiedOnly => "copied",
            };
            let body = format!(
                r#"{{"ok":true,"mode":"{}","command":"{}"}}"#,
                mode,
                escape_json(&cmd)
            );
            write_response(stream, "200 OK", reply_origin, &body);
        }
        None => {
            write_response(
                stream,
                "400 Bad Request",
                reply_origin,
                r#"{"error":"Invalid chat message"}"#,
            );
        }
    }
}

/// Percent-decode and strictly validate a `/warcraft3/postchat/:cmd` segment.
/// Rejects empty strings, >96 bytes, invalid UTF-8, or any control/newline character.
pub fn sanitize_postchat_command(raw_segment: &str) -> Option<String> {
    let bytes = raw_segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed.len() > 96 {
        return None;
    }
    if trimmed.chars().any(|c| (c as u32) < 0x20 || c == '\x7f') {
        return None;
    }
    Some(trimmed.to_string())
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn format_datas_json(snap: &Snapshot) -> String {
    let mut out = String::with_capacity(256);
    out.push_str(r#"{"units":{"#);
    if snap.in_game {
        for (idx, (code, count)) in snap.units.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(code));
            out.push_str("\":");
            out.push_str(&count.to_string());
        }
    }
    out.push_str(r#"},"banned":["#);
    if snap.in_game {
        for (idx, code) in snap.banned.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(code));
            out.push('"');
        }
    }
    out.push_str(r#"],"__overlaySession":""#);
    out.push_str(&escape_json(&snap.overlay_session));
    out.push_str(r#"","__playCount":"#);
    out.push_str(&snap.play_count.to_string());
    out.push('}');
    out
}

fn format_live_json(
    snap: &Snapshot,
    map_label: &str,
    map_version: &str,
    map_status: &str,
    pins: &[String],
    pins_rev: u64,
) -> String {
    let mut out = String::with_capacity(384);
    out.push_str(r#"{"attached":"#);
    out.push_str(if snap.attached { "true" } else { "false" });
    out.push_str(r#","inGame":"#);
    out.push_str(if snap.in_game { "true" } else { "false" });
    out.push_str(r#","lang":""#);
    out.push_str(&escape_json(&snap.ui_lang));
    out.push_str(r#"","guardEnabled":"#);
    out.push_str(if snap.guard_enabled { "true" } else { "false" });
    out.push_str(r#","guardActive":"#);
    out.push_str(if snap.guard_active { "true" } else { "false" });
    out.push_str(r#","wc3MemMb":"#);
    out.push_str(&snap.wc3_mem_mb.to_string());
    out.push_str(r#","wc3HdWarning":"#);
    out.push_str(if snap.wc3_hd_warning { "true" } else { "false" });
    out.push_str(r#","ownedTotal":"#);
    out.push_str(&snap.owned_unit_total.to_string());
    out.push_str(r#","mapLabel":""#);
    out.push_str(&escape_json(map_label));
    out.push_str(r#"","mapVersion":""#);
    out.push_str(&escape_json(map_version));
    out.push_str(r#"","mapStatus":""#);
    out.push_str(&escape_json(map_status));
    out.push_str(r#"","units":{"#);
    if snap.in_game {
        for (idx, (code, count)) in snap.units.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(code));
            out.push_str("\":");
            out.push_str(&count.to_string());
        }
    }
    out.push_str(r#"},"banned":["#);
    if snap.in_game {
        for (idx, code) in snap.banned.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(code));
            out.push('"');
        }
    }
    out.push_str(r#"],"gorosei":["#);
    if snap.in_game {
        for (idx, g) in snap.gorosei.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(g));
            out.push('"');
        }
    }
    out.push_str(r#"],"abilities":["#);
    if snap.in_game {
        for (idx, a) in snap.abilities.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(a));
            out.push('"');
        }
    }
    out.push_str(r#"],"pins":["#);
    for (idx, p) in pins.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escape_json(p));
        out.push('"');
    }
    out.push_str(r#"],"pinsRev":"#);
    out.push_str(&pins_rev.to_string());
    out.push('}');
    out
}

fn write_html_response(stream: &mut TcpStream, html: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: no-store\r\n\
         X-Frame-Options: DENY\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n",
        len = html.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.write_all(html.as_bytes());
}

fn write_binary_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    cache_control: &str,
    body: &[u8],
) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: {cache_control}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        len = body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}

fn write_response(stream: &mut TcpStream, status: &str, origin: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Access-Control-Allow-Origin: {origin}\r\n\
         Vary: Origin\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Authorization, Cache-Control, X-ORDR-Local\r\n\
         Access-Control-Allow-Private-Network: true\r\n\
         Connection: close\r\n\r\n\
         {body}",
        len = body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct TestServer {
        srv: LocalServer,
        captured: Arc<Mutex<Vec<String>>>,
        pins_dir: std::path::PathBuf,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.pins_dir);
        }
    }

    impl TestServer {
        fn start() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pins_dir = std::env::temp_dir().join(format!(
                "ordr_srv_pins_test_{}_{}",
                std::process::id(),
                seq
            ));
            let pins = Arc::new(PinStore::new(pins_dir.join("pins.json")));
            let shared = Arc::new(RwLock::new(Snapshot {
                attached: true,
                in_game: true,
                pid: 999,
                local_player_id: 0,
                units: [
                    ("300h".to_string(), 2),
                    ("810e".to_string(), 3),
                    ("AI00".to_string(), 1),
                ]
                .into_iter()
                .collect(),
                banned: vec!["200h".to_string()],
                play_count: 1,
                overlay_session: "rust-test-1".to_string(),
                ..Snapshot::default()
            }));
            let catalog = Arc::new(RwLock::new(MapCatalog::default()));
            let captured = Arc::new(Mutex::new(Vec::<String>::new()));
            let cap_clone = Arc::clone(&captured);
            let handler = Arc::new(move |_snap: &Snapshot, cmd: &str| {
                cap_clone.lock().unwrap().push(cmd.to_string());
                PostChatOutcome::CopiedOnly
            });
            // Port 0: never collides with a running app or a parallel test.
            let srv = LocalServer::start(0, shared, catalog, pins, handler).expect("start test server");
            Self { srv, captured, pins_dir }
        }

        fn raw(&self, req: &str) -> String {
            let mut s = TcpStream::connect(("127.0.0.1", self.srv.port())).expect("connect");
            s.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            resp
        }

        fn get(&self, path: &str, host: &str, origin: Option<&str>) -> String {
            let origin_line = origin.map(|o| format!("Origin: {}\r\n", o)).unwrap_or_default();
            self.raw(&format!("GET {} HTTP/1.1\r\nHost: {}\r\n{}\r\n", path, host, origin_line))
        }
    }

    #[test]
    fn protocol_endpoints_and_postchat() {
        let t = TestServer::start();
        let host = format!("127.0.0.1:{}", t.srv.port());

        let r1 = t.get("/status", &host, Some("https://tmo.gg"));
        assert!(r1.starts_with("HTTP/1.1 200 OK"), "{}", r1);
        assert!(r1.contains("Access-Control-Allow-Origin: https://tmo.gg"));
        assert!(r1.contains("Access-Control-Allow-Private-Network: true"));
        assert!(r1.contains(r#""client":"native""#));
        assert!(r1.contains(&format!(r#""version":"{}""#, env!("CARGO_PKG_VERSION"))));

        let r2 = t.raw(&format!(
            "OPTIONS /warcraft3/datas HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\n\r\n",
            host
        ));
        assert!(r2.starts_with("HTTP/1.1 204 No Content"));

        let r3 = t.get("/warcraft3/datas", &host, Some("https://www.tmo.gg"));
        assert!(r3.starts_with("HTTP/1.1 200 OK"));
        assert!(r3.contains("Access-Control-Allow-Origin: https://www.tmo.gg"));
        assert!(r3.contains(r#""300h":2"#));
        assert!(r3.contains(r#""banned":["200h"]"#));

        let r4 = t.get(
            "/warcraft3/postchat/%EB%A0%88%EB%B2%A0%EC%B9%B4%EC%A1%B0%ED%95%A9?buildHelperSession=s1",
            &host,
            Some("https://tmo.gg"),
        );
        assert!(r4.starts_with("HTTP/1.1 200 OK"));
        assert!(r4.contains(r#""mode":"copied""#));
        assert!(r4.contains("레베카조합"));

        let r5 = t.get("/warcraft3/postchat/bad%0Aline", &host, Some("https://tmo.gg"));
        assert!(r5.starts_with("HTTP/1.1 400 Bad Request"));

        let r7 = t.raw(&format!(
            "POST /warcraft3/build-helper/overlay HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\nContent-Length: 2\r\n\r\n{{}}",
            host
        ));
        assert!(r7.starts_with("HTTP/1.1 200 OK"));
        assert!(r7.contains(r#""ok":true"#));

        // Local helper HTML + security headers + API endpoints
        let r_ui = t.get("/helper", &host, None);
        assert!(r_ui.starts_with("HTTP/1.1 200 OK"));
        assert!(r_ui.contains("text/html"));
        assert!(r_ui.contains("X-Frame-Options: DENY"));
        assert!(r_ui.contains("frame-ancestors 'none'"));
        assert!(r_ui.contains("X-Content-Type-Options: nosniff"));
        assert!(r_ui.contains("ORDR 로컬 조합도우미"));

        let r_live = t.get("/api/live", &host, None);
        assert!(r_live.starts_with("HTTP/1.1 200 OK"));
        assert!(r_live.contains(r#""inGame":true"#));
        assert!(r_live.contains(r#""pins":[]"#));
        assert!(r_live.contains(r#""pinsRev":0"#));

        // Local pin sync: save -> reflected in /api/live -> clear
        let r_pin_set = t.raw(&format!(
            "POST /api/pins/H0BK,h02P HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n",
            host, host
        ));
        assert!(r_pin_set.starts_with("HTTP/1.1 200 OK"), "{}", r_pin_set);
        assert!(r_pin_set.contains(r#""pins":["H0BK","h02P"]"#));
        assert!(r_pin_set.contains(r#""pinsRev":1"#));

        let r_live2 = t.get("/api/live", &host, None);
        assert!(r_live2.contains(r#""pins":["H0BK","h02P"]"#));
        assert!(r_live2.contains(r#""pinsRev":1"#));

        let r_pin_bad = t.raw(&format!(
            "POST /api/pins/H0BK,bad! HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n",
            host, host
        ));
        assert!(r_pin_bad.starts_with("HTTP/1.1 400 Bad Request"), "{}", r_pin_bad);

        let r_pin_clr = t.raw(&format!(
            "POST /api/pins/ HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n",
            host, host
        ));
        assert!(r_pin_clr.starts_with("HTTP/1.1 200 OK"), "{}", r_pin_clr);
        assert!(r_pin_clr.contains(r#""pins":[]"#));
        assert!(r_pin_clr.contains(r#""pinsRev":2"#));

        let r_local_chat = t.raw(&format!(
            "POST /api/postchat/%EB%82%A0%EC%94%A8%EB%8A%94%EB%A7%91%EC%9D%8C HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n",
            host, host
        ));
        assert!(r_local_chat.starts_with("HTTP/1.1 200 OK"), "{}", r_local_chat);
        assert!(r_local_chat.contains("날씨는맑음"));

        // Read-only endpoints still work for local tools without an Origin header.
        let r8 = t.get("/status", "localhost", None);
        assert!(r8.starts_with("HTTP/1.1 200 OK"));

        assert_eq!(t.captured.lock().unwrap().as_slice(), &["레베카조합", "날씨는맑음"]);
        t.srv.stop();
    }

    #[test]
    fn postchat_requires_trusted_origin() {
        let t = TestServer::start();
        let host = format!("127.0.0.1:{}", t.srv.port());

        // Foreign origin
        let r = t.get("/warcraft3/postchat/rebecca", &host, Some("https://evil.example"));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));
        // Sandboxed iframe / file:// pages send "null"
        let r = t.get("/warcraft3/postchat/rebecca", &host, Some("null"));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));
        // Look-alike origin
        let r = t.get("/warcraft3/postchat/rebecca", &host, Some("https://tmo.gg.evil.example"));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));
        // No Origin at all (what <img src=...> on another site produces)
        let r = t.get("/warcraft3/postchat/rebecca", &host, None);
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{}", r);
        let r = t.get("/postchat/rebecca", &host, None);
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));
        // Local POST without X-ORDR-Local header or with foreign origin
        let r = t.raw(&format!(
            "POST /api/postchat/rebecca HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nContent-Length: 0\r\n\r\n",
            host, host
        ));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));

        // /api/pins must reject external tmo.gg origin, foreign origin, no-Origin, and missing X-ORDR-Local
        for req in [
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: https://evil.example\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nContent-Length: 0\r\n\r\n", host, host),
        ] {
            let r = t.raw(&req);
            assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{}", r);
        }

        assert!(t.captured.lock().unwrap().is_empty());
        t.srv.stop();
    }

    #[test]
    fn dns_rebinding_hosts_are_rejected() {
        let t = TestServer::start();
        for bad in [
            "127.0.0.1.evil.example",
            "127.0.0.1.evil.example:25625",
            "localhost.evil.example",
            "localhostx:25625",
            "evil.example",
        ] {
            let r = t.get("/warcraft3/datas", bad, None);
            assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "host {} -> {}", bad, r);
        }
        let r = t.get("/warcraft3/postchat/rebecca", "127.0.0.1.evil.example", Some("https://tmo.gg"));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"));
        assert!(t.captured.lock().unwrap().is_empty());
        t.srv.stop();
    }

    #[test]
    fn host_matching_rules() {
        for ok in ["127.0.0.1", "127.0.0.1:25625", "localhost", "LOCALHOST:25625", "[::1]", "[::1]:25625"] {
            assert!(is_allowed_host(ok), "{}", ok);
        }
        for bad in [
            "",
            "127.0.0.1:",
            "127.0.0.1:abc",
            "127.0.0.1:25625:1",
            "[::1",
            "[::2]:25625",
            "[::1]x",
            "127.0.0.10",
            "127.0.0.1.nip.io",
        ] {
            assert!(!is_allowed_host(bad), "{}", bad);
        }
    }

    #[test]
    fn request_split_across_packets_is_read_whole() {
        let t = TestServer::start();
        let mut s = TcpStream::connect(("127.0.0.1", t.srv.port())).unwrap();
        s.write_all(b"GET /warcraft3/postchat/abc HTTP/1.1\r\nHost: 127.0.0.1\r\n").unwrap();
        s.flush().unwrap();
        thread::sleep(Duration::from_millis(50));
        s.write_all(b"Origin: https://tmo.gg\r\n\r\n").unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{}", resp);
        assert_eq!(t.captured.lock().unwrap().as_slice(), &["abc"]);
        t.srv.stop();
    }

    #[test]
    fn stop_unblocks_listener_and_frees_port() {
        let t = TestServer::start();
        let port = t.srv.port();
        t.srv.stop();
        thread::sleep(Duration::from_millis(100));
        // Listener thread exited and dropped the socket, so the port can be bound again.
        let rebound = TcpListener::bind(("127.0.0.1", port));
        assert!(rebound.is_ok());
    }

    #[test]
    fn sanitize_rejects_bad_commands() {
        assert_eq!(sanitize_postchat_command("%EB%A0%88").as_deref(), Some("레"));
        assert!(sanitize_postchat_command("").is_none());
        assert!(sanitize_postchat_command("%20%20").is_none());
        assert!(sanitize_postchat_command("a%0Db").is_none());
        assert!(sanitize_postchat_command("%E").is_none());
        assert!(sanitize_postchat_command("%ZZ").is_none());
        assert!(sanitize_postchat_command("%FF").is_none());
        assert!(sanitize_postchat_command(&"a".repeat(97)).is_none());
    }
}
