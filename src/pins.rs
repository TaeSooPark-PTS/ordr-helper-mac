use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::json::{escape_json, parse_json, JsonVal};
use crate::map_extract::is_safe_fourcc;

/// Maximum number of simultaneously pinned build goals.
pub const MAX_PINS: usize = 3;

#[derive(Debug, Clone)]
struct PinState {
    pins: Vec<String>,
    rev: u64,
}

/// Thread-safe, atomically persisted store for pinned build goals (`pins.json`).
/// Shared across the local browser UI and the native WKWebView overlay via `/api/live`.
pub struct PinStore {
    path: PathBuf,
    inner: Mutex<PinState>,
}

impl PinStore {
    pub fn new_default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let path = PathBuf::from(&home).join("Library/Application Support/ordr_helper_mac/pins.json");
        Self::new(path)
    }

    pub fn new(path: PathBuf) -> Self {
        let loaded = read_pins_file(&path).unwrap_or_default();
        let rev = if loaded.is_empty() { 0 } else { 1 };
        Self {
            path,
            inner: Mutex::new(PinState { pins: loaded, rev }),
        }
    }

    pub fn snapshot(&self) -> (Vec<String>, u64) {
        match self.inner.lock() {
            Ok(g) => (g.pins.clone(), g.rev),
            Err(poisoned) => {
                let g = poisoned.into_inner();
                (g.pins.clone(), g.rev)
            }
        }
    }

    /// Replaces the current pinned goal list, bumps the monotonic revision, and atomically
    /// writes `pins.json` while holding the lock so concurrent HTTP threads cannot race.
    pub fn set_pins(&self, next: Vec<String>) -> Result<(Vec<String>, u64), String> {
        let clean = sanitize_pins(next);
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.rev = guard.rev.saturating_add(1);
        guard.pins = clean.clone();
        let rev = guard.rev;
        write_pins_atomic(&self.path, &clean)?;
        Ok((clean, rev))
    }
}

/// Deduplicates, preserves exact case (e.g. `H0BK`), drops invalid FourCC codes, and caps at [`MAX_PINS`].
pub fn sanitize_pins<I, S>(items: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Vec::with_capacity(MAX_PINS);
    for raw in items {
        let s = raw.as_ref().trim();
        if !is_safe_fourcc(s) {
            continue;
        }
        if out.iter().any(|existing: &String| existing == s) {
            continue;
        }
        out.push(s.to_string());
        if out.len() >= MAX_PINS {
            break;
        }
    }
    out
}

/// Parses the path segment after `/api/pins/` (comma-separated FourCCs, percent-encoded commas allowed).
/// Empty segment or `"clear"` clears all pins; any non-FourCC token returns `Err`.
pub fn parse_pins_segment(raw_segment: &str) -> Result<Vec<String>, &'static str> {
    let decoded = percent_decode_ascii(raw_segment)?;
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("clear") {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(MAX_PINS);
    for part in trimmed.split(',') {
        let token = part.trim();
        if !is_safe_fourcc(token) {
            return Err("Invalid unit ID in pins");
        }
        if !out.iter().any(|existing: &String| existing == token) && out.len() < MAX_PINS {
            out.push(token.to_string());
        }
    }
    Ok(out)
}

fn percent_decode_ascii(raw: &str) -> Result<String, &'static str> {
    let bytes = raw.as_bytes();
    if bytes.len() > 128 {
        return Err("Pins segment too long");
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("Incomplete percent escape");
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or("Invalid percent escape")?;
            let lo = hex_nibble(bytes[i + 2]).ok_or("Invalid percent escape")?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "Invalid UTF-8 in pins")
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn read_pins_file(path: &Path) -> Option<Vec<String>> {
    let text = fs::read_to_string(path).ok()?;
    let val = parse_json(&text)?;
    let arr = match val {
        JsonVal::Obj(map) => match map.get("pins") {
            Some(JsonVal::Arr(items)) => items.clone(),
            _ => return Some(Vec::new()),
        },
        JsonVal::Arr(items) => items,
        _ => return None,
    };
    let mut raw = Vec::new();
    for item in arr {
        if let JsonVal::Str(s) = item {
            raw.push(s);
        }
    }
    Some(sanitize_pins(raw))
}

fn write_pins_atomic(path: &Path, pins: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("pins 디렉터리 생성 실패: {}", e))?;
    }
    let mut json = String::with_capacity(64);
    json.push_str(r#"{"pins":["#);
    for (idx, id) in pins.iter().enumerate() {
        if idx > 0 {
            json.push(',');
        }
        json.push('"');
        json.push_str(&escape_json(id));
        json.push('"');
    }
    json.push_str("]}\n");

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pins.json");
    let tmp_path = path.with_file_name(format!(".{}.tmp.{}", file_name, std::process::id()));
    fs::write(&tmp_path, json.as_bytes()).map_err(|e| format!("pins 임시 파일 쓰기 실패: {}", e))?;
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("pins 파일 교체 실패: {}", e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!("ordr_pins_test_{}_{}_{}", label, std::process::id(), nanos))
            .join("pins.json")
    }

    #[test]
    fn sanitize_pins_preserves_case_dedups_and_caps() {
        let clean = sanitize_pins(["H0BK", "h02P", "H0BK", "bad!", "h003", "h004"]);
        assert_eq!(clean, vec!["H0BK", "h02P", "h003"]);
    }

    #[test]
    fn parse_pins_segment_validation() {
        assert_eq!(parse_pins_segment("").unwrap(), Vec::<String>::new());
        assert_eq!(parse_pins_segment("clear").unwrap(), Vec::<String>::new());
        assert_eq!(
            parse_pins_segment("H0BK,h02P%2Ch003,h004").unwrap(),
            vec!["H0BK", "h02P", "h003"]
        );
        assert!(parse_pins_segment("H0BK,bad!").is_err());
        assert!(parse_pins_segment("H0BK,,h02P").is_err());
        assert!(parse_pins_segment("too_long_id").is_err());
        assert!(parse_pins_segment("%ZZ").is_err());
    }

    #[test]
    fn pin_store_atomic_round_trip_and_clear() {
        let path = unique_temp_path("roundtrip");
        let dir = path.parent().unwrap().to_path_buf();

        let store = PinStore::new(path.clone());
        assert_eq!(store.snapshot(), (Vec::<String>::new(), 0));

        let (saved, rev1) = store
            .set_pins(vec!["H0BK".into(), "h02P".into(), "H0BK".into()])
            .expect("save pins");
        assert_eq!(saved, vec!["H0BK", "h02P"]);
        assert_eq!(rev1, 1);

        // Reload from disk in a fresh store instance
        let reloaded = PinStore::new(path.clone());
        let (pins2, rev2) = reloaded.snapshot();
        assert_eq!(pins2, vec!["H0BK", "h02P"]);
        assert_eq!(rev2, 1);

        // Clear all pins
        let (cleared, rev3) = reloaded.set_pins(vec![]).expect("clear pins");
        assert!(cleared.is_empty());
        assert_eq!(rev3, 2);

        let reloaded2 = PinStore::new(path.clone());
        assert!(reloaded2.snapshot().0.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_store_survives_corrupt_json() {
        let path = unique_temp_path("corrupt");
        let dir = path.parent().unwrap().to_path_buf();
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, b"{not valid json").unwrap();

        let store = PinStore::new(path.clone());
        assert!(store.snapshot().0.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
