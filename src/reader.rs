use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::rules::{AddonRules, RuleLoader};
use crate::scanner::{scan_warcraft_binary, ResolvedOffsets};

extern "C" {
    pub fn wc3_find_process(out_path: *mut c_char, out_path_cap: usize) -> i32;
    pub fn wc3_check_pid(pid: i32, out_path: *mut c_char, out_path_cap: usize) -> i32;
    pub fn wc3_attach(pid: i32, out_task: *mut u32, out_base: *mut u64) -> i32;
    pub fn wc3_detach(task: u32);
    pub fn wc3_read_bytes(task: u32, addr: u64, buf: *mut u8, len: usize) -> i32;
    pub fn wc3_process_memory_mb(pid: i32) -> u32;
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Snapshot {
    pub attached: bool,
    pub in_game: bool,
    pub pid: i32,
    pub base_addr: u64,
    pub local_player_id: i32,
    pub local_player_slot_state: i32,
    pub local_player_game_result: i32,
    /// Local player's live Gold & Lumber (read-only via CPlayerWar3 SyncInt states[1..=2] / 10).
    pub gold: Option<u32>,
    pub lumber: Option<u32>,
    pub units: BTreeMap<String, u32>,
    pub owned_unit_total: u32,
    pub banned: Vec<String>,
    pub record_items: Vec<String>,
    pub gorosei: Vec<String>,
    pub abilities: Vec<String>,
    pub evolution_code: Option<String>,
    pub scanned_units: u32,
    pub latency_ms: u32,
    pub play_count: u64,
    pub overlay_session: String,
    /// `true` when this app observed the current match from its start (it saw WC3 outside a
    /// game first). `false` when the app attached mid-game, so any measured duration is partial.
    pub session_from_start: bool,
    pub status_short: String,
    pub status_detail: String,
    pub offset_summary: String,
    pub wc3_mem_mb: u32,
    pub wc3_hd_warning: bool,
    pub guard_enabled: bool,
    pub guard_active: bool,
    pub ui_lang: String,
    pub match_elapsed_sec: u64,
    pub match_elapsed_partial: bool,
    pub match_milestones: Vec<(String, u64)>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            attached: false,
            in_game: false,
            pid: 0,
            base_addr: 0,
            local_player_id: -1,
            local_player_slot_state: -1,
            local_player_game_result: -1,
            gold: None,
            lumber: None,
            units: BTreeMap::new(),
            owned_unit_total: 0,
            banned: Vec::new(),
            record_items: Vec::new(),
            gorosei: Vec::new(),
            abilities: Vec::new(),
            evolution_code: None,
            scanned_units: 0,
            latency_ms: 0,
            play_count: 0,
            overlay_session: new_session_id(0),
            session_from_start: false,
            status_short: "대기".into(),
            status_detail: "Warcraft III 대기 중 (실행 시 자동 연동)".into(),
            offset_summary: "미스캔 (WC3 실행 시 자동 동적 스캔)".into(),
            wc3_mem_mb: 0,
            wc3_hd_warning: false,
            guard_enabled: true,
            guard_active: false,
            ui_lang: "ko".into(),
            match_elapsed_sec: 0,
            match_elapsed_partial: false,
            match_milestones: Vec::new(),
        }
    }
}

pub fn fourcc_ascii(raw: u32) -> Option<String> {
    let bytes = raw.to_le_bytes();
    if bytes.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        String::from_utf8(bytes.to_vec()).ok()
    } else {
        None
    }
}

fn new_session_id(counter: u64) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("mac-{:x}-{}", nanos, counter)
}

/// Evaluate ORDR record-book items (`AI00`..`AI21` + any custom entries in `addon_rules.json`)
/// from entries observed in `CPlayerTechtree`.
/// - If at least one record item exists in the hash table (ORDR initialized its record book),
///   match `CPlayerTechtree::GetAbilityAvailable` exactly: present -> `flag & 1`, absent -> `true`.
/// - If NO record items exist (non-ORDR map or pre-init), return empty (avoid false positives).
pub fn evaluate_ordr_techtree_items_with_rules(
    table_entries: &HashMap<String, bool>,
    record_items: &BTreeSet<String>,
    out_items: &mut BTreeSet<String>,
) {
    let is_ordr_initialized = record_items.iter().any(|code| table_entries.contains_key(code));
    if !is_ordr_initialized {
        return;
    }
    for code in record_items {
        let available = table_entries.get(code).copied().unwrap_or(true);
        if available {
            out_items.insert(code.clone());
        }
    }
}

#[cfg(test)]
pub fn evaluate_ordr_techtree_items(table_entries: &HashMap<String, bool>, out_items: &mut BTreeSet<String>) {
    let defaults = AddonRules::default();
    evaluate_ordr_techtree_items_with_rules(table_entries, &defaults.record_items, out_items);
}

#[derive(Default)]
struct ObjectTable {
    pos_arr: u64,
    pos_cap: u32,
    neg_arr: u64,
    neg_cap: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncIntRead {
    Value(i32),
    NullRef,
    Unreadable,
}

const MAX_PLAUSIBLE_RESOURCE: u32 = 100_000_000;
const RESOURCE_HOLD_TICKS: u8 = 2;

/// Pure resource normalizer for `CPlayerWar3` SyncInt gold/lumber slots.
/// - Requires `state0_valid` (`local_player_game_result` in `0..=3`) so corrupt player structs never emit fake numbers.
/// - Rejects negative raw values and implausibly huge values.
/// - Interprets canonical empty `NullRef` (`id1 == -1 && id2 == -1`) as `Some(0)` ONLY while the player slot is actively PLAYING (`1`).
fn normalize_player_resource(
    read: SyncIntRead,
    divisor: i32,
    state0_valid: bool,
    slot_playing: bool,
) -> Option<u32> {
    if !state0_valid || divisor <= 0 {
        return None;
    }
    match read {
        SyncIntRead::Value(raw) => {
            if raw < 0 {
                return None;
            }
            let val = (raw / divisor) as u32;
            (val <= MAX_PLAUSIBLE_RESOURCE).then_some(val)
        }
        SyncIntRead::NullRef if slot_playing => Some(0),
        SyncIntRead::NullRef | SyncIntRead::Unreadable => None,
    }
}

/// Applies up to `RESOURCE_HOLD_TICKS` grace hold on transient single-tick read misses
/// so live resource affordability never flickers to unknown (`None`) mid-match.
fn smooth_resource_reading(
    fresh: Option<u32>,
    last: &mut Option<u32>,
    miss_streak: &mut u8,
) -> Option<u32> {
    if let Some(v) = fresh {
        *last = Some(v);
        *miss_streak = 0;
        Some(v)
    } else if *miss_streak < RESOURCE_HOLD_TICKS && last.is_some() {
        *miss_streak += 1;
        *last
    } else {
        *last = None;
        None
    }
}

pub struct WC3Reader {
    task: u32,
    pid: i32,
    base_addr: u64,
    binary_path: String,
    offsets: Option<ResolvedOffsets>,
    fingerprint_ok: bool,
    was_in_game: bool,
    play_count: u64,
    overlay_session: String,
    chunk_buf: Vec<u8>,
    rule_loader: RuleLoader,
    /// PID of the last WC3 process found, checked first so we don't walk every process each tick.
    last_seen_pid: i32,
    /// (len, mtime) of the binary that `offsets` was scanned from; a change triggers a rescan.
    binary_stamp: Option<(u64, u128)>,
    /// Last failed scan (path, binary stamp, error): not retried until the binary changes
    /// or the user asks for a rescan.
    failed_scan: Option<(String, Option<(u64, u128)>, String)>,
    /// Whether WC3 was seen outside a match since attaching (see `Snapshot::session_from_start`).
    saw_pre_game: bool,
    session_from_start: bool,
    mem_poll_ticks: u32,
    cached_wc3_mem_mb: u32,
    cached_hd_warning: bool,
    last_good_gold: Option<u32>,
    gold_miss_streak: u8,
    last_good_lumber: Option<u32>,
    lumber_miss_streak: u8,
}

fn file_stamp(path: &str) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

impl Drop for WC3Reader {
    fn drop(&mut self) {
        self.detach();
    }
}

impl WC3Reader {
    pub fn new() -> Self {
        Self {
            task: 0,
            pid: 0,
            base_addr: 0,
            binary_path: String::new(),
            offsets: None,
            fingerprint_ok: false,
            was_in_game: false,
            play_count: 0,
            overlay_session: new_session_id(0),
            chunk_buf: Vec::new(),
            rule_loader: RuleLoader::new_default(),
            last_seen_pid: 0,
            binary_stamp: None,
            failed_scan: None,
            saw_pre_game: false,
            session_from_start: false,
            mem_poll_ticks: 6,
            cached_wc3_mem_mb: 0,
            cached_hd_warning: false,
            last_good_gold: None,
            gold_miss_streak: 0,
            last_good_lumber: None,
            lumber_miss_streak: 0,
        }
    }

    pub fn force_rescan(&mut self) {
        self.offsets = None;
        self.binary_stamp = None;
        self.failed_scan = None;
        self.fingerprint_ok = false;
        self.rule_loader.reload_now();
        self.detach();
    }

    pub fn reload_rules_now(&mut self) -> bool {
        self.rule_loader.reload_now()
    }

    pub fn rules_summary(&self) -> String {
        let r = self.rule_loader.rules();
        let mut out = if r.loaded_from_file {
            format!(
                "커스텀 규칙(addon_rules.json · 기록지침 {} · 오로성 {} · 어빌 {})",
                r.record_items.len(),
                r.gorosei.len(),
                r.tracked_abilities.len()
            )
        } else {
            format!(
                "기본 규칙(기록지침 {} · 오로성 {} · 어빌 {})",
                r.record_items.len(),
                r.gorosei.len(),
                r.tracked_abilities.len()
            )
        };
        if r.loaded_from_file && r.ignored_entries > 0 {
            out.push_str(&format!(" · 잘못된 항목 {}개 무시", r.ignored_entries));
        }
        out
    }

    /// Human-readable `addon_rules.json` load error, if the latest edit could not be applied.
    pub fn rules_error(&self) -> Option<String> {
        self.rule_loader
            .last_error()
            .map(|e| format!("⚠ addon_rules.json 오류: {} (이전 규칙 유지)", e))
    }

    pub fn detach(&mut self) {
        if self.task != 0 {
            unsafe { wc3_detach(self.task) };
            self.task = 0;
        }
        self.pid = 0;
        self.base_addr = 0;
        self.fingerprint_ok = false;
        self.was_in_game = false;
        self.saw_pre_game = false;
    }

    fn read_exact(&self, addr: u64, buf: &mut [u8]) -> bool {
        if self.task == 0 || addr == 0 || buf.is_empty() {
            return false;
        }
        unsafe { wc3_read_bytes(self.task, addr, buf.as_mut_ptr(), buf.len()) != 0 }
    }

    fn read_u16(&self, addr: u64) -> Option<u16> {
        let mut b = [0u8; 2];
        self.read_exact(addr, &mut b).then(|| u16::from_le_bytes(b))
    }

    fn read_u32(&self, addr: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read_exact(addr, &mut b).then(|| u32::from_le_bytes(b))
    }

    fn read_i32(&self, addr: u64) -> Option<i32> {
        self.read_u32(addr).map(|v| v as i32)
    }

    fn read_u64(&self, addr: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read_exact(addr, &mut b).then(|| u64::from_le_bytes(b))
    }

    fn verify_runtime_fingerprints(&self, off: &ResolvedOffsets) -> bool {
        let mut b1 = [0u8; 13];
        let mut b2 = [0u8; 6];
        self.read_exact(self.base_addr.wrapping_add(off.rva_fp_get_unit_type_id), &mut b1)
            && &b1 == b"GetUnitTypeId"
            && self.read_exact(self.base_addr.wrapping_add(off.rva_fp_cunit_rtti), &mut b2)
            && &b2 == b"5CUnit"
    }

    fn read_object_table(&self, off: &ResolvedOffsets) -> Option<ObjectTable> {
        let ptr = self.read_u64(self.base_addr.wrapping_add(off.rva_object_table_ptr))?;
        if ptr < 0x10000 {
            return None;
        }
        let mut hdr = [0u8; 0x64];
        if !self.read_exact(ptr, &mut hdr) {
            return None;
        }
        Some(ObjectTable {
            pos_arr: le_u64(&hdr, 0x18),
            pos_cap: le_u32(&hdr, 0x2c),
            neg_arr: le_u64(&hdr, 0x48),
            neg_cap: le_u32(&hdr, 0x5c),
        })
    }

    fn resolve_holder(&self, table: &ObjectTable, id1: i32, id2: i32) -> Option<u64> {
        if (id1 & id2) == -1 {
            return None;
        }
        let (idx, arr, cap) = if id1 >= 0 {
            (id1 as u32, table.pos_arr, table.pos_cap)
        } else {
            ((id1 as u32) & 0x7fff_ffff, table.neg_arr, table.neg_cap)
        };
        if arr < 0x10000 || idx >= cap {
            return None;
        }
        let mut entry = [0u8; 16];
        if !self.read_exact(arr.wrapping_add((idx as u64) * 16), &mut entry) {
            return None;
        }
        if le_i32(&entry, 0) != -2 {
            return None;
        }
        let holder = le_u64(&entry, 8);
        if holder < 0x10000 {
            return None;
        }
        if self.read_i32(holder.wrapping_add(0x24))? != id2 {
            return None;
        }
        Some(holder)
    }

    fn read_player_sync_int(
        &self,
        table: &ObjectTable,
        player_ptr: u64,
        ref_offset: u64,
        offsets: &ResolvedOffsets,
    ) -> SyncIntRead {
        let Some(ref_va) = player_ptr
            .checked_add(ref_offset)
            .and_then(|v| v.checked_add(offsets.sync_int_id1_offset))
        else {
            return SyncIntRead::Unreadable;
        };
        let mut ids = [0u8; 8];
        if !self.read_exact(ref_va, &mut ids) {
            return SyncIntRead::Unreadable;
        }
        let id1 = le_i32(&ids, 0);
        let id2 = le_i32(&ids, 4);
        if id1 == -1 && id2 == -1 {
            return SyncIntRead::NullRef;
        }
        let Some(holder) = self.resolve_holder(table, id1, id2) else {
            return SyncIntRead::Unreadable;
        };
        let Some(val_va) = holder.checked_add(offsets.sync_int_value_offset) else {
            return SyncIntRead::Unreadable;
        };
        match self.read_u32(val_va) {
            Some(raw) => SyncIntRead::Value(raw as i32),
            None => SyncIntRead::Unreadable,
        }
    }

    fn resolve_wrapped_agent(&self, table: &ObjectTable, id1: i32, id2: i32) -> Option<u64> {
        let holder = self.resolve_holder(table, id1, id2)?;
        let mut hdr = [0u8; 0x98];
        if !self.read_exact(holder, &mut hdr) {
            return None;
        }
        if le_u64(&hdr, 0x30) != 0 || (hdr[0x83] & 1) != 0 {
            return None;
        }
        let inner = le_u64(&hdr, 0x90);
        (inner >= 0x10000).then_some(inner)
    }

    /// Walks CPlayerWar3 -> CPlayerTechtree ability-availability hash table (matching war3.getPlayerAbilityAvailable)
    /// and inserts all active ORDR record-book items into `out_items`.
    fn scan_player_techtree_items(
        &self,
        player_ptr: u64,
        off: &ResolvedOffsets,
        rules: &AddonRules,
        out_items: &mut BTreeSet<String>,
    ) {
        let Some(techtree_ptr) = self.read_u64(player_ptr.wrapping_add(off.player_techtree_offset)) else {
            return;
        };
        if techtree_ptr < 0x10000 {
            return;
        }
        let Some(buckets_ptr) = self.read_u64(techtree_ptr.wrapping_add(off.techtree_abil_buckets_offset)) else {
            return;
        };
        let Some(bucket_mask) = self.read_u32(techtree_ptr.wrapping_add(off.techtree_abil_mask_offset)) else {
            return;
        };
        if buckets_ptr < 0x10000 || bucket_mask == u32::MAX || bucket_mask > 4095 {
            return;
        }
        let bucket_count = (bucket_mask as usize) + 1;
        let mut buckets = vec![0u8; bucket_count * 24];
        if !self.read_exact(buckets_ptr, &mut buckets) {
            return;
        }

        let node_read_len = (off.techtree_node_key_offset.max(off.techtree_node_flag_offset) + 4).max(0x38);
        let mut node_buf = vec![0u8; node_read_len];
        let mut visited_nodes = HashSet::<u64>::new();
        let mut observed = HashMap::<String, bool>::new();

        for b in 0..bucket_count {
            let link_off = le_i32(&buckets, b * 24) as i64;
            if link_off.abs() > 0x200 {
                continue;
            }
            let mut node = le_u64(&buckets, b * 24 + 0x10);
            let mut steps = 0usize;
            while node >= 0x10000 && (node & 1) == 0 && steps < 128 && visited_nodes.insert(node) {
                steps += 1;
                if !self.read_exact(node, &mut node_buf) {
                    break;
                }
                let next_addr = (node as i64).wrapping_add(link_off).wrapping_add(8) as u64;
                let next_node = self.read_u64(next_addr).unwrap_or(1);

                let raw_key = le_u32(&node_buf, off.techtree_node_key_offset);
                let available = (node_buf[off.techtree_node_flag_offset] & 1) != 0;
                if let Some(rev_code) = fourcc_ascii(raw_key) {
                    let normal_code: String = rev_code.chars().rev().collect();
                    if rules.record_items.contains(&normal_code) {
                        observed.insert(normal_code, available);
                    }
                }
                node = next_node;
            }
        }
        evaluate_ordr_techtree_items_with_rules(&observed, &rules.record_items, out_items);
    }

    pub fn poll(&mut self) -> Snapshot {
        self.rule_loader.poll_hot_reload();
        let t0 = Instant::now();
        let mut path_buf = [0 as c_char; 4096];
        let mut pid = 0;
        if self.last_seen_pid > 0 {
            pid = unsafe { wc3_check_pid(self.last_seen_pid, path_buf.as_mut_ptr(), path_buf.len()) };
        }
        if pid <= 0 {
            pid = unsafe { wc3_find_process(path_buf.as_mut_ptr(), path_buf.len()) };
        }
        self.last_seen_pid = pid.max(0);

        if pid <= 0 {
            if self.pid != 0 {
                self.detach();
            }
            return Snapshot {
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                offset_summary: self
                    .offsets
                    .as_ref()
                    .map(|o| o.summary())
                    .unwrap_or_else(|| "미스캔 (WC3 실행 시 자동 동적 스캔)".into()),
                ..Snapshot::default()
            };
        }

        let exec_path = unsafe { CStr::from_ptr(path_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();

        // A newly started WC3 process may be a patched binary at the same path: rescan if the
        // file on disk changed since the offsets were resolved.
        if self.pid != pid && self.offsets.is_some() && self.binary_path == exec_path {
            if file_stamp(&exec_path) != self.binary_stamp {
                self.offsets = None;
            }
        }

        // Dynamically scan binary on disk once per executable path (or after rescan).
        // A failed scan is remembered and only retried once the binary changes or the user
        // requests a rescan, instead of re-reading the whole binary every poll tick.
        if self.offsets.is_none() || self.binary_path != exec_path {
            let stamp = file_stamp(&exec_path);
            if let Some((failed_path, failed_stamp, err)) = &self.failed_scan {
                if *failed_path == exec_path && *failed_stamp == stamp {
                    return Snapshot {
                        pid,
                        play_count: self.play_count,
                        overlay_session: self.overlay_session.clone(),
                        status_short: "오프셋 오류".into(),
                        status_detail: format!("동적 오프셋 스캔 실패: {} · 메뉴에서 '오프셋 재스캔'", err),
                        offset_summary: err.clone(),
                        ..Snapshot::default()
                    };
                }
            }
            match scan_warcraft_binary(&exec_path) {
                Ok(resolved) => {
                    self.binary_path = exec_path.clone();
                    self.binary_stamp = stamp;
                    self.offsets = Some(resolved);
                    self.failed_scan = None;
                    self.fingerprint_ok = false;
                }
                Err(err) => {
                    self.failed_scan = Some((exec_path.clone(), stamp, err.clone()));
                    return Snapshot {
                        pid,
                        play_count: self.play_count,
                        overlay_session: self.overlay_session.clone(),
                        status_short: "오프셋 오류".into(),
                        status_detail: format!("동적 오프셋 스캔 실패: {}", err),
                        offset_summary: err,
                        ..Snapshot::default()
                    };
                }
            }
        }

        let offsets = self.offsets.clone().unwrap();

        // Attach read-only via Mach VM if needed
        if self.pid != pid || self.task == 0 {
            self.detach();
            let mut task = 0u32;
            let mut base = 0u64;
            let kr = unsafe { wc3_attach(pid, &mut task, &mut base) };
            if kr != 0 {
                return Snapshot {
                    pid,
                    play_count: self.play_count,
                    overlay_session: self.overlay_session.clone(),
                    status_short: "권한 오류".into(),
                    status_detail: format!("task_for_pid 실패 (kr={}) · 일반 권한 WC3인지 확인", kr),
                    offset_summary: offsets.summary(),
                    ..Snapshot::default()
                };
            }
            self.task = task;
            self.pid = pid;
            self.base_addr = base;
            self.fingerprint_ok = self.verify_runtime_fingerprints(&offsets);
            self.mem_poll_ticks = 6;
            self.cached_hd_warning = check_wc3_reforged_hd_mode();
        }

        // Refresh read-only WC3 physical memory footprint every ~2 seconds for anti-fatal warning.
        self.mem_poll_ticks = self.mem_poll_ticks.saturating_add(1);
        if self.mem_poll_ticks >= 6 {
            self.mem_poll_ticks = 0;
            self.cached_wc3_mem_mb = unsafe { wc3_process_memory_mb(self.pid) };
        }

        if !self.fingerprint_ok {
            return Snapshot {
                attached: true,
                pid: self.pid,
                base_addr: self.base_addr,
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                status_short: "검증 실패".into(),
                status_detail: "런타임 핑거프린트 불일치 · 메뉴에서 '오프셋 재스캔' 실행".into(),
                offset_summary: offsets.summary(),
                ..Snapshot::default()
            };
        }

        // 1. Read & dynamically decrypt CGameWar3*
        let Some(enc_game) = self.read_u64(self.base_addr.wrapping_add(offsets.rva_game_war3_ptr)) else {
            self.detach();
            return Snapshot {
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                offset_summary: offsets.summary(),
                ..Snapshot::default()
            };
        };
        let game_ptr = offsets.game_war3_decrypt.eval(enc_game);
        if !(0x10000..=0x7fff_ffff_ffff).contains(&game_ptr) {
            self.was_in_game = false;
            self.saw_pre_game = true;
            self.last_good_gold = None;
            self.gold_miss_streak = 0;
            self.last_good_lumber = None;
            self.lumber_miss_streak = 0;
            return Snapshot {
                attached: true,
                in_game: false,
                pid: self.pid,
                base_addr: self.base_addr,
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                status_short: "로비".into(),
                status_detail: format!("WC3 연결됨 (PID {}) · 로비/대기실", self.pid),
                offset_summary: offsets.summary(),
                wc3_mem_mb: self.cached_wc3_mem_mb,
                wc3_hd_warning: self.cached_hd_warning,
                ..Snapshot::default()
            };
        }

        if !self.was_in_game {
            self.was_in_game = true;
            self.play_count += 1;
            self.overlay_session = new_session_id(self.play_count);
            self.session_from_start = self.saw_pre_game;
            self.last_good_gold = None;
            self.gold_miss_streak = 0;
            self.last_good_lumber = None;
            self.lumber_miss_streak = 0;
        }

        let local_player_id = self
            .read_u16(game_ptr.wrapping_add(offsets.game_local_player_offset))
            .map(|v| v as i32)
            .unwrap_or(-1);

        // Read local player pointer & start location (for AddOn.ORD.lua evolution unit & techtree items)
        let mut local_player_ptr: u64 = 0;
        let mut start_loc: Option<(f32, f32)> = None;
        if (0..28).contains(&local_player_id) {
            if let Some(pcount) = self.read_u32(game_ptr.wrapping_add(offsets.game_player_count_offset)) {
                if (local_player_id as u32) < pcount {
                    if let Some(player_ptr) = self.read_u64(
                        game_ptr
                            .wrapping_add(offsets.game_player_array_offset)
                            .wrapping_add((local_player_id as u64) * 8),
                    ) {
                        if player_ptr >= 0x10000 {
                            local_player_ptr = player_ptr;
                            if let Some(loc_idx) = self.read_u32(player_ptr.wrapping_add(offsets.player_start_loc_idx_offset)) {
                                if loc_idx < 24 {
                                    let mut xy = [0u8; 8];
                                    let loc_va = game_ptr
                                        .wrapping_add(offsets.game_start_loc_table_offset)
                                        .wrapping_add((loc_idx as u64) * 72);
                                    if self.read_exact(loc_va, &mut xy) {
                                        start_loc = Some((le_f32(&xy, 0), le_f32(&xy, 4)));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Read & dynamically decrypt CDataAllocator<CUnit>
        let Some(enc_pool) = self.read_u64(self.base_addr.wrapping_add(offsets.rva_unit_pool_ptr)) else {
            return Snapshot {
                attached: true,
                in_game: true,
                pid: self.pid,
                base_addr: self.base_addr,
                local_player_id,
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                status_short: "대기".into(),
                status_detail: "유닛 풀 읽기 대기 중".into(),
                offset_summary: offsets.summary(),
                ..Snapshot::default()
            };
        };
        let pool_ptr = offsets.unit_pool_decrypt.eval(enc_pool);
        let mut pool_hdr = [0u8; 0x20];
        if pool_ptr < 0x10000 || !self.read_exact(pool_ptr, &mut pool_hdr) {
            return Snapshot {
                attached: true,
                in_game: true,
                pid: self.pid,
                base_addr: self.base_addr,
                local_player_id,
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                status_short: "초기화".into(),
                status_detail: "유닛 풀 초기화 대기 중".into(),
                offset_summary: offsets.summary(),
                ..Snapshot::default()
            };
        }

        let items_per_chunk = le_u32(&pool_hdr, 0x04);
        let item_size = le_u32(&pool_hdr, 0x08);
        let mut chunk_ptr = le_u64(&pool_hdr, 0x18);
        if item_size != offsets.expected_unit_size || items_per_chunk == 0 || items_per_chunk > 4096 {
            return Snapshot {
                attached: true,
                in_game: true,
                pid: self.pid,
                base_addr: self.base_addr,
                local_player_id,
                play_count: self.play_count,
                overlay_session: self.overlay_session.clone(),
                status_short: "풀 대기".into(),
                status_detail: format!("유닛 풀 크기 대기 (got={:#x})", item_size),
                offset_summary: offsets.summary(),
                ..Snapshot::default()
            };
        }

        let obj_table = self.read_object_table(&offsets);

        // Read local player slot state (0=EMPTY, 1=PLAYING, 2=LEFT), game result
        // (0=VICTORY, 1=DEFEAT, 2=TIE, 3=NEUTRAL), and live Gold/Lumber via CPlayerWar3 SyncInt AgentRef.
        const PLAYER_STATE_RESOURCE_GOLD: u64 = 1;
        const PLAYER_STATE_RESOURCE_LUMBER: u64 = 2;
        let mut local_player_slot_state: i32 = -1;
        let mut local_player_game_result: i32 = -1;
        let mut gold: Option<u32> = None;
        let mut lumber: Option<u32> = None;
        if local_player_ptr >= 0x10000 {
            if let Some(ss) = self.read_u32(local_player_ptr.wrapping_add(offsets.player_slot_state_offset)) {
                local_player_slot_state = ss as i32;
            }
            if let Some(ref table) = obj_table {
                if let SyncIntRead::Value(res) = self.read_player_sync_int(
                    table,
                    local_player_ptr,
                    offsets.player_game_result_ref_offset,
                    &offsets,
                ) {
                    local_player_game_result = res;
                }
                if let Some(states_base) = offsets.player_states_base_offset {
                    let div = offsets.player_resource_divisor;
                    let state0_valid = (0..=3).contains(&local_player_game_result);
                    let slot_playing = local_player_slot_state == 1;
                    let fresh_gold = offsets
                        .player_state_stride
                        .checked_mul(PLAYER_STATE_RESOURCE_GOLD)
                        .and_then(|o| states_base.checked_add(o))
                        .and_then(|off| {
                            let r = self.read_player_sync_int(table, local_player_ptr, off, &offsets);
                            normalize_player_resource(r, div, state0_valid, slot_playing)
                        });
                    let fresh_lumber = offsets
                        .player_state_stride
                        .checked_mul(PLAYER_STATE_RESOURCE_LUMBER)
                        .and_then(|o| states_base.checked_add(o))
                        .and_then(|off| {
                            let r = self.read_player_sync_int(table, local_player_ptr, off, &offsets);
                            normalize_player_resource(r, div, state0_valid, slot_playing)
                        });
                    gold = smooth_resource_reading(fresh_gold, &mut self.last_good_gold, &mut self.gold_miss_streak);
                    lumber = smooth_resource_reading(fresh_lumber, &mut self.last_good_lumber, &mut self.lumber_miss_streak);
                }
            }
        }

        let expected_vtable = self.base_addr.wrapping_add(offsets.rva_cunit_vtable);
        let chunk_bytes = 8usize + (items_per_chunk as usize) * (item_size as usize);
        if self.chunk_buf.len() < chunk_bytes {
            self.chunk_buf.resize(chunk_bytes, 0);
        }

        let rules = self.rule_loader.rules().clone();

        let mut units = BTreeMap::<String, u32>::new();
        let mut banned_set = BTreeSet::<String>::new();
        let mut gorosei_set = BTreeSet::<String>::new();
        let mut ability_map = BTreeMap::<String, String>::new();
        let mut item_codes = BTreeSet::<String>::new();
        if local_player_ptr >= 0x10000 {
            self.scan_player_techtree_items(local_player_ptr, &offsets, &rules, &mut item_codes);
        }
        let mut evolution_code: Option<String> = None;
        let mut scanned_units = 0u32;

        let mut visited = HashSet::<u64>::new();
        let mut chunks_walked = 0usize;

        while chunk_ptr >= 0x10000 && chunks_walked < 512 && visited.insert(chunk_ptr) {
            chunks_walked += 1;
            let read_ok = {
                let slice = &mut self.chunk_buf[..chunk_bytes];
                unsafe { wc3_read_bytes(self.task, chunk_ptr, slice.as_mut_ptr(), slice.len()) != 0 }
            };
            if !read_ok {
                break;
            }
            let next_chunk = le_u64(&self.chunk_buf, 0);

            for i in 0..(items_per_chunk as usize) {
                let off = 8 + i * (item_size as usize);
                if le_u64(&self.chunk_buf, off) != expected_vtable {
                    continue;
                }
                let is_hidden = (self.chunk_buf[off + offsets.unit_hidden_offset] & offsets.unit_hidden_mask) != 0;
                let is_dead = (self.chunk_buf[off + offsets.unit_dead_offset] & offsets.unit_dead_mask) != 0;
                let is_illusion =
                    (self.chunk_buf[off + offsets.unit_illusion_offset] & offsets.unit_illusion_mask) != 0;
                if is_dead || is_hidden || is_illusion {
                    continue;
                }

                let raw_type = le_u32(&self.chunk_buf, off + offsets.unit_type_id_offset);
                let Some(code) = fourcc_ascii(raw_type) else { continue };
                let owner = le_i32(&self.chunk_buf, off + offsets.unit_owner_offset);
                let vertex_color = le_u32(&self.chunk_buf, off + offsets.unit_vertex_color_offset);
                scanned_units += 1;

                if rules.gorosei.contains_key(&code) {
                    gorosei_set.insert(code.clone());
                }

                let is_banned = (vertex_color & 0x00ff_ffff) == rules.banned_vertex_rgb;
                if owner == local_player_id {
                    if is_banned {
                        banned_set.insert(code);
                    } else {
                        *units.entry(code).or_insert(0) += 1;
                    }

                    if let Some(ref table) = obj_table {
                        // Abilities linked list
                        let mut ab_id1 = le_i32(&self.chunk_buf, off + offsets.unit_ability_head_offset);
                        let mut ab_id2 = le_i32(&self.chunk_buf, off + offsets.unit_ability_head_offset + 4);
                        let mut guard = 0;
                        while guard < 64 {
                            guard += 1;
                            let Some(ab_ptr) = self.resolve_wrapped_agent(table, ab_id1, ab_id2) else {
                                break;
                            };
                            let mut ab_buf = [0u8; 0x78];
                            if !self.read_exact(ab_ptr, &mut ab_buf) {
                                break;
                            }
                            if let Some(ab_code) = fourcc_ascii(le_u32(&ab_buf, 0x70)) {
                                if let Some((resp_code, label)) = rules.tracked_abilities.get(&ab_code) {
                                    ability_map.insert(resp_code.clone(), label.clone());
                                }
                            }
                            ab_id1 = le_i32(&ab_buf, 0x58);
                            ab_id2 = le_i32(&ab_buf, 0x5c);
                        }

                        // 6-slot unit inventory
                        let inv_ptr = le_u64(&self.chunk_buf, off + offsets.unit_inventory_ptr_offset);
                        if inv_ptr >= 0x10000 {
                            let mut inv_hdr = [0u8; 16];
                            if self.read_exact(inv_ptr.wrapping_add(offsets.inv_slot_count_offset), &mut inv_hdr) {
                                let slot_count = (le_u32(&inv_hdr, 0) as usize).min(6);
                                let slots_arr = le_u64(&inv_hdr, 8);
                                if slot_count > 0 && slots_arr >= 0x10000 {
                                    let mut slots_buf = [0u8; 72];
                                    if self.read_exact(slots_arr, &mut slots_buf[..slot_count * 12]) {
                                        for s in 0..slot_count {
                                            let s_off = s * 12;
                                            let it_id1 = le_i32(&slots_buf, s_off);
                                            let it_id2 = le_i32(&slots_buf, s_off + 4);
                                            if let Some(item_ptr) = self.resolve_wrapped_agent(table, it_id1, it_id2) {
                                                if let Some(item_raw) = self.read_u32(item_ptr.wrapping_add(0x70)) {
                                                    if let Some(item_code) = fourcc_ascii(item_raw) {
                                                        if let Some(mapped) = rules.inventory_items.get(&item_code) {
                                                            item_codes.insert(mapped.clone());
                                                        } else {
                                                            *units.entry(item_code).or_insert(0) += 1;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if (owner == 15 || owner == 27) && evolution_code.is_none() {
                    if let (Some((sx, sy)), Some(ref table)) = (start_loc, &obj_table) {
                        let p_id1 = le_i32(&self.chunk_buf, off + offsets.unit_pos_ref_offset + 0x0c);
                        let p_id2 = le_i32(&self.chunk_buf, off + offsets.unit_pos_ref_offset + 0x10);
                        if let Some(pos_holder) = self.resolve_holder(table, p_id1, p_id2) {
                            let mut xy = [0u8; 8];
                            if self.read_exact(pos_holder.wrapping_add(0xd0), &mut xy) {
                                let ux = le_f32(&xy, 0);
                                let uy = le_f32(&xy, 4);
                                if (ux - sx).abs() < 1.0 && (uy - sy).abs() < 1.0 {
                                    let mut ab_id1 = le_i32(&self.chunk_buf, off + offsets.unit_ability_head_offset);
                                    let mut ab_id2 = le_i32(&self.chunk_buf, off + offsets.unit_ability_head_offset + 4);
                                    let mut guard = 0;
                                    while guard < 32 {
                                        guard += 1;
                                        let Some(ab_ptr) = self.resolve_wrapped_agent(table, ab_id1, ab_id2) else {
                                            break;
                                        };
                                        let mut ab_buf = [0u8; 0x78];
                                        if !self.read_exact(ab_ptr, &mut ab_buf) {
                                            break;
                                        }
                                        if fourcc_ascii(le_u32(&ab_buf, 0x70)).as_deref()
                                            == Some(rules.evolution_ability_code.as_str())
                                        {
                                            evolution_code = Some(code.clone());
                                            break;
                                        }
                                        ab_id1 = le_i32(&ab_buf, 0x58);
                                        ab_id2 = le_i32(&ab_buf, 0x5c);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            chunk_ptr = next_chunk;
        }

        let owned_unit_total: u32 = units.values().sum();

        // Merge AddOn.ORD.lua custom responses into units map (matching TMO.GG /warcraft3/datas)
        if let Some(ref evo) = evolution_code {
            let e = units.entry(evo.clone()).or_insert(0);
            if *e == 0 {
                *e = 1;
            }
        }
        let record_items: Vec<String> = item_codes.iter().cloned().collect();
        for ic in &item_codes {
            units.insert(ic.clone(), 1);
        }
        let mut gorosei_labels = Vec::new();
        for gc in &gorosei_set {
            units.insert(gc.clone(), 1);
            if let Some(name) = rules.gorosei.get(gc) {
                gorosei_labels.push(name.clone());
            }
        }
        let mut ability_labels = Vec::new();
        for (ac, label) in &ability_map {
            units.insert(ac.clone(), 1);
            ability_labels.push(label.clone());
        }

        let latency_ms = t0.elapsed().as_millis() as u32;
        Snapshot {
            attached: true,
            in_game: true,
            pid: self.pid,
            base_addr: self.base_addr,
            local_player_id,
            local_player_slot_state,
            local_player_game_result,
            gold,
            lumber,
            units,
            owned_unit_total,
            banned: banned_set.into_iter().collect(),
            record_items,
            gorosei: gorosei_labels,
            abilities: ability_labels,
            evolution_code,
            scanned_units,
            latency_ms,
            play_count: self.play_count,
            overlay_session: self.overlay_session.clone(),
            session_from_start: self.session_from_start,
            status_short: format!("P{} {}기", local_player_id + 1, owned_unit_total),
            status_detail: format!(
                "실시간 연동 중 · P{} · {}기 ({}ms · 전체 {}스캔)",
                local_player_id + 1,
                owned_unit_total,
                latency_ms,
                scanned_units
            ),
            offset_summary: offsets.summary(),
            wc3_mem_mb: self.cached_wc3_mem_mb,
            wc3_hd_warning: self.cached_hd_warning,
            guard_enabled: true,
            guard_active: false,
            ui_lang: "ko".into(),
            match_elapsed_sec: 0,
            match_elapsed_partial: false,
            match_milestones: Vec::new(),
        }
    }
}

/// Checks `War3Preferences.txt` (read-only) to see if full Reforged HD mode (`hd=1`) is active,
/// which is the primary cause of high RAM usage and Fatal Errors in long ORDR matches.
fn check_wc3_reforged_hd_mode() -> bool {
    let Ok(home) = std::env::var("HOME") else {
        return false;
    };
    let path = std::path::PathBuf::from(home)
        .join("Library/Application Support/Blizzard/Warcraft III/War3Preferences.txt");
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("hd=") {
            return val.trim() == "1";
        }
    }
    false
}

#[inline]
fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn le_i32(b: &[u8], off: usize) -> i32 {
    le_u32(b, off) as i32
}

#[inline]
fn le_f32(b: &[u8], off: usize) -> f32 {
    f32::from_bits(le_u32(b, off))
}

#[inline]
fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordr_techtree_ai_rule() {
        let empty = HashMap::new();
        let mut out = BTreeSet::new();
        evaluate_ordr_techtree_items(&empty, &mut out);
        assert!(out.is_empty());

        let mut ordr = HashMap::new();
        for i in 0..=21 {
            if i == 7 {
                continue;
            }
            ordr.insert(format!("AI{:02}", i), i == 4);
        }
        evaluate_ordr_techtree_items(&ordr, &mut out);
        assert!(out.contains("AI04"));
        assert!(out.contains("AI07"));
        assert!(!out.contains("AI00"));
        assert!(!out.contains("AI21"));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn resource_normalization_and_smoothing_edge_cases() {
        // Valid values including explicit 0
        assert_eq!(normalize_player_resource(SyncIntRead::Value(0), 10, true, true), Some(0));
        assert_eq!(normalize_player_resource(SyncIntRead::Value(5259), 10, true, true), Some(525));
        // Negative, implausibly huge, invalid divisor, or invalid state0 must return None
        assert_eq!(normalize_player_resource(SyncIntRead::Value(-50), 10, true, true), None);
        assert_eq!(normalize_player_resource(SyncIntRead::Value(i32::MAX), 1, true, true), None);
        assert_eq!(normalize_player_resource(SyncIntRead::Value(100), 0, true, true), None);
        assert_eq!(normalize_player_resource(SyncIntRead::Value(100), 10, false, true), None);
        // NullRef -> Some(0) ONLY when state0 valid AND slot actively playing
        assert_eq!(normalize_player_resource(SyncIntRead::NullRef, 10, true, true), Some(0));
        assert_eq!(normalize_player_resource(SyncIntRead::NullRef, 10, true, false), None);
        assert_eq!(normalize_player_resource(SyncIntRead::NullRef, 10, false, true), None);
        assert_eq!(normalize_player_resource(SyncIntRead::Unreadable, 10, true, true), None);

        // Smoothing holds last good value for 2 transient misses, then drops to None on 3rd miss
        let mut last = None;
        let mut streak = 0u8;
        assert_eq!(smooth_resource_reading(Some(4200), &mut last, &mut streak), Some(4200));
        assert_eq!(smooth_resource_reading(None, &mut last, &mut streak), Some(4200));
        assert_eq!(smooth_resource_reading(None, &mut last, &mut streak), Some(4200));
        assert_eq!(smooth_resource_reading(None, &mut last, &mut streak), None);
        assert_eq!(smooth_resource_reading(Some(0), &mut last, &mut streak), Some(0));
    }
}
