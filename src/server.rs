use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::Duration;

use crate::json::{escape_json, parse_json, JsonVal};
use crate::map_extract::{is_safe_fourcc, zlib_decompress, MapCatalog};
use crate::pins::{parse_pins_segment, PinStore};
use crate::presets::{
    format_presets_response, ClearInsightsCache, PresetError, PresetStore,
};
use crate::reader::Snapshot;
use crate::saves::{lock, restored_message, result_json, SaveError, SaveManager};

pub const DEFAULT_PORT: u16 = 25625;
pub const API_VERSION: u32 = 1;

/// Embedded self-contained local ORDR mix helper UI (0 external network dependencies).
/// Compressed by build.rs: `<u32 LE original size><zlib stream>`.
static HELPER_UI_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/helper_ui.html.zlib"));

fn helper_ui_html() -> &'static str {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        let (len, packed) = HELPER_UI_ZLIB.split_at(4);
        let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
        zlib_decompress(packed, len)
            .filter(|html| html.len() == len)
            .and_then(|html| String::from_utf8(html).ok())
            .expect("embedded helper UI is damaged")
    })
}

/// Upper bound on concurrently handled connections; extra connections are closed immediately.
const MAX_CONNECTIONS: usize = 32;
/// Upper bound on request head size (request line + headers).
const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// Upper bound on JSON POST body size for local endpoints.
const MAX_BODY_BYTES: usize = 4 * 1024;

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
        presets: Arc<PresetStore>,
        saves: Arc<Mutex<SaveManager>>,
        clears_path: PathBuf,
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
        let insights_cache = Arc::new(ClearInsightsCache::new(clears_path));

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
                    let presets_ref = Arc::clone(&presets);
                    let saves_ref = Arc::clone(&saves);
                    let insights_ref = Arc::clone(&insights_cache);
                    let chat_ref = Arc::clone(&on_postchat);
                    // If spawning fails the closure (and `guard`) is dropped, releasing the slot.
                    let _ = thread::Builder::new().name("tmo-http-conn".into()).spawn(move || {
                        let _guard = guard;
                        handle_client(
                            stream,
                            bound_port,
                            &snap_ref,
                            &cat_ref,
                            &pins_ref,
                            &presets_ref,
                            &saves_ref,
                            &insights_ref,
                            &chat_ref,
                        );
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

enum HeadReadError {
    Empty,
    TooLarge,
    Incomplete,
    Timeout,
}

enum BodyReadError {
    TooLarge,
    Truncated,
    Timeout,
}

struct ParsedHttpHead {
    head: Vec<u8>,
    body_prefix: Vec<u8>,
}

/// Strictly reads until `\r\n\r\n` within `MAX_REQUEST_BYTES`, preserving any body bytes already
/// received in the same TCP packet. Rejects oversized (>8 KiB), incomplete, or timed-out heads.
fn read_request_head(stream: &mut TcpStream) -> Result<ParsedHttpHead, HeadReadError> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => {
                return if buf.is_empty() {
                    Err(HeadReadError::Empty)
                } else {
                    Err(HeadReadError::Incomplete)
                };
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let split = pos + 4;
                    if split > MAX_REQUEST_BYTES {
                        return Err(HeadReadError::TooLarge);
                    }
                    let body_prefix = buf.split_off(split);
                    return Ok(ParsedHttpHead { head: buf, body_prefix });
                }
                if buf.len() >= MAX_REQUEST_BYTES {
                    return Err(HeadReadError::TooLarge);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                return if buf.is_empty() {
                    Err(HeadReadError::Empty)
                } else {
                    Err(HeadReadError::Timeout)
                };
            }
            Err(_) => {
                return if buf.is_empty() {
                    Err(HeadReadError::Empty)
                } else {
                    Err(HeadReadError::Incomplete)
                };
            }
        }
    }
}

/// Reads the remaining `Content-Length` body bytes after `body_prefix`, bounded by `MAX_BODY_BYTES`.
fn read_exact_body(
    stream: &mut TcpStream,
    prefix: &[u8],
    content_len: usize,
) -> Result<Vec<u8>, BodyReadError> {
    if content_len > MAX_BODY_BYTES {
        return Err(BodyReadError::TooLarge);
    }
    let mut body = Vec::with_capacity(content_len);
    let take = prefix.len().min(content_len);
    body.extend_from_slice(&prefix[..take]);
    let mut chunk = [0u8; 1024];
    while body.len() < content_len {
        let rem = content_len - body.len();
        let to_read = rem.min(chunk.len());
        match stream.read(&mut chunk[..to_read]) {
            Ok(0) => return Err(BodyReadError::Truncated),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                return Err(BodyReadError::Timeout);
            }
            Err(_) => return Err(BodyReadError::Truncated),
        }
    }
    Ok(body)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentLengthState {
    Absent,
    Valid(usize),
    Invalid,
    Overflow,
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
    presets: &Arc<PresetStore>,
    saves: &Arc<Mutex<SaveManager>>,
    insights_cache: &Arc<ClearInsightsCache>,
    on_postchat: &PostChatHandler,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let parsed_head = match read_request_head(&mut stream) {
        Ok(h) => h,
        Err(HeadReadError::Empty) => return,
        Err(HeadReadError::TooLarge) => {
            write_response(&mut stream, "431 Request Header Fields Too Large", ALLOWED_ORIGINS[0], r#"{"error":"Header too large"}"#);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        Err(HeadReadError::Timeout) => {
            write_response(&mut stream, "408 Request Timeout", ALLOWED_ORIGINS[0], r#"{"error":"Request timeout"}"#);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        Err(HeadReadError::Incomplete) => {
            write_response(&mut stream, "400 Bad Request", ALLOWED_ORIGINS[0], r#"{"error":"Malformed request"}"#);
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    let req = String::from_utf8_lossy(&parsed_head.head);
    let mut lines = req.split("\r\n");
    let Some(first) = lines.next() else { return };
    let mut parts = first.split_whitespace();
    let Some(method) = parts.next() else { return };
    let Some(full_path) = parts.next() else { return };
    let path = full_path.split('?').next().unwrap_or(full_path);

    let mut host = None;
    let mut origin = None;
    let mut has_local_hdr = false;
    let mut cl_state = ContentLengthState::Absent;
    let mut has_transfer_encoding = false;
    let mut has_duplicate = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "host" {
                has_duplicate |= host.replace(val.to_string()).is_some();
            } else if kl == "origin" {
                has_duplicate |= origin.replace(val.to_string()).is_some();
            } else if kl == "x-ordr-local" && val == "1" {
                has_local_hdr = true;
            } else if kl == "transfer-encoding" {
                has_transfer_encoding = true;
            } else if kl == "content-length" {
                if !matches!(cl_state, ContentLengthState::Absent) {
                    cl_state = ContentLengthState::Invalid;
                } else if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
                    cl_state = ContentLengthState::Invalid;
                } else {
                    match val.parse::<usize>() {
                        Ok(n) => cl_state = ContentLengthState::Valid(n),
                        Err(_) => cl_state = ContentLengthState::Overflow,
                    }
                }
            }
        }
    }

    // The guards below judge one value each. Two would let a second one slip past them.
    if has_duplicate {
        write_private_response(&mut stream, "400 Bad Request", r#"{"error":"Duplicate Host or Origin header"}"#);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    // Host guard (anti DNS-rebinding): exact loopback names only.
    if let Some(ref h) = host {
        if !is_allowed_host(h) {
            write_response(&mut stream, "403 Forbidden", ALLOWED_ORIGINS[0], r#"{"error":"Host not allowed"}"#);
            return;
        }
    }
    // Personal save data: same-origin only. Checked before the TMO.GG allowance below, and never
    // answered with any CORS header.
    if path == "/api/saves" || path.starts_with("/api/saves/") {
        let is_local = origin.as_deref().map(|o| is_local_ui_origin(o, bound_port));
        let (status, body) = if host.is_none() {
            ("400 Bad Request", r#"{"error":"Host required"}"#.to_string())
        } else if method == "POST" && has_transfer_encoding {
            ("501 Not Implemented", r#"{"error":"Transfer-Encoding not supported"}"#.to_string())
        } else {
            handle_saves(method, path, is_local, has_local_hdr, saves)
        };
        write_private_response(&mut stream, status, &body);
        let _ = stream.shutdown(Shutdown::Both);
        return;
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
        if path == "/api/presets/save" {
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
            if has_transfer_encoding {
                write_response(
                    &mut stream,
                    "501 Not Implemented",
                    &reply_origin,
                    r#"{"error":"Transfer-Encoding not supported"}"#,
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let clen = match cl_state {
                ContentLengthState::Absent => {
                    write_response(
                        &mut stream,
                        "411 Length Required",
                        &reply_origin,
                        r#"{"error":"Content-Length required"}"#,
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                ContentLengthState::Invalid => {
                    write_response(
                        &mut stream,
                        "400 Bad Request",
                        &reply_origin,
                        r#"{"error":"Invalid Content-Length"}"#,
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                ContentLengthState::Overflow => {
                    write_response(
                        &mut stream,
                        "413 Payload Too Large",
                        &reply_origin,
                        r#"{"error":"Body too large"}"#,
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                ContentLengthState::Valid(n) if n > MAX_BODY_BYTES => {
                    write_response(
                        &mut stream,
                        "413 Payload Too Large",
                        &reply_origin,
                        r#"{"error":"Body too large"}"#,
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                ContentLengthState::Valid(n) => n,
            };
            match read_exact_body(&mut stream, &parsed_head.body_prefix, clen) {
                Ok(body_bytes) => {
                    handle_save_preset(&mut stream, &reply_origin, &body_bytes, presets, insights_cache);
                }
                Err(BodyReadError::TooLarge) => {
                    write_response(
                        &mut stream,
                        "413 Payload Too Large",
                        &reply_origin,
                        r#"{"error":"Body too large"}"#,
                    );
                }
                Err(BodyReadError::Timeout) => {
                    write_response(
                        &mut stream,
                        "408 Request Timeout",
                        &reply_origin,
                        r#"{"error":"Body read timeout"}"#,
                    );
                }
                Err(BodyReadError::Truncated) => {
                    write_response(
                        &mut stream,
                        "400 Bad Request",
                        &reply_origin,
                        r#"{"error":"Incomplete body"}"#,
                    );
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        if let Some(raw_id) = path.strip_prefix("/api/presets/delete/") {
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
            handle_delete_preset(&mut stream, &reply_origin, raw_id, presets, insights_cache);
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
            write_html_response(&mut stream, helper_ui_html());
        }
        ("GET", "/api/catalog") => {
            let body = catalog
                .read()
                .map(|c| c.catalog_json.clone())
                .unwrap_or_else(|_| r#"{"apiVersion":1,"ready":false,"units":{},"recipes":[]}"#.to_string());
            write_response(&mut stream, "200 OK", &reply_origin, &body);
        }
        ("GET", "/api/presets") => {
            // Protect personal presets & clear history from external allowed origins (such as tmo.gg).
            let local_origin_ok = origin
                .as_deref()
                .map(|o| is_local_ui_origin(o, bound_port))
                .unwrap_or(true);
            if !local_origin_ok || !has_local_hdr {
                write_response(
                    &mut stream,
                    "403 Forbidden",
                    &reply_origin,
                    r#"{"error":"Local UI access required"}"#,
                );
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
            let list = presets.list();
            let insights = insights_cache.get();
            let body = format_presets_response(&list, &insights);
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
                r#"{{"apiVersion":{},"client":"native","version":"{}","isSignin":false,"modules":[{{"id":"warcraft3","version":"1.1.0.0"}}]}}"#,
                API_VERSION,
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

/// `is_local` is `None` when the request has no Origin header.
fn handle_saves(
    method: &str,
    path: &str,
    is_local: Option<bool>,
    has_local_hdr: bool,
    saves: &Arc<Mutex<SaveManager>>,
) -> (&'static str, String) {
    let forbidden = ("403 Forbidden", r#"{"error":"Local UI access required"}"#.to_string());
    if is_local == Some(false) {
        return forbidden;
    }
    let lang = crate::current_lang();
    if method == "GET" && path == "/api/saves" {
        return ("200 OK", lock(saves).to_json(lang));
    }
    if method != "POST" {
        return ("404 Not Found", r#"{"error":"Not found"}"#.to_string());
    }
    if is_local != Some(true) || !has_local_hdr {
        return forbidden;
    }
    if path == "/api/saves/backup-now" {
        let report = lock(saves).backup_now();
        let status = if report.error.is_some() { "500 Internal Server Error" } else { "200 OK" };
        return (status, result_json(report.ok(), &report.message(lang), report.created));
    }
    let Some(id) = path.strip_prefix("/api/saves/restore/") else {
        return ("404 Not Found", r#"{"error":"Not found"}"#.to_string());
    };
    match crate::restore_save(saves, id) {
        Ok(entry) => ("200 OK", result_json(true, &restored_message(&entry, lang), 0)),
        Err(e) => {
            let status = match e {
                SaveError::InvalidId => "400 Bad Request",
                SaveError::NotFound => "404 Not Found",
                SaveError::Busy | SaveError::Corrupt => "409 Conflict",
                _ => "500 Internal Server Error",
            };
            (status, result_json(false, &e.message(lang), 0))
        }
    }
}

fn handle_save_preset(
    stream: &mut TcpStream,
    reply_origin: &str,
    body_bytes: &[u8],
    presets: &Arc<PresetStore>,
    insights_cache: &Arc<ClearInsightsCache>,
) {
    let Ok(body_str) = std::str::from_utf8(body_bytes) else {
        write_response(stream, "400 Bad Request", reply_origin, r#"{"error":"Invalid UTF-8"}"#);
        return;
    };
    let Some(JsonVal::Obj(map)) = parse_json(body_str) else {
        write_response(stream, "400 Bad Request", reply_origin, r#"{"error":"Invalid JSON"}"#);
        return;
    };
    let name = match map.get("name") {
        Some(JsonVal::Str(s)) => s.as_str(),
        _ => "",
    };
    let map_label = match map.get("mapLabel") {
        Some(JsonVal::Str(s)) => s.as_str(),
        _ => "",
    };
    let raw_pins: Vec<String> = match map.get("pins") {
        Some(JsonVal::Arr(vs)) => vs
            .iter()
            .filter_map(|v| match v {
                JsonVal::Str(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    match presets.save_preset(name, raw_pins, map_label) {
        Ok(_) => {
            let list = presets.list();
            let insights = insights_cache.get();
            let body = format_presets_response(&list, &insights);
            write_response(stream, "200 OK", reply_origin, &body);
        }
        Err(PresetError::InvalidInput(_)) => {
            write_response(stream, "400 Bad Request", reply_origin, r#"{"error":"Invalid preset"}"#);
        }
        Err(PresetError::LimitReached) => {
            write_response(stream, "400 Bad Request", reply_origin, r#"{"error":"Preset limit reached"}"#);
        }
        Err(PresetError::StorageCorrupt | PresetError::IoFailed) => {
            write_response(stream, "500 Internal Server Error", reply_origin, r#"{"error":"Storage error"}"#);
        }
    }
}

fn handle_delete_preset(
    stream: &mut TcpStream,
    reply_origin: &str,
    raw_id: &str,
    presets: &Arc<PresetStore>,
    insights_cache: &Arc<ClearInsightsCache>,
) {
    match presets.delete_preset(raw_id) {
        Ok(_) => {
            let list = presets.list();
            let insights = insights_cache.get();
            let body = format_presets_response(&list, &insights);
            write_response(stream, "200 OK", reply_origin, &body);
        }
        Err(PresetError::InvalidInput(_) | PresetError::LimitReached) => {
            write_response(stream, "400 Bad Request", reply_origin, r#"{"error":"Invalid preset ID"}"#);
        }
        Err(PresetError::StorageCorrupt | PresetError::IoFailed) => {
            write_response(stream, "500 Internal Server Error", reply_origin, r#"{"error":"Storage error"}"#);
        }
    }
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
    let mut out = String::with_capacity(480);
    out.push_str(r#"{"apiVersion":1,"attached":"#);
    out.push_str(if snap.attached { "true" } else { "false" });
    out.push_str(r#","inGame":"#);
    out.push_str(if snap.in_game { "true" } else { "false" });
    out.push_str(r#","sessionId":""#);
    out.push_str(&escape_json(&snap.overlay_session));
    out.push_str(r#"","matchElapsedSec":"#);
    out.push_str(&snap.match_elapsed_sec.to_string());
    out.push_str(r#","matchElapsedPartial":"#);
    out.push_str(if snap.match_elapsed_partial { "true" } else { "false" });
    out.push_str(r#","gold":"#);
    match (snap.in_game, snap.gold) {
        (true, Some(g)) => out.push_str(&g.to_string()),
        _ => out.push_str("null"),
    }
    out.push_str(r#","lumber":"#);
    match (snap.in_game, snap.lumber) {
        (true, Some(l)) => out.push_str(&l.to_string()),
        _ => out.push_str("null"),
    }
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
    out.push_str(r#","matchMilestones":["#);
    if snap.in_game {
        for (idx, (code, sec)) in snap.match_milestones.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(r#"["#);
            out.push('"');
            out.push_str(&escape_json(code));
            out.push_str(r#"","#);
            out.push_str(&sec.to_string());
            out.push(']');
        }
    }
    out.push_str("]}");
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

/// JSON reply that no other origin may read or embed.
fn write_private_response(stream: &mut TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Vary: Origin\r\n\
         Connection: close\r\n\r\n\
         {body}",
        len = body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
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
            let presets = Arc::new(PresetStore::new(pins_dir.join("presets.json")));
            let clears_path = pins_dir.join("clears.json");
            let saves = Arc::new(Mutex::new(SaveManager::new(
                pins_dir.join("CustomMapData"),
                pins_dir.join("save_backups"),
                pins_dir.join("save_config.json"),
            )));
            let shared = Arc::new(RwLock::new(Snapshot {
                attached: true,
                in_game: true,
                pid: 999,
                local_player_id: 0,
                match_elapsed_sec: 842,
                gold: Some(4250),
                lumber: Some(7),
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
            let srv = LocalServer::start(0, shared, catalog, pins, presets, saves, clears_path, handler)
                .expect("start test server");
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
        // The embedded copy is compressed. What is served must be the source file, byte for byte.
        assert!(r_ui.split_once("\r\n\r\n").unwrap().1 == include_str!("helper_ui.html"));

        let r_live = t.get("/api/live", &host, None);
        assert!(r_live.starts_with("HTTP/1.1 200 OK"));
        assert!(r_live.contains(r#""apiVersion":1"#));
        assert!(r_live.contains(r#""inGame":true"#));
        assert!(r_live.contains(r#""matchElapsedSec":842"#));
        assert!(r_live.contains(r#""gold":4250"#));
        assert!(r_live.contains(r#""lumber":7"#));
        assert!(r_live.contains(r#""pins":[]"#));
        assert!(r_live.contains(r#""pinsRev":0"#));

        // format_live_json edge cases: independent null/0 and lobby suppression
        let zero_partial = format_live_json(
            &Snapshot {
                attached: true,
                in_game: true,
                gold: Some(0),
                lumber: None,
                ..Snapshot::default()
            },
            "ORDR",
            "v1",
            "",
            &[],
            0,
        );
        assert!(zero_partial.contains(r#""gold":0"#));
        assert!(zero_partial.contains(r#""lumber":null"#));
        assert!(crate::json::parse_json(&zero_partial).is_some());

        let lobby = format_live_json(
            &Snapshot {
                attached: true,
                in_game: false,
                gold: Some(999),
                lumber: Some(9),
                ..Snapshot::default()
            },
            "ORDR",
            "v1",
            "",
            &[],
            0,
        );
        assert!(lobby.contains(r#""gold":null"#));
        assert!(lobby.contains(r#""lumber":null"#));
        assert!(crate::json::parse_json(&lobby).is_some());

        // Presets CRUD + TCP-split JSON POST body (requires X-ORDR-Local header)
        let r_pre0 = t.raw(&format!(
            "GET /api/presets HTTP/1.1\r\nHost: {}\r\nX-ORDR-Local: 1\r\n\r\n",
            host
        ));
        assert!(r_pre0.starts_with("HTTP/1.1 200 OK"), "{}", r_pre0);
        assert!(r_pre0.contains(r#""apiVersion":1"#));
        assert!(r_pre0.contains(r#""presets":[]"#));

        let payload = r#"{"name":"방깍 3초월","pins":["H099","H092","H091"],"mapLabel":"ORDR_S2_2.334"}"#;
        let mut s = TcpStream::connect(("127.0.0.1", t.srv.port())).unwrap();
        let hdr = format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            host, host, payload.len()
        );
        s.write_all(hdr.as_bytes()).unwrap();
        s.flush().unwrap();
        thread::sleep(Duration::from_millis(25));
        s.write_all(&payload.as_bytes()[..20]).unwrap();
        s.flush().unwrap();
        thread::sleep(Duration::from_millis(25));
        s.write_all(&payload.as_bytes()[20..]).unwrap();
        let mut r_pre_save = String::new();
        s.read_to_string(&mut r_pre_save).unwrap();
        assert!(r_pre_save.starts_with("HTTP/1.1 200 OK"), "{}", r_pre_save);
        assert!(r_pre_save.contains("방깍 3초월"));
        assert!(r_pre_save.contains(r#""pins":["H099","H092","H091"]"#));

        // Strict Content-Length & Transfer-Encoding validation
        let r_nolen = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\n\r\n{{}}",
            host, host
        ));
        assert!(r_nolen.starts_with("HTTP/1.1 411 Length Required"), "{}", r_nolen);

        let r_neg = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: -5\r\n\r\n",
            host, host
        ));
        assert!(r_neg.starts_with("HTTP/1.1 400 Bad Request"), "{}", r_neg);

        let r_dup = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{{}}",
            host, host
        ));
        assert!(r_dup.starts_with("HTTP/1.1 400 Bad Request"), "{}", r_dup);

        let r_ovf = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 99999999999999999999999999\r\n\r\n",
            host, host
        ));
        assert!(r_ovf.starts_with("HTTP/1.1 413 Payload Too Large"), "{}", r_ovf);

        let r_big = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 4097\r\n\r\n",
            host, host
        ));
        assert!(r_big.starts_with("HTTP/1.1 413 Payload Too Large"), "{}", r_big);

        let r_chunked = t.raw(&format!(
            "POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            host, host
        ));
        assert!(r_chunked.starts_with("HTTP/1.1 501 Not Implemented"), "{}", r_chunked);

        let r_431 = t.raw(&format!(
            "GET /status HTTP/1.1\r\nHost: {}\r\nX-Pad: {}\r\n\r\n",
            host, "a".repeat(9000)
        ));
        assert!(r_431.starts_with("HTTP/1.1 431 Request Header Fields Too Large"), "{}", r_431);

        // Extract saved ID and delete
        let id_start = r_pre_save.find(r#""id":""#).unwrap() + 6;
        let id_end = id_start + r_pre_save[id_start..].find('"').unwrap();
        let saved_id = &r_pre_save[id_start..id_end];
        let r_pre_del = t.raw(&format!(
            "POST /api/presets/delete/{} HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n",
            saved_id, host, host
        ));
        assert!(r_pre_del.starts_with("HTTP/1.1 200 OK"), "{}", r_pre_del);
        assert!(r_pre_del.contains(r#""presets":[]"#));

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

        // /api/pins & /api/presets mutating routes must reject external origins, no-Origin, and missing X-ORDR-Local
        for req in [
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: https://evil.example\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nX-ORDR-Local: 1\r\nContent-Length: 0\r\n\r\n", host),
            format!("POST /api/pins/H0BK HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nContent-Length: 0\r\n\r\n", host, host),
            format!("POST /api/presets/save HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\nX-ORDR-Local: 1\r\nContent-Length: 2\r\n\r\n{{}}", host),
            format!("POST /api/presets/delete/p_1_0 HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\nContent-Length: 0\r\n\r\n", host, host),
            format!("GET /api/presets HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\nX-ORDR-Local: 1\r\n\r\n", host),
            format!("GET /api/presets HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\n\r\n", host, host),
        ] {
            let r = t.raw(&req);
            assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{}", r);
        }

        assert!(t.captured.lock().unwrap().is_empty());
        t.srv.stop();
    }

    #[test]
    fn saves_api_is_same_origin_only() {
        let t = TestServer::start();
        let host = format!("127.0.0.1:{}", t.srv.port());
        let local = format!("http://{}", host);
        let set = t.pins_dir.join("CustomMapData/ORDR2/ORDR2_Tester#1");
        std::fs::create_dir_all(&set).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        let write_set = |value: &str| {
            for (name, v) in [("(indice).txt", "1"), ("0.txt", value), ("(attribute).txt", "-77")] {
                let text = format!("call BlzSetAbilityTooltip('AZZZ',\"{}\", 0)", v);
                std::fs::write(set.join(name), text).unwrap();
                let f = std::fs::OpenOptions::new().write(true).open(set.join(name)).unwrap();
                f.set_modified(old).unwrap();
            }
        };
        write_set("first");

        for origin in [None, Some(local.as_str())] {
            let r = t.get("/api/saves", &host, origin);
            assert!(r.starts_with("HTTP/1.1 200 OK"), "{}", r);
            assert!(r.contains(r#""autoBackup":true"#) && r.contains(r#""mirrorDir":null"#));
            assert!(!r.contains("Access-Control-Allow-Origin"));
        }
        for origin in ["https://tmo.gg", "https://evil.example", "null", "http://127.0.0.1:1"] {
            let r = t.get("/api/saves", &host, Some(origin));
            assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{} -> {}", origin, r);
            assert!(!r.contains("Access-Control-Allow-Origin"));
        }
        let r = t.raw(&format!("OPTIONS /api/saves HTTP/1.1\r\nHost: {}\r\nOrigin: https://tmo.gg\r\n\r\n", host));
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{}", r);
        let r = t.get("/api/saves", "evil.example", None);
        assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{}", r);

        let post = |path: &str, headers: &str| {
            t.raw(&format!("POST {} HTTP/1.1\r\nHost: {}\r\n{}Content-Length: 0\r\n\r\n", path, host, headers))
        };
        let trusted = format!("Origin: {}\r\nX-ORDR-Local: 1\r\n", local);
        for path in ["/api/saves/backup-now", "/api/saves/restore/1766000000_abcdef12_0"] {
            for headers in [
                String::new(),
                "X-ORDR-Local: 1\r\n".to_string(),
                format!("Origin: {}\r\n", local),
                "Origin: https://tmo.gg\r\nX-ORDR-Local: 1\r\n".to_string(),
                "Origin: https://evil.example\r\nX-ORDR-Local: 1\r\n".to_string(),
            ] {
                let r = post(path, &headers);
                assert!(r.starts_with("HTTP/1.1 403 Forbidden"), "{} {} -> {}", path, headers, r);
            }
        }
        assert!(!t.pins_dir.join("save_backups").exists());

        let r = post("/api/saves/backup-now", &trusted);
        assert!(r.starts_with("HTTP/1.1 200 OK") && r.contains(r#""created":1"#), "{}", r);
        let r = t.get("/api/saves", &host, None);
        assert!(r.contains(r#""totalBackups":1"#) && r.contains("Tester#1"), "{}", r);
        let id = r.split(r#""id":""#).nth(1).unwrap().split('"').next().unwrap().to_string();

        write_set("second");
        let r = post(&format!("/api/saves/restore/{}", id), &trusted);
        assert!(r.starts_with("HTTP/1.1 200 OK") && r.contains(r#""ok":true"#), "{}", r);
        assert!(std::fs::read_to_string(set.join("0.txt")).unwrap().contains("first"));
        let r = post("/api/saves/restore/1766000000_abcdef12_0", &trusted);
        assert!(r.starts_with("HTTP/1.1 404 Not Found"), "{}", r);
        let r = post("/api/saves/restore/..%2F..%2Fetc", &trusted);
        assert!(r.starts_with("HTTP/1.1 400 Bad Request"), "{}", r);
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
    fn duplicate_or_missing_security_headers_are_rejected() {
        let t = TestServer::start();
        let host = format!("127.0.0.1:{}", t.srv.port());
        let origins = [format!("http://{}", host), "https://evil.example".to_string()];
        for path in ["/api/saves", "/status", "/warcraft3/postchat/rebecca"] {
            for (h1, h2) in [(host.as_str(), "evil.example"), ("evil.example", host.as_str()), (&host, &host)] {
                let r = t.raw(&format!("GET {} HTTP/1.1\r\nHost: {}\r\nhost: {}\r\n\r\n", path, h1, h2));
                assert!(r.starts_with("HTTP/1.1 400 Bad Request"), "{}", r);
            }
            for (o1, o2) in [(&origins[0], &origins[1]), (&origins[1], &origins[0])] {
                let r = t.raw(&format!(
                    "GET {} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nORIGIN: {}\r\n\r\n",
                    path, host, o1, o2
                ));
                assert!(r.starts_with("HTTP/1.1 400 Bad Request"), "{}", r);
            }
        }
        let r = t.raw("GET /api/saves HTTP/1.1\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 400 Bad Request"), "{}", r);
        let r = t.raw(&format!(
            "POST /api/saves/backup-now HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-ORDR-Local: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            host, origins[0]
        ));
        assert!(r.starts_with("HTTP/1.1 501 Not Implemented"), "{}", r);
        assert!(!t.pins_dir.join("save_backups").exists() && t.captured.lock().unwrap().is_empty());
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
