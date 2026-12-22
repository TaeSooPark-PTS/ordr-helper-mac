use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::clears::{archive_path_for, parse_records, ClearRecord};
use crate::json::{escape_json, parse_json, JsonVal};
use crate::pins::sanitize_pins;

/// Maximum number of saved user build presets.
pub const MAX_PRESETS: usize = 30;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetError {
    InvalidInput(&'static str),
    LimitReached,
    StorageCorrupt,
    IoFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildPreset {
    pub id: String,
    pub name: String,
    pub pins: Vec<String>,
    pub map_label: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ClearBuildSummary {
    pub cleared_at_iso: String,
    pub duration_sec: u64,
    pub duration_partial: bool,
    pub map_label: String,
    pub mem_units: Vec<String>,
    pub milestones: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default)]
pub struct ClearInsights {
    pub total_clears: usize,
    pub fastest_sec: u64,
    pub avg_sec: u64,
    pub recent_builds: Vec<ClearBuildSummary>,
}

#[derive(Debug, Default)]
struct PresetInner {
    presets: Vec<BuildPreset>,
    corrupt_unbacked: bool,
}

/// Thread-safe, atomically persisted store for user build presets (`presets.json`).
/// Uses copy-on-write mutation so failed disk writes never leave memory out of sync,
/// and preserves corrupted existing files into `.bak` before overwriting.
pub struct PresetStore {
    path: PathBuf,
    inner: Mutex<PresetInner>,
}

impl PresetStore {
    pub fn new_default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let path = PathBuf::from(&home).join("Library/Application Support/ordr_helper_mac/presets.json");
        Self::new(path)
    }

    pub fn new(path: PathBuf) -> Self {
        let state = match load_presets_file(&path) {
            LoadResult::Loaded(presets) => PresetInner {
                presets,
                corrupt_unbacked: false,
            },
            LoadResult::NotFound => PresetInner {
                presets: Vec::new(),
                corrupt_unbacked: false,
            },
            LoadResult::Corrupt => {
                // Immediately preserve the unreadable/corrupt file as a backup so it is never lost.
                let backed_up = backup_corrupt_file(&path);
                PresetInner {
                    presets: Vec::new(),
                    corrupt_unbacked: !backed_up,
                }
            }
        };
        Self {
            path,
            inner: Mutex::new(state),
        }
    }

    pub fn list(&self) -> Vec<BuildPreset> {
        match self.inner.lock() {
            Ok(g) => g.presets.clone(),
            Err(p) => p.into_inner().presets.clone(),
        }
    }

    pub fn save_preset(
        &self,
        raw_name: &str,
        raw_pins: Vec<String>,
        raw_map_label: &str,
    ) -> Result<BuildPreset, PresetError> {
        let name = sanitize_label(raw_name, 48).ok_or(PresetError::InvalidInput("Preset name required"))?;
        let pins = sanitize_pins(raw_pins);
        if pins.is_empty() {
            return Err(PresetError::InvalidInput("At least one valid unit ID required"));
        }
        let map_label = sanitize_label(raw_map_label, 64).unwrap_or_default();
        let now = now_unix_secs();

        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.corrupt_unbacked {
            return Err(PresetError::StorageCorrupt);
        }

        // Copy-on-write: build candidate list and only commit to memory after atomic disk write succeeds.
        let mut candidate = guard.presets.clone();
        let saved = if let Some(idx) = candidate.iter().position(|p| p.name == name) {
            let mut item = candidate.remove(idx);
            item.pins = pins;
            item.map_label = map_label;
            item.created_at = now;
            candidate.insert(0, item.clone());
            item
        } else {
            if candidate.len() >= MAX_PRESETS {
                return Err(PresetError::LimitReached);
            }
            let id = make_preset_id(&candidate, now);
            let item = BuildPreset {
                id,
                name,
                pins,
                map_label,
                created_at: now,
            };
            candidate.insert(0, item.clone());
            item
        };

        write_presets_atomic(&self.path, &candidate).map_err(|_| PresetError::IoFailed)?;
        guard.presets = candidate;
        Ok(saved)
    }

    pub fn delete_preset(&self, raw_id: &str) -> Result<bool, PresetError> {
        let id = raw_id.trim();
        if !is_safe_preset_id(id) {
            return Err(PresetError::InvalidInput("Invalid preset ID"));
        }
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.corrupt_unbacked {
            return Err(PresetError::StorageCorrupt);
        }
        let mut candidate = guard.presets.clone();
        let before = candidate.len();
        candidate.retain(|p| p.id != id);
        let removed = candidate.len() != before;
        if removed {
            write_presets_atomic(&self.path, &candidate).map_err(|_| PresetError::IoFailed)?;
            guard.presets = candidate;
        }
        Ok(removed)
    }
}

pub fn is_safe_preset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sanitize_label(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .filter(|&c| (c as u32) >= 0x20 && c != '\x7f')
        .take(max_chars)
        .collect();
    let final_s = clean.trim().to_string();
    if final_s.is_empty() {
        None
    } else {
        Some(final_s)
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn make_preset_id(existing: &[BuildPreset], now: u64) -> String {
    let mut seq = 0u32;
    loop {
        let cand = format!("p_{}_{}", now, seq);
        if !existing.iter().any(|p| p.id == cand) {
            return cand;
        }
        seq = seq.saturating_add(1);
    }
}

enum LoadResult {
    Loaded(Vec<BuildPreset>),
    NotFound,
    Corrupt,
}

fn load_presets_file(path: &Path) -> LoadResult {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LoadResult::NotFound,
        Err(_) => return LoadResult::Corrupt,
    };
    let Some(val) = parse_json(&text) else {
        return LoadResult::Corrupt;
    };
    let arr = match val {
        JsonVal::Obj(map) => match map.get("presets") {
            Some(JsonVal::Arr(items)) => items.clone(),
            _ => return LoadResult::Corrupt,
        },
        JsonVal::Arr(items) => items,
        _ => return LoadResult::Corrupt,
    };
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for item in arr {
        let JsonVal::Obj(map) = item else { continue };
        let id = match map.get("id") {
            Some(JsonVal::Str(s)) if is_safe_preset_id(s) => s.clone(),
            _ => continue,
        };
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let Some(name) = (match map.get("name") {
            Some(JsonVal::Str(s)) => sanitize_label(s, 48),
            _ => None,
        }) else {
            continue;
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
        let pins = sanitize_pins(raw_pins);
        if pins.is_empty() {
            continue;
        }
        let map_label = match map.get("mapLabel") {
            Some(JsonVal::Str(s)) => sanitize_label(s, 64).unwrap_or_default(),
            _ => String::new(),
        };
        let created_at = match map.get("createdAt") {
            Some(JsonVal::Num(n)) if *n >= 0 => *n as u64,
            _ => 0,
        };
        out.push(BuildPreset {
            id,
            name,
            pins,
            map_label,
            created_at,
        });
        if out.len() >= MAX_PRESETS {
            break;
        }
    }
    LoadResult::Loaded(out)
}

fn backup_corrupt_file(path: &Path) -> bool {
    let bak = path.with_file_name(format!("presets.json.bak.{}", now_unix_secs()));
    fs::rename(path, &bak).is_ok()
}

fn write_presets_atomic(path: &Path, presets: &[BuildPreset]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("presets dir failed: {}", e))?;
    }
    let mut json = String::with_capacity(256);
    json.push_str(r#"{"presets":["#);
    for (idx, p) in presets.iter().enumerate() {
        if idx > 0 {
            json.push(',');
        }
        push_preset_json(&mut json, p);
    }
    json.push_str("]}\n");

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("presets.json");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = path.with_file_name(format!(
        ".{}.tmp.{}.{}.{}",
        file_name,
        std::process::id(),
        nanos,
        seq
    ));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("write tmp failed: {}", e));
    }
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("rename failed: {}", e)
    })
}

pub fn push_preset_json(out: &mut String, p: &BuildPreset) {
    out.push_str(r#"{"id":""#);
    out.push_str(&escape_json(&p.id));
    out.push_str(r#"","name":""#);
    out.push_str(&escape_json(&p.name));
    out.push_str(r#"","pins":["#);
    for (i, pin) in p.pins.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escape_json(pin));
        out.push('"');
    }
    out.push_str(r#"],"mapLabel":""#);
    out.push_str(&escape_json(&p.map_label));
    out.push_str(r#"","createdAt":"#);
    out.push_str(&p.created_at.to_string());
    out.push('}');
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    mtime_nanos: u128,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(FileStamp {
        len: meta.len(),
        mtime_nanos,
    })
}

/// Mtime-cached reader for clear history insights so repeated `GET /api/presets` calls avoid
/// re-reading and re-parsing `clears.json` / `clears_archive.json` when unchanged.
pub struct ClearInsightsCache {
    clears_path: PathBuf,
    inner: Mutex<(Option<FileStamp>, Option<FileStamp>, ClearInsights)>,
}

impl ClearInsightsCache {
    pub fn new(clears_path: PathBuf) -> Self {
        Self {
            clears_path,
            inner: Mutex::new((None, None, ClearInsights::default())),
        }
    }

    pub fn get(&self) -> ClearInsights {
        let archive_path = archive_path_for(&self.clears_path);
        let s1 = file_stamp(&self.clears_path);
        let s2 = file_stamp(&archive_path);
        let mut guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if guard.0 == s1 && guard.1 == s2 && (s1.is_some() || s2.is_some()) {
            return guard.2.clone();
        }
        let fresh = read_clear_insights(&self.clears_path);
        *guard = (s1, s2, fresh.clone());
        fresh
    }
}

/// Reads active and archived clear records (read-only) to power 1-click clear build restore
/// and live pace comparison against previous verified successful runs.
pub fn read_clear_insights(clears_path: &Path) -> ClearInsights {
    let mut all: Vec<ClearRecord> = Vec::new();
    let archive_path = archive_path_for(clears_path);
    if let Ok(text) = fs::read_to_string(&archive_path) {
        if let Some(recs) = parse_records(&text) {
            all.extend(recs);
        }
    }
    if let Ok(text) = fs::read_to_string(clears_path) {
        if let Some(recs) = parse_records(&text) {
            all.extend(recs);
        }
    }
    if all.is_empty() {
        return ClearInsights::default();
    }

    let mut fastest = u64::MAX;
    let mut dur_sum: u64 = 0;
    let mut dur_cnt: u64 = 0;
    for r in &all {
        // Exclude partial runs, zero-duration runs, and manual saves from fastest/average timing stats.
        if !r.duration_partial && r.duration_sec > 0 && r.trigger != "manual" {
            if r.duration_sec < fastest {
                fastest = r.duration_sec;
            }
            dur_sum = dur_sum.saturating_add(r.duration_sec);
            dur_cnt += 1;
        }
    }
    let fastest_sec = if fastest == u64::MAX { 0 } else { fastest };
    let avg_sec = if dur_cnt > 0 { dur_sum / dur_cnt } else { 0 };

    let mut recent_builds = Vec::new();
    for r in all.iter().rev() {
        let mem_units: Vec<String> = r
            .units
            .iter()
            .filter(|(_, &cnt)| cnt > 0)
            .map(|(code, _)| code.clone())
            .collect();
        if mem_units.is_empty() {
            continue;
        }
        recent_builds.push(ClearBuildSummary {
            cleared_at_iso: r.cleared_at_iso.clone(),
            duration_sec: r.duration_sec,
            duration_partial: r.duration_partial,
            map_label: r.map_label.clone().unwrap_or_default(),
            mem_units,
            milestones: r.milestones.clone(),
        });
        if recent_builds.len() >= 8 {
            break;
        }
    }

    ClearInsights {
        total_clears: all.len(),
        fastest_sec,
        avg_sec,
        recent_builds,
    }
}

pub fn format_presets_response(presets: &[BuildPreset], insights: &ClearInsights) -> String {
    let mut out = String::with_capacity(512);
    out.push_str(r#"{"apiVersion":1,"presets":["#);
    for (i, p) in presets.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_preset_json(&mut out, p);
    }
    out.push_str(r#"],"clearInsights":{"totalClears":"#);
    out.push_str(&insights.total_clears.to_string());
    out.push_str(r#","fastestSec":"#);
    out.push_str(&insights.fastest_sec.to_string());
    out.push_str(r#","avgSec":"#);
    out.push_str(&insights.avg_sec.to_string());
    out.push_str(r#","recentBuilds":["#);
    for (i, b) in insights.recent_builds.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(r#"{"clearedAt":""#);
        out.push_str(&escape_json(&b.cleared_at_iso));
        out.push_str(r#"","durationSec":"#);
        out.push_str(&b.duration_sec.to_string());
        out.push_str(r#","durationPartial":"#);
        out.push_str(if b.duration_partial { "true" } else { "false" });
        out.push_str(r#","mapLabel":""#);
        out.push_str(&escape_json(&b.map_label));
        out.push_str(r#"","memUnits":["#);
        for (j, code) in b.mem_units.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(code));
            out.push('"');
        }
        out.push_str(r#"],"milestones":["#);
        for (j, (code, sec)) in b.milestones.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str(r#"["#);
            out.push('"');
            out.push_str(&escape_json(code));
            out.push_str(r#"","#);
            out.push_str(&sec.to_string());
            out.push(']');
        }
        out.push_str("]}");
    }
    out.push_str("]}}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clears::serialize_records;
    use std::collections::BTreeMap;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("ordr_presets_test_{}_{}_{}", label, std::process::id(), nanos))
    }

    #[test]
    fn preset_store_crud_limit_rollback_and_corrupt_backup() {
        let dir = temp_dir("crud");
        let path = dir.join("presets.json");

        let store = PresetStore::new(path.clone());
        assert!(store.list().is_empty());

        // Reject invalid inputs
        assert!(matches!(
            store.save_preset("", vec!["H099".into()], "2.334"),
            Err(PresetError::InvalidInput(_))
        ));
        assert!(matches!(
            store.save_preset("Bad", vec!["bad!".into()], "2.334"),
            Err(PresetError::InvalidInput(_))
        ));

        // Save valid preset & update moves it to front
        let p1 = store
            .save_preset("물리 초월 조합", vec!["H099".into(), "H092".into(), "H099".into()], "ORDR_S2_2.334")
            .expect("save p1");
        let p2 = store
            .save_preset("마딜 조합", vec!["H08V".into()], "ORDR_S2_2.334")
            .expect("save p2");
        assert_eq!(store.list()[0].id, p2.id);

        let p1_upd = store
            .save_preset("물리 초월 조합", vec!["H099".into(), "H091".into()], "ORDR_S2_2.335")
            .expect("update p1");
        assert_eq!(p1_upd.id, p1.id);
        assert_eq!(store.list()[0].id, p1.id); // updated item promoted to front!

        // Fill up to MAX_PRESETS (30) and verify 31st is rejected cleanly instead of silently dropping #30
        for i in 2..MAX_PRESETS {
            store
                .save_preset(&format!("프리셋 {}", i), vec!["H099".into()], "2.334")
                .expect("save within limit");
        }
        assert_eq!(store.list().len(), MAX_PRESETS);
        assert_eq!(
            store.save_preset("초과 프리셋", vec!["H099".into()], "2.334"),
            Err(PresetError::LimitReached)
        );
        assert_eq!(store.list().len(), MAX_PRESETS);

        // Delete
        assert!(matches!(
            store.delete_preset("bad/id"),
            Err(PresetError::InvalidInput(_))
        ));
        assert_eq!(store.delete_preset(&p1.id).unwrap(), true);
        assert_eq!(store.list().len(), MAX_PRESETS - 1);

        // Corrupt presets.json is backed up to .bak rather than silently overwritten
        fs::write(&path, b"{corrupt json!").unwrap();
        let recovered = PresetStore::new(path.clone());
        assert!(recovered.list().is_empty());
        let has_bak = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("presets.json.bak."));
        assert!(has_bak, "Corrupt presets.json must be backed up");

        // Save IO failure rolls back in-memory state (make path a directory so rename fails)
        let bad_dir = temp_dir("iofail");
        let bad_path = bad_dir.join("presets.json");
        let store_bad = PresetStore::new(bad_path.clone());
        fs::create_dir_all(&bad_path).unwrap(); // directory at target path forces rename error
        assert_eq!(
            store_bad.save_preset("실패 테스트", vec!["H099".into()], "2.334"),
            Err(PresetError::IoFailed)
        );
        assert!(store_bad.list().is_empty(), "Failed write must not mutate memory");

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&bad_dir);
    }

    #[test]
    fn clear_insights_excludes_manual_and_partial_from_pace() {
        let dir = temp_dir("insights");
        fs::create_dir_all(&dir).unwrap();
        let clears_path = dir.join("clears.json");

        let mut u1 = BTreeMap::new();
        u1.insert("990H".to_string(), 1);
        u1.insert("290H".to_string(), 1);
        let recs = vec![
            ClearRecord {
                session_id: "s1".into(),
                cleared_at_unix: 1000,
                cleared_at_iso: "2026-12-22T01:00:00Z".into(),
                trigger: "memory_victory".into(),
                player_id: 1,
                duration_sec: 2400,
                duration_partial: false,
                owned_unit_total: 12,
                units: u1.clone(),
                record_items: vec![],
                gorosei: vec![],
                abilities: vec![],
                evolution_code: None,
                banned: vec![],
                save_file: None,
                save_snippet: None,
                map_label: Some("ORDR_S2_2.334[R]".into()),
                milestones: vec![("990H".into(), 1120)],
            },
            // Manual 5-minute save must NOT skew fastest/avg clear pace!
            ClearRecord {
                session_id: "s2".into(),
                cleared_at_unix: 1500,
                cleared_at_iso: "2026-12-22T01:30:00Z".into(),
                trigger: "manual".into(),
                player_id: 1,
                duration_sec: 300,
                duration_partial: false,
                owned_unit_total: 10,
                units: u1.clone(),
                record_items: vec![],
                gorosei: vec![],
                abilities: vec![],
                evolution_code: None,
                banned: vec![],
                save_file: None,
                save_snippet: None,
                map_label: Some("ORDR_S2_2.334[R]".into()),
                milestones: vec![],
            },
            // Partial run must NOT skew fastest/avg clear pace!
            ClearRecord {
                session_id: "s3".into(),
                cleared_at_unix: 2000,
                cleared_at_iso: "2026-12-22T02:00:00Z".into(),
                trigger: "memory_victory".into(),
                player_id: 1,
                duration_sec: 900,
                duration_partial: true,
                owned_unit_total: 14,
                units: u1,
                record_items: vec![],
                gorosei: vec![],
                abilities: vec![],
                evolution_code: None,
                banned: vec![],
                save_file: None,
                save_snippet: None,
                map_label: Some("ORDR_S2_2.334[R]".into()),
                milestones: vec![],
            },
        ];
        fs::write(&clears_path, serialize_records(&recs)).unwrap();

        let cache = ClearInsightsCache::new(clears_path.clone());
        let insights = cache.get();
        assert_eq!(insights.total_clears, 3);
        assert_eq!(insights.fastest_sec, 2400);
        assert_eq!(insights.avg_sec, 2400);
        assert_eq!(insights.recent_builds.len(), 3);
        assert!(insights.recent_builds[0].duration_partial);
        assert_eq!(insights.recent_builds[2].milestones, vec![("990H".to_string(), 1120)]);

        let _ = fs::remove_dir_all(&dir);
    }
}
