use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::json::{escape_json as esc, parse_json, JsonVal};
use crate::reader::Snapshot;

/// Warcraft III `playergameresult` constants from `common.j`.
pub const PLAYER_GAME_RESULT_VICTORY: i32 = 0;
pub const PLAYER_GAME_RESULT_NEUTRAL: i32 = 3;

/// A save written this long (or less) before the victory transition is treated as the clear save.
const PRE_VICTORY_SAVE_WINDOW: Duration = Duration::from_secs(60);
/// After a match ends, keep watching `CustomMapData` this long for a late save flush.
const POST_GAME_WINDOW: Duration = Duration::from_secs(15);
/// Minimum interval between `CustomMapData` directory scans.
const FS_SCAN_INTERVAL: Duration = Duration::from_millis(1200);
/// When `clears.json` holds more than this many records, the oldest are moved to the archive.
const DEFAULT_MAX_ACTIVE_RECORDS: usize = 500;
/// Number of records kept in `clears.json` after archiving.
const DEFAULT_KEEP_ACTIVE_RECORDS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearRecord {
    pub session_id: String,
    pub cleared_at_unix: u64,
    pub cleared_at_iso: String,
    pub trigger: String,
    pub player_id: i32,
    pub duration_sec: u64,
    /// `true` if the app attached mid-match, so `duration_sec` only covers part of the game.
    pub duration_partial: bool,
    pub owned_unit_total: u32,
    pub units: BTreeMap<String, u32>,
    pub record_items: Vec<String>,
    pub gorosei: Vec<String>,
    pub abilities: Vec<String>,
    pub evolution_code: Option<String>,
    pub banned: Vec<String>,
    pub save_file: Option<String>,
    pub save_snippet: Option<String>,
    pub map_label: Option<String>,
    pub milestones: Vec<(String, u64)>,
}

#[derive(Debug, Clone)]
pub struct ClearEvent {
    pub total_count: usize,
    pub summary_line: String,
}

/// A `CustomMapData` file change seen during the match but before any victory was detected.
/// It is NOT a clear by itself (e.g. the player typed `-save` mid-game); it is only attached to
/// the record if a victory follows shortly after.
#[derive(Debug, Clone)]
struct PendingSave {
    rel_path: String,
    snippet: Option<String>,
    seen_at: Instant,
}

struct ChangedSave {
    rel_path: String,
    snippet: Option<String>,
    mtime_nanos: u128,
}

pub struct ClearTracker {
    clears_path: PathBuf,
    archive_path: PathBuf,
    custom_map_data_dir: PathBuf,
    records: Vec<ClearRecord>,
    archived_count: usize,
    storage_warning: Option<&'static str>,
    archive_unavailable: bool,
    max_active_records: usize,
    keep_active_records: usize,

    active_session: String,
    match_started_at: Option<Instant>,
    session_from_start: bool,
    session_is_ordr: bool,
    prev_game_result: i32,
    recorded_victory: bool,
    recorded_custom_data: bool,
    pending_save: Option<PendingSave>,
    last_in_game_snap: Option<Snapshot>,
    rich_in_game_snap: Option<Snapshot>,
    post_game_deadline: Option<Instant>,
    /// Wall-clock time (ns) of the last in-game snapshot: the match ended after this instant.
    last_in_game_nanos: u128,
    baseline_files: HashMap<PathBuf, (u64, u128)>,
    last_fs_scan: Option<Instant>,
    current_map_label: Option<String>,
    session_map_label: Option<String>,
    seen_unit_first_sec: HashMap<String, u64>,
    match_milestones: Vec<(String, u64)>,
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
        let records = read_records(&clears_path);
        let archive_path = archive_path_for(&clears_path);
        let archive = read_records(&archive_path);
        let storage_warning = records.is_err().then_some("clears.json 읽기 실패 · 원본 보호 중");
        let baseline_files = snapshot_dir_files(&custom_map_data_dir, 3);
        Self {
            clears_path,
            archive_path,
            custom_map_data_dir,
            records: records.unwrap_or_default(),
            archive_unavailable: archive.is_err(),
            archived_count: archive.unwrap_or_default().len(),
            storage_warning,
            max_active_records: DEFAULT_MAX_ACTIVE_RECORDS,
            keep_active_records: DEFAULT_KEEP_ACTIVE_RECORDS,
            active_session: String::new(),
            match_started_at: None,
            session_from_start: false,
            session_is_ordr: false,
            prev_game_result: -1,
            recorded_victory: false,
            recorded_custom_data: false,
            pending_save: None,
            last_in_game_snap: None,
            rich_in_game_snap: None,
            post_game_deadline: None,
            last_in_game_nanos: 0,
            baseline_files,
            last_fs_scan: None,
            current_map_label: None,
            session_map_label: None,
            seen_unit_first_sec: HashMap::new(),
            match_milestones: Vec::new(),
        }
    }

    pub fn clears_path(&self) -> &Path {
        &self.clears_path
    }

    pub fn set_current_map_label(&mut self, label: &str) {
        let trimmed = label.trim();
        self.current_map_label = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    /// `(elapsed_sec, is_partial)` for the active in-game match (`(0, false)` when not in a match).
    pub fn current_elapsed_info(&self) -> (u64, bool) {
        if self.active_session.is_empty() || self.post_game_deadline.is_some() {
            return (0, false);
        }
        let sec = self
            .match_started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        (sec, !self.session_from_start)
    }

    pub fn current_milestones(&self) -> Vec<(String, u64)> {
        if self.active_session.is_empty() || self.post_game_deadline.is_some() {
            return Vec::new();
        }
        self.match_milestones.clone()
    }

    /// Accepts the current `CustomMapData` contents as already seen. Called after a save restore,
    /// which must not look like the game writing a save.
    pub fn refresh_baseline(&mut self) {
        self.baseline_files = snapshot_dir_files(&self.custom_map_data_dir, 3);
        self.pending_save = None;
    }

    /// Total clears, including records moved to the archive file.
    pub fn total_count(&self) -> usize {
        self.records.len() + self.archived_count
    }

    pub fn latest_summary(&self) -> String {
        if let Some(warning) = self.storage_warning {
            return format!("클리어 기록: {warning}");
        }
        if self.archive_unavailable {
            return "클리어 기록: 보관 파일 오류 · 새 기록은 clears.json에 유지".into();
        }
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
                self.total_count(),
                short_ts,
                src,
                last.owned_unit_total
            )
        } else if self.archived_count > 0 {
            format!("클리어 기록: 총 {}회", self.archived_count)
        } else {
            "클리어 기록: 0회 (승리·세이브 자동 저장)".into()
        }
    }

    /// Observe each 350ms WC3 snapshot and record a clear automatically when:
    /// 1) the local player's game result goes NEUTRAL (3) -> VICTORY (0). A save written in the
    ///    minute before (or any time after) the victory is attached to that record;
    /// 2) without a detected victory, an ORDR match ends and the map writes a save file to
    ///    `CustomMapData` *after* the match ended (end-of-game save flush).
    ///
    /// Saves written mid-match without a victory (e.g. `-save`) are never recorded as clears.
    pub fn observe(&mut self, snap: &Snapshot) -> Option<ClearEvent> {
        self.observe_at(snap, Instant::now())
    }

    fn observe_at(&mut self, snap: &Snapshot, now: Instant) -> Option<ClearEvent> {
        let mut event = None;

        if snap.in_game {
            if self.active_session != snap.overlay_session {
                self.active_session = snap.overlay_session.clone();
                self.match_started_at = Some(now);
                self.session_from_start = false;
                self.session_is_ordr = false;
                self.prev_game_result = -1;
                self.recorded_victory = false;
                self.recorded_custom_data = false;
                self.pending_save = None;
                self.last_in_game_snap = None;
                self.rich_in_game_snap = None;
                self.post_game_deadline = None;
                self.last_in_game_nanos = 0;
                self.baseline_files = snapshot_dir_files(&self.custom_map_data_dir, 3);
                self.last_fs_scan = Some(now);
                self.session_map_label = self.current_map_label.clone();
                self.seen_unit_first_sec.clear();
                self.match_milestones.clear();
            }
            if self.session_map_label.is_none() && self.current_map_label.is_some() {
                self.session_map_label = self.current_map_label.clone();
            }
            self.session_from_start |= snap.session_from_start;
            self.last_in_game_nanos = system_now_nanos();
            self.session_is_ordr |= !snap.record_items.is_empty();

            // Record first-seen match elapsed timestamps for real unit codes (skip AI.. record items)
            let elapsed_now = self
                .match_started_at
                .map(|t| now.saturating_duration_since(t).as_secs())
                .unwrap_or(0);
            for (code, &cnt) in &snap.units {
                if cnt > 0 && !code.starts_with("AI") && !self.seen_unit_first_sec.contains_key(code) {
                    self.seen_unit_first_sec.insert(code.clone(), elapsed_now);
                    if self.match_milestones.len() < 128 {
                        self.match_milestones.push((code.clone(), elapsed_now));
                    }
                }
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
                // Pick up a save written right before the victory (maps often save, then end).
                self.poll_fs_now(now, snap);
                let best = self.rich_in_game_snap.as_ref().unwrap_or(snap).clone();
                self.recorded_victory = true;
                let recent_save = self
                    .pending_save
                    .take()
                    .filter(|p| now.saturating_duration_since(p.seen_at) <= PRE_VICTORY_SAVE_WINDOW);
                event = match recent_save {
                    Some(p) => {
                        self.recorded_custom_data = true;
                        self.upsert_record(
                            &best,
                            "memory_victory+custom_map_data",
                            Some(p.rel_path),
                            p.snippet,
                            now,
                        )
                    }
                    None => self.upsert_record(&best, "memory_victory", None, None, now),
                };
            }
            if snap.local_player_game_result >= 0 {
                self.prev_game_result = snap.local_player_game_result;
            }
        } else if !self.active_session.is_empty() && self.post_game_deadline.is_none() {
            // Match just ended: keep watching CustomMapData for a late save flush
            self.post_game_deadline = Some(now + POST_GAME_WINDOW);
        }

        // Detector 2: CustomMapData watcher (while in-game or within the post-game grace window)
        let in_post_game = !snap.in_game
            && self.post_game_deadline.map(|dl| now <= dl).unwrap_or(false);
        if (snap.in_game || in_post_game) && !self.active_session.is_empty() && self.fs_scan_due(now) {
            self.last_fs_scan = Some(now);
            if let Some(change) = self.poll_custom_map_data_change() {
                if let Some(ev) = self.handle_save_change(change, snap, in_post_game, now) {
                    event = Some(ev);
                }
            }
        }

        event
    }

    fn fs_scan_due(&self, now: Instant) -> bool {
        self.last_fs_scan
            .map(|t| now.saturating_duration_since(t) >= FS_SCAN_INTERVAL)
            .unwrap_or(true)
    }

    /// Immediate scan used right at the victory transition (ignores the scan interval).
    fn poll_fs_now(&mut self, now: Instant, snap: &Snapshot) {
        self.last_fs_scan = Some(now);
        if let Some(change) = self.poll_custom_map_data_change() {
            let _ = self.handle_save_change(change, snap, false, now);
        }
    }

    fn handle_save_change(
        &mut self,
        change: ChangedSave,
        snap: &Snapshot,
        in_post_game: bool,
        now: Instant,
    ) -> Option<ClearEvent> {
        if self.recorded_custom_data {
            return None;
        }
        if self.recorded_victory {
            // Save written after the detected victory: merge it into the victory record.
            self.recorded_custom_data = true;
            let best = self.best_snapshot(snap);
            return self.upsert_record(
                &best,
                "memory_victory+custom_map_data",
                Some(change.rel_path),
                change.snippet,
                now,
            );
        }
        if in_post_game {
            // No victory detected. Only a save flushed after the match ended counts, and only
            // for ORDR matches; a `-save` typed right before leaving has an older mtime.
            if self.session_is_ordr && change.mtime_nanos > self.last_in_game_nanos {
                self.recorded_custom_data = true;
                let best = self.best_snapshot(snap);
                return self.upsert_record(
                    &best,
                    "custom_map_data",
                    Some(change.rel_path),
                    change.snippet,
                    now,
                );
            }
            return None;
        }
        // Mid-match save without victory (e.g. `-save`): remember it, but don't record a clear.
        self.pending_save = Some(PendingSave {
            rel_path: change.rel_path,
            snippet: change.snippet,
            seen_at: now,
        });
        None
    }

    fn best_snapshot(&self, fallback: &Snapshot) -> Snapshot {
        self.rich_in_game_snap
            .as_ref()
            .or(self.last_in_game_snap.as_ref())
            .unwrap_or(fallback)
            .clone()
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

        self.upsert_record(&candidate, "manual", None, None, Instant::now())
            .ok_or_else(|| self.storage_warning.unwrap_or("클리어 기록 파일 저장에 실패했습니다.").into())
    }

    fn poll_custom_map_data_change(&mut self) -> Option<ChangedSave> {
        let current = snapshot_dir_files(&self.custom_map_data_dir, 3);
        let mut changed: Option<(PathBuf, u128)> = None;
        for (path, &(len, mtime)) in &current {
            if len == 0 || len > 256 * 1024 {
                continue;
            }
            let prev = self.baseline_files.get(path);
            if prev.map(|p| *p != (len, mtime)).unwrap_or(true)
                && changed.as_ref().map(|c| mtime >= c.1).unwrap_or(true)
            {
                changed = Some((path.clone(), mtime));
            }
        }
        self.baseline_files = current;
        let (path, mtime_nanos) = changed?;
        let rel_path = path
            .strip_prefix(&self.custom_map_data_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let snippet = extract_save_snippet(&path);
        Some(ChangedSave {
            rel_path,
            snippet,
            mtime_nanos,
        })
    }

    fn upsert_record(
        &mut self,
        snap: &Snapshot,
        trigger: &str,
        save_file: Option<String>,
        save_snippet: Option<String>,
        now: Instant,
    ) -> Option<ClearEvent> {
        // Re-read before changing a file. An invalid or unreadable history is not an
        // empty one, and a user may have restored it while the helper was running.
        let Ok(records) = read_records(&self.clears_path) else {
            self.storage_warning = Some("clears.json 읽기 실패 · 원본 보호 중");
            return None;
        };
        self.records = records;
        self.storage_warning = None;
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let duration_sec = self
            .match_started_at
            .map(|t| now.saturating_duration_since(t).as_secs())
            .unwrap_or(0);
        let duration_partial = !self.session_from_start;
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
                existing.duration_partial = duration_partial;
            }
            let pinned_map = self.session_map_label.clone().or_else(|| self.current_map_label.clone());
            if existing.map_label.is_none() && pinned_map.is_some() {
                existing.map_label = pinned_map;
            }
            if self.match_milestones.len() > existing.milestones.len() {
                existing.milestones = self.match_milestones.clone();
            }
        } else {
            let pinned_map = self.session_map_label.clone().or_else(|| self.current_map_label.clone());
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
                duration_partial,
                owned_unit_total: snap.owned_unit_total,
                units: snap.units.clone(),
                record_items: snap.record_items.clone(),
                gorosei: snap.gorosei.clone(),
                abilities: snap.abilities.clone(),
                evolution_code: snap.evolution_code.clone(),
                banned: snap.banned.clone(),
                save_file,
                save_snippet,
                map_label: pinned_map,
                milestones: self.match_milestones.clone(),
            });
        }

        self.archive_overflow();
        if save_records_atomic(&self.clears_path, &self.records).is_err() {
            self.storage_warning = Some("clears.json 저장 실패");
            return None;
        }
        Some(ClearEvent {
            total_count: self.total_count(),
            summary_line: self.latest_summary(),
        })
    }

    /// Keeps `clears.json` (rewritten on every clear) small by moving the oldest records into
    /// `clears_archive.json`. Nothing is deleted; the stats window reads both files.
    fn archive_overflow(&mut self) {
        if self.records.len() <= self.max_active_records && !self.archive_unavailable {
            return;
        }
        let Ok(mut archive) = read_records(&self.archive_path) else {
            self.archive_unavailable = true;
            return;
        };
        self.archive_unavailable = false;
        self.archived_count = archive.len();
        if self.records.len() <= self.max_active_records {
            return;
        }
        let move_count = self.records.len() - self.keep_active_records.min(self.records.len());
        // A previous write may have committed the archive just before a crash.
        if !archive.ends_with(&self.records[..move_count]) {
            archive.extend_from_slice(&self.records[..move_count]);
        }
        if save_records_atomic(&self.archive_path, &archive).is_ok() {
            self.records.drain(..move_count);
            self.archived_count = archive.len();
        } else {
            self.archive_unavailable = true;
        }
    }

    #[cfg(test)]
    fn set_archive_limits(&mut self, max_active: usize, keep_active: usize) {
        self.max_active_records = max_active;
        self.keep_active_records = keep_active;
    }
}

fn system_now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn archive_path_for(clears_path: &Path) -> PathBuf {
    clears_path.with_file_name("clears_archive.json")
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
            // Hidden folders are staging areas of a save restore, never game output.
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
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
        out.push_str(&format!("    \"duration_partial\": {},\n", r.duration_partial));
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
        push_opt_str(&mut out, "save_snippet", &r.save_snippet, true);
        push_opt_str(&mut out, "map_label", &r.map_label, true);
        out.push_str("    \"milestones\": [");
        for (i, (code, sec)) in r.milestones.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(&format!("[\"{}\", {}]", esc(code), sec));
        }
        out.push_str("]\n");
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

fn read_records(path: &Path) -> std::io::Result<Vec<ClearRecord>> {
    match fs::read_to_string(path) {
        Ok(text) => parse_records(&text).ok_or_else(|| std::io::ErrorKind::InvalidData.into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

pub fn parse_records(input: &str) -> Option<Vec<ClearRecord>> {
    let JsonVal::Arr(arr) = parse_json(input)? else {
        return None;
    };
    let mut records = Vec::with_capacity(arr.len());
    for item in arr {
        let JsonVal::Obj(map) = item else { return None };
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
            duration_partial: matches!(map.get("duration_partial"), Some(JsonVal::Bool(true))),
            owned_unit_total: get_i64("owned_unit_total").unwrap_or(0).max(0) as u32,
            units,
            record_items: get_str_vec("record_items"),
            gorosei: get_str_vec("gorosei"),
            abilities: get_str_vec("abilities"),
            evolution_code: get_str("evolution_code"),
            banned: get_str_vec("banned"),
            save_file: get_str("save_file"),
            save_snippet: get_str("save_snippet"),
            map_label: get_str("map_label"),
            milestones: match map.get("milestones") {
                Some(JsonVal::Arr(ms)) => ms
                    .iter()
                    .filter_map(|entry| {
                        let JsonVal::Arr(pair) = entry else { return None };
                        if pair.len() != 2 {
                            return None;
                        }
                        let JsonVal::Str(code) = &pair[0] else { return None };
                        let JsonVal::Num(sec) = &pair[1] else { return None };
                        Some((code.clone(), (*sec).max(0) as u64))
                    })
                    .collect(),
                _ => Vec::new(),
            },
        });
    }
    Some(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_records(path: &Path) -> Vec<ClearRecord> {
        read_records(path).unwrap()
    }

    struct Fixture {
        root: PathBuf,
        clears_path: PathBuf,
        cmd_dir: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("ordr_clears_{}_{}", tag, system_now_nanos()));
            let clears_path = root.join("clears.json");
            let cmd_dir = root.join("CustomMapData");
            fs::create_dir_all(cmd_dir.join("ORD")).unwrap();
            fs::write(cmd_dir.join("ORD/old.txt"), "old save data\n").unwrap();
            Self {
                root,
                clears_path,
                cmd_dir,
            }
        }

        fn tracker(&self) -> ClearTracker {
            ClearTracker::new(self.clears_path.clone(), self.cmd_dir.clone())
        }

        fn write_save(&self, name: &str, code: &str) {
            fs::write(
                self.cmd_dir.join("ORD").join(name),
                format!(
                    "function PreloadFiles takes nothing returns nothing\n\tcall Preload( \"{}\" )\nendfunction\n",
                    code
                ),
            )
            .unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn ordr_snap(session: &str) -> Snapshot {
        Snapshot {
            attached: true,
            in_game: true,
            pid: 1234,
            local_player_id: 0,
            local_player_slot_state: 1,
            local_player_game_result: PLAYER_GAME_RESULT_NEUTRAL,
            owned_unit_total: 14,
            units: [("300h".into(), 2), ("AI00".into(), 1)].into_iter().collect(),
            record_items: vec!["AI00".into()],
            gorosei: vec!["새턴".into()],
            abilities: vec!["원피스".into()],
            evolution_code: Some("E001".into()),
            banned: vec!["200h".into()],
            overlay_session: session.into(),
            session_from_start: true,
            ..Snapshot::default()
        }
    }

    const TICK: Duration = Duration::from_millis(1300);

    #[test]
    fn victory_then_save_merges_and_persists() {
        let fx = Fixture::new("victory");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-clear-1");

        assert!(tracker.observe_at(&snap, t0).is_none());
        assert_eq!(tracker.total_count(), 0);

        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        let ev1 = tracker.observe_at(&snap, t0 + TICK).expect("expected memory_victory clear");
        assert_eq!(ev1.total_count, 1);
        assert!(tracker.observe_at(&snap, t0 + TICK * 2).is_none());
        assert_eq!(tracker.total_count(), 1);

        fx.write_save("clear_save.txt", "-load ABCD-1234-CLEAR");
        let ev2 = tracker.observe_at(&snap, t0 + TICK * 3).expect("expected custom_map_data merge");
        assert_eq!(ev2.total_count, 1);

        let reloaded = load_records(&fx.clears_path);
        assert_eq!(reloaded.len(), 1);
        let r = &reloaded[0];
        assert_eq!(r.session_id, "sess-clear-1");
        assert_eq!(r.trigger, "memory_victory+custom_map_data");
        assert_eq!(r.player_id, 1);
        assert_eq!(r.owned_unit_total, 14);
        assert_eq!(r.record_items, vec!["AI00"]);
        assert_eq!(r.gorosei, vec!["새턴"]);
        assert_eq!(r.abilities, vec!["원피스"]);
        assert_eq!(r.evolution_code.as_deref(), Some("E001"));
        assert_eq!(r.banned, vec!["200h"]);
        assert_eq!(r.save_file.as_deref(), Some("ORD/clear_save.txt"));
        assert_eq!(r.save_snippet.as_deref(), Some("-load ABCD-1234-CLEAR"));
        assert!(!r.duration_partial);
        assert!(r.duration_sec >= 2);

        // Manual save from a fresh tracker appends a second record.
        let snap2 = Snapshot {
            in_game: true,
            local_player_id: 2,
            owned_unit_total: 9,
            overlay_session: "sess-manual-2".into(),
            ..Snapshot::default()
        };
        let mut tracker2 = fx.tracker();
        assert_eq!(tracker2.total_count(), 1);
        let ev3 = tracker2.record_manual(&snap2).expect("manual clear save failed");
        assert_eq!(ev3.total_count, 2);
    }

    #[test]
    fn mid_game_save_is_not_a_clear() {
        let fx = Fixture::new("midsave");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let snap = ordr_snap("sess-midsave");

        assert!(tracker.observe_at(&snap, t0).is_none());
        fx.write_save("mid.txt", "-load MID-GAME");
        assert!(tracker.observe_at(&snap, t0 + TICK).is_none());
        assert!(tracker.observe_at(&snap, t0 + TICK * 2).is_none());

        // Player leaves without winning: nothing is recorded, even inside the post-game window.
        let mut out = snap.clone();
        out.in_game = false;
        for i in 3..8 {
            assert!(tracker.observe_at(&out, t0 + TICK * i).is_none());
        }
        assert_eq!(tracker.total_count(), 0);
        assert!(load_records(&fx.clears_path).is_empty());
    }

    #[test]
    fn save_shortly_before_victory_is_attached() {
        let fx = Fixture::new("previctory");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-previctory");

        assert!(tracker.observe_at(&snap, t0).is_none());
        fx.write_save("final.txt", "-load FINAL-CODE");
        assert!(tracker.observe_at(&snap, t0 + TICK).is_none());

        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        let ev = tracker.observe_at(&snap, t0 + TICK * 2).expect("victory clear");
        assert_eq!(ev.total_count, 1);
        let r = &load_records(&fx.clears_path)[0];
        assert_eq!(r.trigger, "memory_victory+custom_map_data");
        assert_eq!(r.save_snippet.as_deref(), Some("-load FINAL-CODE"));
    }

    #[test]
    fn restored_save_is_never_recorded_as_a_clear() {
        let fx = Fixture::new("restore");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-restore");
        assert!(tracker.observe_at(&snap, t0).is_none());

        // Staging folders of a running or interrupted restore are invisible.
        for dir in [".ordr_restore_tmp_0_ORDR2_P#1", ".ordr_old_ORDR2_P#1"] {
            let dir = fx.cmd_dir.join("ORD").join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("0.txt"), "staged").unwrap();
        }
        assert!(tracker.poll_custom_map_data_change().is_none());

        // A restore during the match is not attached to the victory that follows.
        fx.write_save("0.txt", "RESTORED");
        assert!(tracker.observe_at(&snap, t0 + TICK).is_none());
        assert!(tracker.pending_save.is_some());
        tracker.refresh_baseline();
        assert!(tracker.pending_save.is_none());
        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        tracker.observe_at(&snap, t0 + TICK * 2).expect("victory clear");
        let r = &load_records(&fx.clears_path)[0];
        assert_eq!((r.trigger.as_str(), r.save_file.as_deref()), ("memory_victory", None));

        // Nor does a restore right after a match count as its end-of-game save.
        let mut out = ordr_snap("sess-restore-2");
        assert!(tracker.observe_at(&out, t0 + TICK * 3).is_none());
        out.in_game = false;
        std::thread::sleep(Duration::from_millis(20));
        fx.write_save("0.txt", "RESTORED-AGAIN");
        tracker.refresh_baseline();
        assert!(tracker.observe_at(&out, t0 + TICK * 5).is_none());
        assert_eq!(tracker.total_count(), 1);
    }

    #[test]
    fn stale_mid_game_save_is_not_attached_to_victory() {
        let fx = Fixture::new("stalesave");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-stale");

        assert!(tracker.observe_at(&snap, t0).is_none());
        fx.write_save("early.txt", "-load EARLY");
        assert!(tracker.observe_at(&snap, t0 + TICK).is_none());

        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        let later = t0 + TICK + PRE_VICTORY_SAVE_WINDOW + Duration::from_secs(5);
        tracker.observe_at(&snap, later).expect("victory clear");
        let r = &load_records(&fx.clears_path)[0];
        assert_eq!(r.trigger, "memory_victory");
        assert!(r.save_snippet.is_none());
    }

    #[test]
    fn end_of_game_save_without_victory_detection() {
        let fx = Fixture::new("postgame");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let snap = ordr_snap("sess-postgame");
        assert!(tracker.observe_at(&snap, t0).is_none());

        let mut out = snap.clone();
        out.in_game = false;
        assert!(tracker.observe_at(&out, t0 + TICK).is_none());
        std::thread::sleep(Duration::from_millis(20));
        fx.write_save("end.txt", "-load END-FLUSH");
        let ev = tracker.observe_at(&out, t0 + TICK * 2).expect("post-game save clear");
        assert_eq!(ev.total_count, 1);
        let r = &load_records(&fx.clears_path)[0];
        assert_eq!(r.trigger, "custom_map_data");
        assert_eq!(r.save_snippet.as_deref(), Some("-load END-FLUSH"));

        // Past the grace window nothing more is picked up.
        fx.write_save("late.txt", "-load TOO-LATE");
        assert!(tracker
            .observe_at(&out, t0 + TICK * 2 + POST_GAME_WINDOW + Duration::from_secs(1))
            .is_none());
    }

    #[test]
    fn non_ordr_post_game_save_is_ignored() {
        let fx = Fixture::new("nonordr");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-other-map");
        snap.record_items.clear();
        assert!(tracker.observe_at(&snap, t0).is_none());
        let mut out = snap.clone();
        out.in_game = false;
        assert!(tracker.observe_at(&out, t0 + TICK).is_none());
        std::thread::sleep(Duration::from_millis(20));
        fx.write_save("other.txt", "-load OTHER");
        assert!(tracker.observe_at(&out, t0 + TICK * 2).is_none());
        assert_eq!(tracker.total_count(), 0);
    }

    #[test]
    fn attaching_mid_game_marks_duration_partial() {
        let fx = Fixture::new("partial");
        let mut tracker = fx.tracker();
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-partial");
        snap.session_from_start = false;
        assert!(tracker.observe_at(&snap, t0).is_none());
        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        tracker.observe_at(&snap, t0 + TICK).expect("victory clear");
        let r = &load_records(&fx.clears_path)[0];
        assert!(r.duration_partial);
    }

    #[test]
    fn overflow_moves_oldest_records_to_archive() {
        let fx = Fixture::new("archive");
        let mut tracker = fx.tracker();
        tracker.set_archive_limits(5, 3);
        for i in 0..6 {
            let snap = Snapshot {
                in_game: true,
                owned_unit_total: i,
                overlay_session: format!("sess-{}", i),
                ..Snapshot::default()
            };
            tracker.record_manual(&snap).expect("manual save");
        }
        assert_eq!(tracker.total_count(), 6);
        let active = load_records(&fx.clears_path);
        let archive = load_records(&archive_path_for(&fx.clears_path));
        assert_eq!(active.len(), 3);
        assert_eq!(archive.len(), 3);
        assert_eq!(archive[0].session_id, "sess-0");
        assert_eq!(active[2].session_id, "sess-5");

        let reopened = fx.tracker();
        assert_eq!(reopened.total_count(), 6);
        assert!(reopened.latest_summary().contains("총 6회"));
    }

    #[test]
    fn unreadable_history_is_preserved_until_repaired() {
        let fx = Fixture::new("bad-active");
        let mut tracker = fx.tracker();
        let snap = ordr_snap("new");
        for invalid in ["[", "{}", "[null]"] {
            fs::write(&fx.clears_path, invalid).unwrap();
            assert!(tracker.record_manual(&snap).is_err());
            assert!(tracker.latest_summary().contains("원본 보호"));
            assert_eq!(fs::read_to_string(&fx.clears_path).unwrap(), invalid);
        }
        fs::write(&fx.clears_path, r#"[{"session_id":"restored"}]"#).unwrap();
        tracker.record_manual(&snap).unwrap();
        assert_eq!(tracker.total_count(), 2);
        assert_eq!(load_records(&fx.clears_path)[0].session_id, "restored");
    }

    #[test]
    fn malformed_archive_keeps_overflow_in_active_history() {
        let fx = Fixture::new("bad-archive");
        let archive = archive_path_for(&fx.clears_path);
        fs::write(&archive, "[").unwrap();
        let mut tracker = fx.tracker();
        tracker.set_archive_limits(1, 1);
        tracker.record_manual(&ordr_snap("one")).unwrap();
        tracker.record_manual(&ordr_snap("two")).unwrap();
        assert_eq!(fs::read_to_string(&archive).unwrap(), "[");
        assert_eq!(load_records(&fx.clears_path).len(), 2);
        fs::write(&archive, "[]").unwrap();
        tracker.record_manual(&ordr_snap("two")).unwrap();
        assert_eq!(load_records(&archive)[0].session_id, "one");
        assert_eq!(tracker.total_count(), 2);
    }

    #[test]
    fn interrupted_archive_move_is_not_appended_twice() {
        let fx = Fixture::new("archive-retry");
        let mut tracker = fx.tracker();
        tracker.record_manual(&ordr_snap("one")).unwrap();
        let archive = archive_path_for(&fx.clears_path);
        fs::copy(&fx.clears_path, &archive).unwrap();
        tracker.set_archive_limits(1, 1);
        tracker.record_manual(&ordr_snap("two")).unwrap();
        assert_eq!(load_records(&archive).len(), 1);
        assert_eq!(tracker.total_count(), 2);
    }

    #[test]
    fn serialize_parse_roundtrip_and_legacy_records() {
        let fx = Fixture::new("roundtrip");
        let mut tracker = fx.tracker();
        let mut snap = ordr_snap("sess-rt");
        snap.session_from_start = false;
        tracker.record_manual(&snap).unwrap();
        let text = fs::read_to_string(&fx.clears_path).unwrap();
        let parsed = parse_records(&text).unwrap();
        assert_eq!(serialize_records(&parsed), text);

        // v0.3.0 files have no duration_partial key.
        let legacy = parse_records(r#"[{"session_id":"old","duration_sec":120,"trigger":"memory_victory"}]"#).unwrap();
        assert_eq!(legacy.len(), 1);
        assert!(!legacy[0].duration_partial);
        assert_eq!(legacy[0].duration_sec, 120);
    }

    #[test]
    fn session_map_label_and_milestones_exclude_ai_codes_and_roundtrip() {
        let fx = Fixture::new("milestones");
        let mut tracker = fx.tracker();
        tracker.set_current_map_label("ORDR_S2_2.334[R]");
        let t0 = Instant::now();
        let mut snap = ordr_snap("sess-ms");
        assert!(tracker.observe_at(&snap, t0).is_none());

        // Map changes later (e.g., user downloads a newer map before match ends)
        tracker.set_current_map_label("ORDR_S2_2.335[R]");

        // New unit appears 12 seconds later; AI00 must be skipped in milestones
        snap.units.insert("H099".into(), 1);
        assert!(tracker.observe_at(&snap, t0 + Duration::from_secs(12)).is_none());

        let live_ms = tracker.current_milestones();
        assert!(live_ms.iter().any(|(c, s)| c == "300h" && *s == 0));
        assert!(live_ms.iter().any(|(c, s)| c == "H099" && *s == 12));
        assert!(!live_ms.iter().any(|(c, _)| c.starts_with("AI")));

        snap.local_player_game_result = PLAYER_GAME_RESULT_VICTORY;
        tracker.observe_at(&snap, t0 + Duration::from_secs(15)).expect("victory");

        let reloaded = load_records(&fx.clears_path);
        assert_eq!(reloaded.len(), 1);
        // Session map label stayed locked to the map played during the match
        assert_eq!(reloaded[0].map_label.as_deref(), Some("ORDR_S2_2.334[R]"));
        assert!(reloaded[0].milestones.iter().any(|(c, s)| c == "H099" && *s == 12));
        assert!(!reloaded[0].milestones.iter().any(|(c, _)| c.starts_with("AI")));

        // Round-trip serialization must remain byte-identical
        let text = fs::read_to_string(&fx.clears_path).unwrap();
        let reparsed = parse_records(&text).unwrap();
        assert_eq!(serialize_records(&reparsed), text);
    }

    #[test]
    fn iso_formatting() {
        assert_eq!(format_iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso_utc(1_766_275_200), "2025-12-21T00:00:00Z");
    }
}
