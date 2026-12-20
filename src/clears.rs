use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::reader::Snapshot;

/// Warcraft III `playergameresult` constants from `common.j`.
pub const PLAYER_GAME_RESULT_VICTORY: i32 = 0;
pub const PLAYER_GAME_RESULT_NEUTRAL: i32 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearRecord {
    pub session_id: String,
    pub cleared_at_unix: u64,
    pub cleared_at_iso: String,
    pub trigger: String,
    pub player_id: i32,
    pub duration_sec: u64,
    pub owned_unit_total: u32,
    pub units: BTreeMap<String, u32>,
    pub record_items: Vec<String>,
    pub gorosei: Vec<String>,
    pub abilities: Vec<String>,
    pub evolution_code: Option<String>,
    pub banned: Vec<String>,
    pub save_file: Option<String>,
    pub save_snippet: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ClearEvent {
    pub total_count: usize,
    pub summary_line: String,
}

pub struct ClearTracker {
    clears_path: PathBuf,
    custom_map_data_dir: PathBuf,
    records: Vec<ClearRecord>,

    active_session: String,
    match_started_at: Option<Instant>,
    prev_game_result: i32,
    recorded_victory: bool,
    recorded_custom_data: bool,
    last_in_game_snap: Option<Snapshot>,
    rich_in_game_snap: Option<Snapshot>,
    post_game_deadline: Option<Instant>,
    baseline_files: HashMap<PathBuf, (u64, u128)>,
    last_fs_scan: Option<Instant>,
}

impl ClearTracker {
    pub fn new_default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let clears_path = PathBuf::from(&home)
            .join("Library/Application Support/ordr_helper_mac/clears.json");
        let custom_map_data_dir = PathBuf::from(&home)
            .join("Library/Application Support/Blizzard/Warcraft III/CustomMapData");
        Self::new(clears_path, custom_map_data_dir)
    }

    pub fn new(clears_path: PathBuf, custom_map_data_dir: PathBuf) -> Self {
        let records = load_records(&clears_path);
        let baseline_files = snapshot_dir_files(&custom_map_data_dir, 3);
        Self {
            clears_path,
            custom_map_data_dir,
            records,
            active_session: String::new(),
            match_started_at: None,
            prev_game_result: -1,
            recorded_victory: false,
            recorded_custom_data: false,
            last_in_game_snap: None,
            rich_in_game_snap: None,
            post_game_deadline: None,
            baseline_files,
            last_fs_scan: None,
        }
    }

    pub fn clears_path(&self) -> &Path {
        &self.clears_path
    }

    #[allow(dead_code)]
    pub fn total_count(&self) -> usize {
        self.records.len()
    }

    pub fn latest_summary(&self) -> String {
        if let Some(last) = self.records.last() {
            let src = match last.trigger.as_str() {
                "memory_victory" => "승리감지",
                "custom_map_data" => "세이브감지",
                "memory_victory+custom_map_data" => "승리+세이브",
                _ => "수동저장",
            };
            let short_ts = last
                .cleared_at_iso
                .get(5..16)
                .unwrap_or(&last.cleared_at_iso)
                .replace('T', " ");
            format!(
                "클리어 기록: 총 {}회 (최근 {} · {} · {}기)",
                self.records.len(),
                short_ts,
                src,
                last.owned_unit_total
            )
        } else {
            "클리어 기록: 0회 (승리·세이브 자동 저장)".into()
        }
    }

    /// Observe each 350ms WC3 snapshot and trigger automatic clear recording when:
    /// 1) Local player game result transitions NEUTRAL (3) -> VICTORY (0)
    /// 2) Warcraft III writes a new/updated save file in `CustomMapData` during or right after a match
    pub fn observe(&mut self, snap: &Snapshot) -> Option<ClearEvent> {
        let now = Instant::now();
        let mut event = None;

        if snap.in_game {
            if self.active_session != snap.overlay_session {
                self.active_session = snap.overlay_session.clone();
                self.match_started_at = Some(now);
                self.prev_game_result = -1;
                self.recorded_victory = false;
                self.recorded_custom_data = false;
                self.last_in_game_snap = None;
                self.rich_in_game_snap = None;
                self.post_game_deadline = None;
                self.baseline_files = snapshot_dir_files(&self.custom_map_data_dir, 3);
                self.last_fs_scan = Some(now);
            }

            // Preserve the richest snapshot of this match in case victory clears units on screen
            if snap.owned_unit_total > 0 || self.rich_in_game_snap.is_none() {
                self.rich_in_game_snap = Some(snap.clone());
            }
            self.last_in_game_snap = Some(snap.clone());
            self.post_game_deadline = None;

            // Detector 1: Memory-based Victory transition (NEUTRAL 3 -> VICTORY 0)
            if self.prev_game_result == PLAYER_GAME_RESULT_NEUTRAL
                && snap.local_player_game_result == PLAYER_GAME_RESULT_VICTORY
                && !self.recorded_victory
            {
                let best = self.rich_in_game_snap.as_ref().unwrap_or(snap).clone();
                self.recorded_victory = true;
                event = self.upsert_record(&best, "memory_victory", None, None);
            }
            if snap.local_player_game_result >= 0 {
                self.prev_game_result = snap.local_player_game_result;
            }
        } else if !self.active_session.is_empty() && self.post_game_deadline.is_none() {
            // Match just ended: keep watching CustomMapData for 15 seconds for late save flush
            self.post_game_deadline = Some(now + Duration::from_secs(15));
        }

        // Detector 2: CustomMapData watcher (while in-game or within 15s post-game grace window)
        let watch_fs = snap.in_game
            || self
                .post_game_deadline
                .map(|dl| now <= dl)
                .unwrap_or(false);
        if watch_fs && !self.active_session.is_empty() {
            let due = self
                .last_fs_scan
                .map(|t| now.duration_since(t) >= Duration::from_millis(1200))
                .unwrap_or(true);
            if due {
                self.last_fs_scan = Some(now);
                if let Some((rel_path, snippet)) = self.poll_custom_map_data_change() {
                    if !self.recorded_custom_data {
                        self.recorded_custom_data = true;
                        let best = self
                            .rich_in_game_snap
                            .as_ref()
                            .or(self.last_in_game_snap.as_ref())
                            .unwrap_or(snap)
                            .clone();
                        let trigger = if self.recorded_victory {
                            "memory_victory+custom_map_data"
                        } else {
                            "custom_map_data"
                        };
                        event = self.upsert_record(&best, trigger, Some(rel_path), snippet);
                    }
                }
            }
        }

        event
    }

    /// Manual backup save triggered from the menu bar ("현재 판 클리어 수동 저장").
    pub fn record_manual(&mut self, current: &Snapshot) -> Result<ClearEvent, String> {
        let candidate = if current.in_game {
            self.rich_in_game_snap
                .as_ref()
                .filter(|s| s.overlay_session == current.overlay_session && s.owned_unit_total > current.owned_unit_total)
                .unwrap_or(current)
                .clone()
        } else if let Some(ref last) = self.rich_in_game_snap.as_ref().or(self.last_in_game_snap.as_ref()) {
            (*last).clone()
        } else {
            return Err("저장할 진행 중/최근 게임 데이터가 없습니다.".into());
        };

        self.upsert_record(&candidate, "manual", None, None)
            .ok_or_else(|| "클리어 기록 파일 저장에 실패했습니다.".into())
    }

    fn poll_custom_map_data_change(&mut self) -> Option<(String, Option<String>)> {
        let current = snapshot_dir_files(&self.custom_map_data_dir, 3);
        let mut changed: Option<(PathBuf, u128)> = None;
        for (path, &(len, mtime)) in &current {
            if len == 0 || len > 256 * 1024 {
                continue;
            }
            let prev = self.baseline_files.get(path);
            if prev.map(|p| *p != (len, mtime)).unwrap_or(true) {
                if changed.as_ref().map(|c| mtime >= c.1).unwrap_or(true) {
                    changed = Some((path.clone(), mtime));
                }
            }
        }
        self.baseline_files = current;
        let (path, _) = changed?;
        let rel = path
            .strip_prefix(&self.custom_map_data_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let snippet = extract_save_snippet(&path);
        Some((rel, snippet))
    }

    fn upsert_record(
        &mut self,
        snap: &Snapshot,
        trigger: &str,
        save_file: Option<String>,
        save_snippet: Option<String>,
    ) -> Option<ClearEvent> {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let duration_sec = self
            .match_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        let session_id = if snap.overlay_session.is_empty() {
            format!("manual-{}", now_unix)
        } else {
            snap.overlay_session.clone()
        };

        if let Some(existing) = self.records.iter_mut().find(|r| r.session_id == session_id) {
            if trigger == "memory_victory+custom_map_data"
                || (existing.trigger == "memory_victory" && trigger == "custom_map_data")
                || (existing.trigger == "custom_map_data" && trigger == "memory_victory")
            {
                existing.trigger = "memory_victory+custom_map_data".into();
            } else if existing.trigger == "manual" && trigger != "manual" {
                existing.trigger = trigger.into();
            }
            if save_file.is_some() {
                existing.save_file = save_file;
            }
            if save_snippet.is_some() {
                existing.save_snippet = save_snippet;
            }
            if snap.owned_unit_total >= existing.owned_unit_total {
                existing.owned_unit_total = snap.owned_unit_total;
                existing.units = snap.units.clone();
                existing.record_items = snap.record_items.clone();
                existing.gorosei = snap.gorosei.clone();
                existing.abilities = snap.abilities.clone();
                existing.evolution_code = snap.evolution_code.clone();
                existing.banned = snap.banned.clone();
            }
            if duration_sec > existing.duration_sec {
                existing.duration_sec = duration_sec;
            }
        } else {
            self.records.push(ClearRecord {
                session_id,
                cleared_at_unix: now_unix,
                cleared_at_iso: format_iso_utc(now_unix),
                trigger: trigger.into(),
                player_id: if snap.local_player_id >= 0 {
                    snap.local_player_id + 1
                } else {
                    0
                },
                duration_sec,
                owned_unit_total: snap.owned_unit_total,
                units: snap.units.clone(),
                record_items: snap.record_items.clone(),
                gorosei: snap.gorosei.clone(),
                abilities: snap.abilities.clone(),
                evolution_code: snap.evolution_code.clone(),
                banned: snap.banned.clone(),
                save_file,
                save_snippet,
            });
        }

        if save_records_atomic(&self.clears_path, &self.records).is_err() {
            return None;
        }
        Some(ClearEvent {
            total_count: self.records.len(),
            summary_line: self.latest_summary(),
        })
    }
}

fn snapshot_dir_files(root: &Path, max_depth: usize) -> HashMap<PathBuf, (u64, u128)> {
    let mut out = HashMap::new();
    walk_dir(root, 0, max_depth, &mut out);
    out
}

fn walk_dir(dir: &Path, depth: usize, max_depth: usize, out: &mut HashMap<PathBuf, (u64, u128)>) {
    if depth > max_depth {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            walk_dir(&path, depth + 1, max_depth, out);
        } else if meta.is_file() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(ext.as_str(), "txt" | "pld" | "json") {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                out.insert(path, (meta.len(), mtime));
            }
        }
    }
}

fn extract_save_snippet(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("function ")
            || line.starts_with("endfunction")
            || line.starts_with("//")
            || line.contains("PreloadEnd")
        {
            continue;
        }
        let cleaned = if let (Some(q1), Some(q2)) = (line.find('"'), line.rfind('"')) {
            if q2 > q1 + 1 {
                line[q1 + 1..q2].trim()
            } else {
                line
            }
        } else {
            line
        };
        if cleaned.is_empty() {
            continue;
        }
        let truncated: String = cleaned.chars().take(160).collect();
        return Some(truncated);
    }
    None
}

/// Converts Unix epoch seconds to UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`) without external crates.
pub fn format_iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    // Howard Hinnant civil_from_days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, m, d, hour, min, sec
    )
}

// MARK: - Atomic JSON Serialization & Minimal Zero-Crate Deserializer

fn save_records_atomic(path: &Path, records: &[ClearRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
    }
    let json = serialize_records(records);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| format!("write tmp failed: {}", e))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename failed: {}", e))?;
    Ok(())
}

pub fn serialize_records(records: &[ClearRecord]) -> String {
    let mut out = String::from("[\n");
    for (idx, r) in records.iter().enumerate() {
        if idx > 0 {
            out.push_str(",\n");
        }
        out.push_str("  {\n");
        out.push_str(&format!("    \"session_id\": \"{}\",\n", esc(&r.session_id)));
        out.push_str(&format!("    \"cleared_at_unix\": {},\n", r.cleared_at_unix));
        out.push_str(&format!("    \"cleared_at_iso\": \"{}\",\n", esc(&r.cleared_at_iso)));
        out.push_str(&format!("    \"trigger\": \"{}\",\n", esc(&r.trigger)));
        out.push_str(&format!("    \"player_id\": {},\n", r.player_id));
        out.push_str(&format!("    \"duration_sec\": {},\n", r.duration_sec));
        out.push_str(&format!("    \"owned_unit_total\": {},\n", r.owned_unit_total));

        out.push_str("    \"units\": {");
        for (i, (k, v)) in r.units.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("\"{}\": {}", esc(k), v));
        }
        out.push_str("},\n");

        push_str_array(&mut out, "record_items", &r.record_items, true);
        push_str_array(&mut out, "gorosei", &r.gorosei, true);
        push_str_array(&mut out, "abilities", &r.abilities, true);
        push_opt_str(&mut out, "evolution_code", &r.evolution_code, true);
        push_str_array(&mut out, "banned", &r.banned, true);
        push_opt_str(&mut out, "save_file", &r.save_file, true);
        push_opt_str(&mut out, "save_snippet", &r.save_snippet, false);
        out.push_str("  }");
    }
    out.push_str("\n]\n");
    out
}

fn push_str_array(out: &mut String, key: &str, items: &[String], comma: bool) {
    out.push_str(&format!("    \"{}\": [", key));
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&esc(s));
        out.push('"');
    }
    out.push(']');
    if comma {
        out.push(',');
    }
    out.push('\n');
}

fn push_opt_str(out: &mut String, key: &str, val: &Option<String>, comma: bool) {
    match val {
        Some(s) => out.push_str(&format!("    \"{}\": \"{}\"", key, esc(s))),
        None => out.push_str(&format!("    \"{}\": null", key)),
    }
    if comma {
        out.push(',');
    }
    out.push('\n');
}

fn esc(s: &str) -> String {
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

pub fn load_records(path: &Path) -> Vec<ClearRecord> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_records(&text).unwrap_or_default()
}

#[derive(Debug)]
#[allow(dead_code)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(HashMap<String, JsonVal>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_val(&mut self) -> Option<JsonVal> {
        match self.peek()? {
            b'"' => self.parse_str().map(JsonVal::Str),
            b'[' => self.parse_arr().map(JsonVal::Arr),
            b'{' => self.parse_obj().map(JsonVal::Obj),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Some(JsonVal::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Some(JsonVal::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Some(JsonVal::Null)
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => self.parse_num().map(JsonVal::Num),
            _ => None,
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc_b = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc_b {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        if self.pos + 4 <= self.bytes.len() {
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                            self.pos += 4;
                        }
                    }
                    other => out.push(other as char),
                }
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                let ch = s.chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }

    fn parse_num(&mut self) -> Option<i64> {
        self.skip_ws();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<i64>().ok()
    }

    fn parse_arr(&mut self) -> Option<Vec<JsonVal>> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'[') {
            return None;
        }
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            if self.peek()? == b']' {
                self.pos += 1;
                return Some(out);
            }
            out.push(self.parse_val()?);
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }

    fn parse_obj(&mut self) -> Option<HashMap<String, JsonVal>> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'{') {
            return None;
        }
        self.pos += 1;
        let mut out = HashMap::new();
        loop {
            if self.peek()? == b'}' {
                self.pos += 1;
                return Some(out);
            }
            let key = self.parse_str()?;
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let val = self.parse_val()?;
            out.insert(key, val);
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(out);
                }
                _ => return None,
            }
        }
    }
}

pub fn parse_records(input: &str) -> Option<Vec<ClearRecord>> {
    let mut p = JsonParser::new(input);
    let JsonVal::Arr(arr) = p.parse_val()? else {
        return None;
    };
    let mut records = Vec::with_capacity(arr.len());
    for item in arr {
        let JsonVal::Obj(map) = item else { continue };
        let get_str = |k: &str| match map.get(k) {
            Some(JsonVal::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let get_i64 = |k: &str| match map.get(k) {
            Some(JsonVal::Num(n)) => Some(*n),
            _ => None,
        };
        let get_str_vec = |k: &str| -> Vec<String> {
            match map.get(k) {
                Some(JsonVal::Arr(vs)) => vs
                    .iter()
                    .filter_map(|v| match v {
                        JsonVal::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        };
        let mut units = BTreeMap::new();
        if let Some(JsonVal::Obj(uobj)) = map.get("units") {
            for (uk, uv) in uobj {
                if let JsonVal::Num(n) = uv {
                    if *n >= 0 {
                        units.insert(uk.clone(), *n as u32);
                    }
                }
            }
        }
        records.push(ClearRecord {
            session_id: get_str("session_id").unwrap_or_default(),
            cleared_at_unix: get_i64("cleared_at_unix").unwrap_or(0).max(0) as u64,
            cleared_at_iso: get_str("cleared_at_iso").unwrap_or_default(),
            trigger: get_str("trigger").unwrap_or_else(|| "manual".into()),
            player_id: get_i64("player_id").unwrap_or(0) as i32,
            duration_sec: get_i64("duration_sec").unwrap_or(0).max(0) as u64,
            owned_unit_total: get_i64("owned_unit_total").unwrap_or(0).max(0) as u32,
            units,
            record_items: get_str_vec("record_items"),
            gorosei: get_str_vec("gorosei"),
            abilities: get_str_vec("abilities"),
            evolution_code: get_str("evolution_code"),
            banned: get_str_vec("banned"),
            save_file: get_str("save_file"),
            save_snippet: get_str("save_snippet"),
        });
    }
    Some(records)
}
