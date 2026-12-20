use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use crate::reader::Snapshot;

pub const DEFAULT_PORT: u16 = 25625;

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
    pub fn start(
        port: u16,
        shared: Arc<RwLock<Snapshot>>,
        on_postchat: PostChatHandler,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("127.0.0.1:{} 바인드 실패: {}", port, e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking 실패: {}", e))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);

        thread::Builder::new()
            .name("tmo-http".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let snap_ref = Arc::clone(&shared);
                            let chat_ref = Arc::clone(&on_postchat);
                            thread::spawn(move || handle_client(stream, &snap_ref, &chat_ref));
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(12));
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
            })
            .map_err(|e| format!("서버 스레드 생성 실패: {}", e))?;

        Ok(Self { stop_flag, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_client(mut stream: TcpStream, shared: &Arc<RwLock<Snapshot>>, on_postchat: &PostChatHandler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.split("\r\n");
    let Some(first) = lines.next() else { return };
    let mut parts = first.split_whitespace();
    let Some(method) = parts.next() else { return };
    let Some(full_path) = parts.next() else { return };
    let path = full_path.split('?').next().unwrap_or(full_path);

    let mut host = None;
    let mut origin = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if kl == "host" {
                host = Some(val.to_ascii_lowercase());
            } else if kl == "origin" {
                origin = Some(val.to_string());
            }
        }
    }

    // Host & Origin guard matching official TMO.GG Desktop
    if let Some(ref h) = host {
        if !h.starts_with("127.0.0.1") && !h.starts_with("localhost") {
            write_response(&mut stream, "403 Forbidden", "https://tmo.gg", r#"{"error":"Host not allowed"}"#);
            return;
        }
    }
    let reply_origin = match origin.as_deref() {
        Some("https://tmo.gg") => "https://tmo.gg",
        Some("https://www.tmo.gg") => "https://www.tmo.gg",
        Some(_) => {
            write_response(&mut stream, "403 Forbidden", "https://tmo.gg", r#"{"error":"Origin not allowed"}"#);
            return;
        }
        None => "https://tmo.gg",
    };

    if method == "OPTIONS" {
        write_response(&mut stream, "204 No Content", reply_origin, "");
        return;
    }

    let snap = shared.read().map(|g| g.clone()).unwrap_or_default();

    if method == "GET" {
        if let Some(raw_cmd) = path
            .strip_prefix("/warcraft3/postchat/")
            .or_else(|| path.strip_prefix("/postchat/"))
        {
            match sanitize_postchat_command(raw_cmd) {
                Some(cmd) => {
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
                    write_response(&mut stream, "200 OK", reply_origin, &body);
                }
                None => {
                    write_response(
                        &mut stream,
                        "400 Bad Request",
                        reply_origin,
                        r#"{"error":"Invalid chat message"}"#,
                    );
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }

    match (method, path) {
        ("GET", "/status") => {
            let body = r#"{"client":"native","version":"0.3.0","isSignin":false,"modules":[{"id":"warcraft3","version":"1.1.0.0"}]}"#;
            write_response(&mut stream, "200 OK", reply_origin, body);
        }
        ("GET", "/warcraft3/datas") | ("GET", "/datas") => {
            let body = format_datas_json(&snap);
            write_response(&mut stream, "200 OK", reply_origin, &body);
        }
        ("GET", "/warcraft3/info") | ("GET", "/info") => {
            let body = format!(
                r#"{{"inGame":{},"attached":{},"playerId":{},"platform":"macos-rust","offsets":"{}"}}"#,
                snap.in_game,
                snap.attached,
                snap.local_player_id,
                escape_json(&snap.offset_summary)
            );
            write_response(&mut stream, "200 OK", reply_origin, &body);
        }
        ("POST", "/warcraft3/build-helper/overlay") => {
            write_response(&mut stream, "200 OK", reply_origin, r#"{"ok":true}"#);
        }
        _ => {
            write_response(&mut stream, "404 Not Found", reply_origin, r#"{"error":"Not found"}"#);
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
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

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn write_response(stream: &mut TcpStream, status: &str, origin: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {len}\r\n\
         Cache-Control: no-store\r\n\
         Access-Control-Allow-Origin: {origin}\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, Authorization, Cache-Control\r\n\
         Access-Control-Allow-Private-Network: true\r\n\
         Connection: close\r\n\r\n\
         {body}",
        len = body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
}
