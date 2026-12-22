//! Atomic backup & restore of ORDR codeless save sets (`CustomMapData/ORDR2/ORDR2_<BattleTag>/`).
//!
//! ORDR writes one save as a bundle: `(indice).txt` (chunk count), `0.txt`..`(N-1).txt`, and
//! finally `(attribute).txt` (chained checksum). One missing or stale file makes the whole save
//! unloadable, so a set is only ever copied, mirrored and restored as a whole.
//!
//! The extra ("mirror") folder may be a slow or stalled network drive. Its I/O therefore never
//! runs while `Mutex<SaveManager>` is held: see [`sync_mirror`].

use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::raw::c_char;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::clears::format_iso_utc;
use crate::json::{escape_json, parse_json, JsonVal};
use crate::tr;

const INDICE: &str = "(indice).txt";
const ATTRIBUTE: &str = "(attribute).txt";
const INDEX_FILE: &str = "index.json";
const MIRROR_FOLDER: &str = "ordr_save_backups";
const KIND_AUTO: &str = "auto";
const KIND_MANUAL: &str = "manual";
const KIND_PRE_RESTORE: &str = "pre_restore";
/// `.ordr_old_<profile dir>`: a live save moved aside on volumes without an atomic swap.
const OLD_PREFIX: &str = ".ordr_old_";
/// `.ordr_restore_tmp_<n>_<profile dir>`: the new set before the swap, the replaced one after it.
const TMP_PREFIX: &str = ".ordr_restore_tmp_";

const NANOS: u128 = 1_000_000_000;
/// A set touched more recently than this may still be being written by Warcraft III.
const SETTLE_NANOS: u128 = 2 * NANOS;
/// Pause after a failed backup, and between looks at an idle mirror folder.
const RETRY_NANOS: u128 = 15 * NANOS;
/// ORDR 2.334 writes `160 + n` chunks. Leaves room for future seasons.
const MAX_CHUNKS: u32 = 2000;
const MAX_CHUNK_BYTES: usize = 524_288;
const MAX_SET_BYTES: u64 = 256 * 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONFIG_BYTES: u64 = 65_536;
const KEEP_HEALTHY: usize = 10;
const KEEP_PRE_RESTORE: usize = 3;

const O_NOFOLLOW: i32 = 0x0100;
const RENAME_SWAP: u32 = 0x0000_0002;
const EINVAL: i32 = 22;
const ENOTSUP: i32 = 45;
const ENOSYS: i32 = 78;

/// `struct attrlist` from <sys/attr.h>.
#[repr(C)]
struct AttrList {
    bitmap_count: u16,
    reserved: u16,
    common: u32,
    volume: u32,
    dir: u32,
    file: u32,
    fork: u32,
}
const ATTR_VOL_INFO: u32 = 0x8000_0000;
const ATTR_VOL_UUID: u32 = 0x0004_0000;
const FSOPT_NOFOLLOW: u32 = 1;

extern "C" {
    fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    fn getattrlist(path: *const c_char, attrs: *mut AttrList, buf: *mut c_void, size: usize, options: u32) -> i32;
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    InvalidId,
    NotFound,
    Busy,
    Corrupt,
    UnsafePath,
    MirrorUnavailable,
    MirrorOverlap,
    Io(String),
}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        SaveError::Io(e.to_string())
    }
}

impl SaveError {
    pub fn message(&self, lang: u8) -> String {
        let text = match self {
            SaveError::InvalidId => tr(lang, "잘못된 백업 ID입니다.", "Invalid backup ID.", "バックアップIDが不正です。", "备份 ID 无效。"),
            SaveError::NotFound => tr(lang, "백업을 찾을 수 없습니다.", "Backup not found.", "バックアップが見つかりません。", "找不到该备份。"),
            SaveError::Busy => tr(
                lang,
                "워크래프트3가 세이브를 저장하는 중입니다. 잠시 후 다시 시도하세요.",
                "Warcraft III is still writing the save. Try again in a moment.",
                "Warcraft III がセーブを書き込み中です。少し待って再試行してください。",
                "魔兽争霸 III 正在写入存档，请稍后重试。",
            ),
            SaveError::Corrupt => tr(
                lang,
                "백업 파일이 손상되었거나 아직 동기화되지 않았습니다. 현재 세이브는 그대로입니다.",
                "The backup is damaged or not fully synced yet. Your current save was not changed.",
                "バックアップが破損しているか、まだ同期されていません。現在のセーブは変更していません。",
                "备份已损坏或尚未同步完成，当前存档未改动。",
            ),
            SaveError::UnsafePath => tr(
                lang,
                "안전하지 않은 경로(심볼릭 링크 등)라서 중단했습니다.",
                "Stopped: unsafe path (such as a symbolic link).",
                "安全でないパス (シンボリックリンク等) のため中止しました。",
                "路径不安全（如符号链接），已中止。",
            ),
            SaveError::MirrorUnavailable => tr(
                lang,
                "추가 백업 폴더에 접근할 수 없습니다.",
                "The extra backup folder is not reachable.",
                "追加バックアップフォルダにアクセスできません。",
                "无法访问额外备份文件夹。",
            ),
            SaveError::MirrorOverlap => tr(
                lang,
                "세이브 폴더나 로컬 백업 폴더와 겹치는 위치는 선택할 수 없습니다.",
                "Pick a folder that does not overlap the save folder or the local backup folder.",
                "セーブフォルダやローカルバックアップと重なる場所は選択できません。",
                "不能选择与存档文件夹或本地备份文件夹重叠的位置。",
            ),
            SaveError::Io(e) => {
                return format!("{}: {}", tr(lang, "파일 오류", "File error", "ファイルエラー", "文件错误"), e)
            }
        };
        text.to_string()
    }
}

/// Identity of the chosen mirror folder, so a symlink or another disk that later appears at the
/// same path is not mistaken for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderId {
    dev: u64,
    ino: u64,
    /// Volume UUID, if the file system has one. macOS assigns `dev` anew on every mount and all
    /// APFS volume roots share one `ino`, so only this tells two external disks apart.
    volume: Option<String>,
}

impl FolderId {
    /// Fails for anything but a real, currently reachable folder.
    fn of(dir: &Path) -> Result<Self, SaveError> {
        match fs::symlink_metadata(dir) {
            Ok(m) if m.is_dir() => Ok(Self { dev: m.dev(), ino: m.ino(), volume: volume_uuid(dir) }),
            _ => Err(SaveError::MirrorUnavailable),
        }
    }

    fn is_same_folder(&self, now: &Self) -> bool {
        let same_volume = match (&self.volume, &now.volume) {
            (Some(a), Some(b)) => a == b,
            _ => self.dev == now.dev,
        };
        same_volume && self.ino == now.ino
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveConfig {
    pub auto_backup: bool,
    pub mirror_dir: Option<String>,
    /// `None` only for a config written before folder identities were recorded.
    mirror_id: Option<FolderId>,
}

impl Default for SaveConfig {
    fn default() -> Self {
        Self { auto_backup: true, mirror_dir: None, mirror_id: None }
    }
}

impl SaveConfig {
    fn load(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(bytes) = read_regular(path, MAX_CONFIG_BYTES) else { return cfg };
        let parsed = std::str::from_utf8(&bytes).ok().and_then(parse_json);
        let Some(JsonVal::Obj(map)) = parsed else { return cfg };
        let text = |k: &str| match map.get(k) {
            Some(JsonVal::Str(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        if let Some(JsonVal::Bool(b)) = map.get("auto_backup") {
            cfg.auto_backup = *b;
        }
        cfg.mirror_dir = text("mirror_dir");
        // Stored as strings: the full u64 range does not fit a JSON integer.
        let num = |k: &str| text(k).and_then(|s| s.parse::<u64>().ok());
        if let (Some(dev), Some(ino)) = (num("mirror_dev"), num("mirror_ino")) {
            cfg.mirror_id = Some(FolderId { dev, ino, volume: text("mirror_volume") });
        }
        cfg
    }

    fn save(&self, path: &Path) -> Result<(), SaveError> {
        let id = self.mirror_id.as_ref();
        write_atomic(
            path,
            &format!(
                "{{\"auto_backup\":{},\"mirror_dir\":{},\"mirror_dev\":{},\"mirror_ino\":{},\"mirror_volume\":{}}}\n",
                self.auto_backup,
                json_opt_str(self.mirror_dir.as_deref()),
                json_opt_str(id.map(|i| i.dev.to_string()).as_deref()),
                json_opt_str(id.map(|i| i.ino.to_string()).as_deref()),
                json_opt_str(id.and_then(|i| i.volume.as_deref())),
            ),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveProfileStatus {
    pub profile_name: String,
    pub rel_dir: String,
    pub expected_chunks: Option<u32>,
    pub present_chunks: u32,
    pub has_indice: bool,
    pub has_attribute: bool,
    pub complete: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub latest_mtime_unix: u64,
    pub latest_mtime_iso: String,
    pub set_hash_hex: String,
    pub settling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveBackupEntry {
    pub id: String,
    pub profile_name: String,
    pub rel_dir: String,
    pub kind: &'static str,
    pub complete: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub hash_hex: String,
    pub backed_up_unix: u64,
    pub backed_up_iso: String,
    pub source: &'static str,
}

impl SaveBackupEntry {
    fn is_healthy(&self) -> bool {
        self.kind != KIND_PRE_RESTORE
    }

    /// Creation order. `seq` breaks ties between backups made in the same second.
    fn order(&self) -> (u64, u64) {
        let seq = self.id.rsplit('_').next().and_then(|s| s.parse().ok()).unwrap_or(0);
        (self.backed_up_unix, seq)
    }

    fn push_json(&self, out: &mut String) {
        out.push_str(&format!(
            r#"{{"id":"{}","profileName":"{}","relDir":"{}","kind":"{}","complete":{},"fileCount":{},"totalBytes":{},"hash":"{}","backedUpUnix":{},"backedUpIso":"{}","source":"{}"}}"#,
            self.id,
            escape_json(&self.profile_name),
            escape_json(&self.rel_dir),
            self.kind,
            self.complete,
            self.file_count,
            self.total_bytes,
            self.hash_hex,
            self.backed_up_unix,
            self.backed_up_iso,
            self.source
        ));
    }

    /// Mirror indexes come from a shared folder, so every field is validated before use.
    fn from_json(val: &JsonVal) -> Option<Self> {
        let JsonVal::Obj(map) = val else { return None };
        let text = |k: &str| match map.get(k) {
            Some(JsonVal::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let num = |k: &str| match map.get(k) {
            Some(JsonVal::Num(n)) if *n >= 0 => Some(*n as u64),
            _ => None,
        };
        let id = text("id").filter(|s| is_safe_backup_id(s))?;
        let rel_dir = text("relDir").filter(|s| is_safe_ordr_rel_path(s))?;
        let hash_hex = text("hash").filter(|s| s.len() == 16 && is_lower_hex(s))?;
        let kind = match text("kind")?.as_str() {
            KIND_AUTO => KIND_AUTO,
            KIND_MANUAL => KIND_MANUAL,
            KIND_PRE_RESTORE => KIND_PRE_RESTORE,
            _ => return None,
        };
        let backed_up_unix = num("backedUpUnix")?;
        // The ID must describe this very entry: `<unix>_<hash8>_<seq>`.
        let mut id_parts = id.split('_');
        if id_parts.next()?.parse() != Ok(backed_up_unix) || id_parts.next()? != &hash_hex[..8] {
            return None;
        }
        let complete = matches!(map.get("complete"), Some(JsonVal::Bool(true)));
        // Only pre-restore safety copies may hold a damaged save.
        if !complete && kind != KIND_PRE_RESTORE {
            return None;
        }
        Some(Self {
            id,
            profile_name: profile_name_for(&rel_dir),
            rel_dir,
            kind,
            complete,
            file_count: num("fileCount")? as usize,
            total_bytes: num("totalBytes")?,
            hash_hex,
            backed_up_unix,
            backed_up_iso: format_iso_utc(backed_up_unix),
            source: "local",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorState {
    Unset,
    /// Chosen, but not looked at yet.
    Syncing,
    Ok,
    Unavailable,
    Overlap,
    WriteFailed,
}

impl MirrorState {
    fn code(self) -> &'static str {
        match self {
            MirrorState::Unset => "unset",
            MirrorState::Syncing => "syncing",
            MirrorState::Ok => "ok",
            MirrorState::Unavailable => "unavailable",
            MirrorState::Overlap => "overlap",
            MirrorState::WriteFailed => "write_failed",
        }
    }

    fn message(self, lang: u8) -> &'static str {
        match self {
            MirrorState::Unset => tr(lang, "미지정", "Not set", "未設定", "未设置"),
            MirrorState::Syncing => tr(lang, "동기화 중…", "Syncing…", "同期中…", "同步中…"),
            MirrorState::Ok => tr(lang, "정상 동기화", "In sync", "同期済み", "已同步"),
            MirrorState::Unavailable => tr(
                lang,
                "⚠ 폴더 연결 안 됨 · 로컬 백업은 정상",
                "⚠ Folder unavailable · local backup OK",
                "⚠ フォルダ未接続・ローカルは正常",
                "⚠ 文件夹未连接 · 本地备份正常",
            ),
            MirrorState::Overlap => tr(
                lang,
                "⚠ 세이브/백업 폴더와 겹침",
                "⚠ Overlaps save/backup folder",
                "⚠ セーブ/バックアップと重複",
                "⚠ 与存档/备份文件夹重叠",
            ),
            MirrorState::WriteFailed => tr(
                lang,
                "⚠ 폴더에 쓸 수 없음 · 로컬 백업은 정상",
                "⚠ Folder not writable · local backup OK",
                "⚠ 書き込み不可・ローカルは正常",
                "⚠ 文件夹不可写 · 本地备份正常",
            ),
        }
    }
}

/// Outcome of a manual "back up now".
#[derive(Debug, Default)]
pub struct BackupReport {
    pub created: usize,
    pub up_to_date: usize,
    pub incomplete: usize,
    pub settling: usize,
    pub error: Option<SaveError>,
}

impl BackupReport {
    /// `true` only if every detected save is now safely backed up.
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.incomplete == 0 && self.settling == 0 && (self.created > 0 || self.up_to_date > 0)
    }

    pub fn message(&self, lang: u8) -> String {
        let mut skipped = String::new();
        if self.incomplete > 0 {
            let label = tr(lang, "불완전해서 제외", "incomplete, skipped", "不完全のため除外", "不完整已跳过");
            skipped.push_str(&format!(" · {} {}", label, self.incomplete));
        }
        if self.settling > 0 {
            let label = tr(lang, "저장 중이라 제외", "being saved, skipped", "保存中のため除外", "正在保存已跳过");
            skipped.push_str(&format!(" · {} {}", label, self.settling));
        }
        if let Some(ref e) = self.error {
            return e.message(lang) + &skipped;
        }
        let mark = if skipped.is_empty() { "✓" } else { "⚠" };
        if self.created > 0 {
            let done = tr(lang, "세이브 백업 완료", "Saves backed up", "バックアップ完了", "存档备份完成");
            return format!("{} {} ({}){}", mark, done, self.created, skipped);
        }
        if self.up_to_date > 0 {
            let done = tr(lang, "이미 최신 상태로 백업됨", "Already backed up", "すでに最新です", "已是最新备份");
            return format!("{} {}{}", mark, done, skipped);
        }
        if self.incomplete > 0 {
            let text = tr(
                lang,
                "세이브가 불완전해 백업하지 않았습니다. 기존 백업으로 복구할 수 있습니다.",
                "Incomplete save was not backed up. You can restore an earlier backup.",
                "セーブが不完全なため保存しませんでした。以前のバックアップから復元できます。",
                "存档不完整，未备份。可从已有备份恢复。",
            );
            return format!("{} ({})", text, self.incomplete);
        }
        if self.settling > 0 {
            return SaveError::Busy.message(lang);
        }
        tr(lang, "감지된 원랜디 세이브가 없습니다.", "No ORDR save found yet.", "ORDR セーブが見つかりません。", "尚未检测到 ORDR 存档。")
            .to_string()
    }
}

/// `ino` and `ctime` also change when a file is replaced by one of the same size and mtime.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStat {
    name: String,
    len: u64,
    mtime: u128,
    ino: u64,
    ctime: i64,
}

#[derive(Debug, Clone)]
struct SetFile {
    name: String,
    bytes: Vec<u8>,
    mtime: u128,
}

/// Snapshots already proven intact, so that an unchanged one is not read again on every scan.
#[derive(Debug, Default)]
struct Verified(HashMap<String, (String, Vec<FileStat>)>);

impl Verified {
    fn check(&mut self, root: &Path, e: &SaveBackupEntry) -> bool {
        let known = self.0.remove(&e.id);
        let Ok(stats) = verified_snapshot_dir(root, &e.id).and_then(|dir| list_set_files(&dir)) else { return false };
        let seen = (e.hash_hex.clone(), stats);
        let intact = known.as_ref() == Some(&seen) || load_snapshot(root, e).is_ok();
        if intact {
            self.0.insert(e.id.clone(), seen);
        }
        intact
    }

    fn forget_all_but(&mut self, entries: &[SaveBackupEntry]) {
        self.0.retain(|id, _| entries.iter().any(|e| e.id == *id));
    }
}

pub struct SaveManager {
    custom_dir: PathBuf,
    backup_dir: PathBuf,
    config_path: PathBuf,
    config: SaveConfig,
    profiles: Vec<SaveProfileStatus>,
    /// Last evaluation per set, reused while no file changed.
    cache: HashMap<String, (Vec<FileStat>, SaveProfileStatus)>,
    local: Vec<SaveBackupEntry>,
    local_verified: Verified,
    mirror: Vec<SaveBackupEntry>,
    mirror_verified: Verified,
    mirror_state: MirrorState,
    mirror_due: u128,
    /// Bumped when another mirror folder is chosen: a sync still running for the old one is void.
    mirror_gen: u64,
    /// Serializes mirror folder I/O. Always taken before, never while holding, the manager lock.
    mirror_io: Arc<Mutex<()>>,
    /// Backup ID that `latest/<rel_dir>/` in the mirror folder currently holds.
    last_latest_ids: HashMap<String, String>,
    backup_due: u128,
    last_error: Option<SaveError>,
    /// Bumped whenever anything shown to the user changes.
    revision: u64,
}

impl SaveManager {
    pub fn new_default() -> Self {
        let lib = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
            .join("Library/Application Support");
        Self::new(
            lib.join("Blizzard/Warcraft III/CustomMapData"),
            lib.join("ordr_helper_mac/save_backups"),
            lib.join("ordr_helper_mac/save_config.json"),
        )
    }

    pub fn new(custom_dir: PathBuf, backup_dir: PathBuf, config_path: PathBuf) -> Self {
        let config = SaveConfig::load(&config_path);
        let mirror_state = if config.mirror_dir.is_some() { MirrorState::Syncing } else { MirrorState::Unset };
        Self {
            custom_dir,
            backup_dir,
            config_path,
            config,
            profiles: Vec::new(),
            cache: HashMap::new(),
            local: Vec::new(),
            local_verified: Verified::default(),
            mirror: Vec::new(),
            mirror_verified: Verified::default(),
            mirror_state,
            mirror_due: 0,
            mirror_gen: 0,
            mirror_io: Arc::default(),
            last_latest_ids: HashMap::new(),
            backup_due: 0,
            last_error: None,
            revision: 0,
        }
    }

    // MARK: - Local operations (never touch the mirror folder)

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Periodic scan: backs up new complete sets.
    pub fn tick(&mut self) {
        self.tick_local(now_nanos());
    }

    fn tick_local(&mut self, now: u128) {
        self.scan(now);
        let mut failure = self.reload_local();
        if now < self.backup_due {
            return;
        }
        for p in self.profiles.clone() {
            if !self.config.auto_backup || !p.complete || p.settling || self.is_backed_up(&p) {
                continue;
            }
            match self.back_up_profile(&p, KIND_AUTO, now) {
                // Changed while being read: the next scan sees it as settling again.
                Ok(()) | Err(SaveError::Busy) => {}
                Err(e) => failure = Some(e),
            }
        }
        if failure.is_some() {
            self.backup_due = now + RETRY_NANOS;
        }
        self.set_last_error(failure);
    }

    pub fn backup_now(&mut self) -> BackupReport {
        self.backup_now_local(now_nanos())
    }

    fn backup_now_local(&mut self, now: u128) -> BackupReport {
        self.rescan(now);
        let mut report = BackupReport { error: self.reload_local(), ..BackupReport::default() };
        for p in self.profiles.clone() {
            if p.settling {
                report.settling += 1;
            } else if !p.complete {
                report.incomplete += 1;
            } else if self.is_backed_up(&p) {
                // Repeated clicks must not push older, different saves out of the history.
                report.up_to_date += 1;
            } else {
                match self.back_up_profile(&p, KIND_MANUAL, now) {
                    Ok(()) => report.created += 1,
                    Err(SaveError::Busy) => report.settling += 1,
                    Err(e) => report.error = Some(e),
                }
            }
        }
        self.set_last_error(report.error.clone());
        self.mirror_due = 0;
        report
    }

    /// Re-reads every save and the backup list, and has the mirror folder looked at soon.
    pub fn refresh(&mut self) {
        self.rescan(now_nanos());
        let failure = self.reload_local();
        if failure.is_some() {
            self.set_last_error(failure);
        }
        self.mirror_due = 0;
    }

    /// Replaces the live save with `files`, which were already verified against `entry`.
    fn restore_loaded(
        &mut self,
        entry: SaveBackupEntry,
        files: Vec<SetFile>,
        now: u128,
    ) -> Result<SaveBackupEntry, SaveError> {
        if !is_safe_ordr_rel_path(&entry.rel_dir) {
            return Err(SaveError::UnsafePath);
        }
        // A matching hash only proves that the bytes are those of the index, not that they are a save.
        if entry.is_healthy() && !is_valid_set(&entry.rel_dir, &files) {
            return Err(SaveError::Corrupt);
        }
        fs::create_dir_all(&self.custom_dir)?;
        if !is_real_dir(&self.custom_dir) {
            return Err(SaveError::UnsafePath);
        }
        self.rescan(now); // also finishes an interrupted restore
        let (root, name) = split_rel(&entry.rel_dir);
        let parent = ensure_dir_chain(&self.custom_dir, root)?;
        let dest = parent.join(name);

        let mut before = Vec::new();
        if exists(&dest) {
            if !is_real_dir(&dest) {
                return Err(SaveError::UnsafePath);
            }
            before = list_set_files(&dest)?;
            if before.iter().any(|f| is_settling(f.mtime, now)) {
                return Err(SaveError::Busy);
            }
            let current = read_set(&dest, &before)?;
            if !current.is_empty() && hash_set(&current) != entry.hash_hex {
                let status = evaluate(&entry.rel_dir, &current);
                // Nothing is pruned yet: if the swap fails, the selected backup must still exist.
                self.create_backup(&status, KIND_PRE_RESTORE, &current, now, Prune::Later)?;
            }
        }

        // Sealing makes a set look complete, so a damaged safety copy keeps its timestamps.
        let seal = entry.complete && entry.is_healthy();
        let result = install_set(&parent, name, &files, seal, || {
            // Never swap out bytes that the safety backup has not seen.
            if exists(&dest) && list_set_files(&dest)? != before {
                return Err(SaveError::Busy);
            }
            Ok(())
        });
        if result.is_ok() {
            // The restore itself succeeded. Leftover old backups are pruned with the next one.
            let _ = self.prune_local();
        }
        self.scan(now);
        result.map(|_| entry)
    }

    pub fn set_auto_backup(&mut self, enabled: bool) -> Result<(), SaveError> {
        self.save_config(SaveConfig { auto_backup: enabled, ..self.config.clone() })?;
        self.backup_due = 0;
        Ok(())
    }

    fn save_config(&mut self, next: SaveConfig) -> Result<(), SaveError> {
        next.save(&self.config_path)?;
        self.config = next;
        self.revision += 1;
        Ok(())
    }

    fn set_last_error(&mut self, error: Option<SaveError>) {
        if self.last_error != error {
            self.last_error = error;
            self.revision += 1;
        }
    }

    /// Local and mirror backups merged by ID, newest first.
    pub fn list_backups(&self) -> Vec<SaveBackupEntry> {
        let mut out = self.local.clone();
        for e in &mut out {
            if self.mirror.iter().any(|m| m.id == e.id) {
                e.source = "both";
            }
        }
        for m in &self.mirror {
            if !out.iter().any(|e| e.id == m.id) {
                out.push(SaveBackupEntry { source: "mirror", ..m.clone() });
            }
        }
        out.sort_by(|a, b| b.order().cmp(&a.order()));
        out
    }

    pub fn has_incomplete_warning(&self) -> bool {
        self.profiles.iter().any(|p| !p.complete && !p.settling)
    }

    /// `false` when a folder is chosen but currently cannot be used.
    pub fn mirror_ok(&self) -> bool {
        matches!(self.mirror_state, MirrorState::Unset | MirrorState::Syncing | MirrorState::Ok)
    }

    pub fn mirror_message(&self, lang: u8) -> &'static str {
        self.mirror_state.message(lang)
    }

    /// One-line status for the menu bar and mini window, plus whether it is a warning.
    pub fn summary_line(&self, lang: u8) -> (String, bool) {
        let backups = self.list_backups();
        let mut damaged = self.profiles.iter().filter(|p| !p.complete && !p.settling).peekable();
        if damaged.peek().is_some() {
            let restorable = damaged.any(|p| backups.iter().any(|b| b.is_healthy() && b.rel_dir == p.rel_dir));
            let text = if restorable {
                tr(lang, "⚠ 세이브 손상 감지 · 복구 가능", "⚠ Damaged save · can be restored", "⚠ セーブ破損を検知・復元可能", "⚠ 检测到存档损坏 · 可恢复")
            } else {
                tr(lang, "⚠ 세이브 손상 감지 · 백업 없음", "⚠ Damaged save · no backup yet", "⚠ セーブ破損を検知・バックアップなし", "⚠ 检测到存档损坏 · 暂无备份")
            };
            return (text.to_string(), true);
        }
        let title = tr(lang, "세이브 백업", "Save backups", "セーブ保存", "存档备份");
        if let Some(ref e) = self.last_error {
            let failed = tr(lang, "실패", "failed", "失敗", "失败");
            return (format!("⚠ {} {} · {}", title, failed, e.message(lang)), true);
        }
        let mut line = if backups.is_empty() && self.config.auto_backup {
            let wait = tr(
                lang,
                "대기 중 (첫 세이브 시 자동 백업)",
                "waiting (auto-backup on first save)",
                "待機中 (初回セーブ時に自動保存)",
                "等待中（首次存档后自动备份）",
            );
            format!("{}: {}", title, wait)
        } else {
            let count = match lang {
                0 => format!("{}개 보관", backups.len()),
                2 => format!("{}件", backups.len()),
                3 => format!("{}份", backups.len()),
                _ => format!("{} kept", backups.len()),
            };
            let state = if self.config.auto_backup {
                tr(lang, "정상", "OK", "正常", "正常")
            } else {
                tr(lang, "자동 백업 꺼짐", "auto-backup off", "自動保存オフ", "自动备份已关闭")
            };
            format!("{}: {} · {}", title, count, state)
        };
        match self.mirror_state {
            MirrorState::Unset | MirrorState::Syncing => (line, false),
            MirrorState::Ok => {
                line.push_str(tr(lang, " · 추가 폴더 ✓", " · extra folder ✓", " · 追加フォルダ ✓", " · 额外文件夹 ✓"));
                (line, false)
            }
            _ => {
                line.push_str(tr(lang, " · ⚠ 추가 폴더", " · ⚠ extra folder", " · ⚠ 追加フォルダ", " · ⚠ 额外文件夹"));
                (line, true)
            }
        }
    }

    /// Shared by `GET /api/saves` and the native window.
    pub fn to_json(&self, lang: u8) -> String {
        let backups = self.list_backups();
        let mut out = String::with_capacity(1024);
        out.push_str(&format!(
            r#"{{"apiVersion":1,"revision":{},"autoBackup":{},"mirrorDir":{},"mirrorState":"{}","mirrorStatus":"{}","localBackupDir":"{}","customMapDataDir":"{}","lastError":{},"profiles":["#,
            self.revision,
            self.config.auto_backup,
            json_opt_str(self.config.mirror_dir.as_deref()),
            self.mirror_state.code(),
            escape_json(self.mirror_state.message(lang)),
            escape_json(&self.backup_dir.to_string_lossy()),
            escape_json(&self.custom_dir.to_string_lossy()),
            json_opt_str(self.last_error.as_ref().map(|e| e.message(lang)).as_deref()),
        ));
        for (i, p) in self.profiles.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                r#"{{"profileName":"{}","relDir":"{}","expectedChunks":{},"presentChunks":{},"hasIndice":{},"hasAttribute":{},"complete":{},"fileCount":{},"totalBytes":{},"latestMtimeUnix":{},"latestMtimeIso":"{}","hash":"{}","settling":{}}}"#,
                escape_json(&p.profile_name),
                escape_json(&p.rel_dir),
                p.expected_chunks.map(|n| n.to_string()).unwrap_or_else(|| "null".into()),
                p.present_chunks,
                p.has_indice,
                p.has_attribute,
                p.complete,
                p.file_count,
                p.total_bytes,
                p.latest_mtime_unix,
                p.latest_mtime_iso,
                p.set_hash_hex,
                p.settling
            ));
        }
        out.push_str(r#"],"backups":["#);
        for (i, b) in backups.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            b.push_json(&mut out);
        }
        out.push_str(&format!(
            r#"],"hasIncompleteWarning":{},"totalBackups":{}}}"#,
            self.has_incomplete_warning(),
            backups.len()
        ));
        out
    }

    // MARK: - Scanning

    /// A scan that trusts nothing remembered from earlier ones.
    fn rescan(&mut self, now: u128) {
        self.cache.clear();
        self.scan(now);
    }

    fn scan(&mut self, now: u128) {
        let mut found = Vec::new();
        if is_real_dir(&self.custom_dir) {
            self.recover_interrupted_restores();
            collect_set_dirs(&self.custom_dir, &mut found);
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));

        let mut cache = HashMap::with_capacity(found.len());
        let mut profiles = Vec::with_capacity(found.len());
        for (rel, stats) in found {
            let mut status = match self.cache.remove(&rel) {
                Some((prev, status)) if prev == stats => {
                    cache.insert(rel, (prev, status.clone()));
                    status
                }
                _ => match read_set(&self.custom_dir.join(&rel), &stats) {
                    Ok(files) => {
                        let status = evaluate(&rel, &files);
                        cache.insert(rel, (stats, status.clone()));
                        status
                    }
                    // Changing under us, or unreadable: report it, but never back it up.
                    Err(_) => unreadable_status(&rel, &stats),
                },
            };
            let newest = cache
                .get(&status.rel_dir)
                .map(|(stats, _)| newest_mtime(stats))
                .unwrap_or(status.latest_mtime_unix as u128 * NANOS);
            status.settling = is_settling(newest, now);
            profiles.push(status);
        }
        self.cache = cache;
        if self.profiles != profiles {
            self.profiles = profiles;
            self.revision += 1;
        }
    }

    /// Finishes or rolls back restores that a crash or power loss interrupted.
    fn recover_interrupted_restores(&self) {
        for root in real_subdirs(&self.custom_dir) {
            if is_ordr_root(&root) {
                recover_interrupted(&self.custom_dir.join(&root), &root);
            }
        }
    }

    // MARK: - Local store

    fn reload_local(&mut self) -> Option<SaveError> {
        match load_index(&self.backup_dir) {
            Ok(entries) => {
                self.set_local(present_entries(&self.backup_dir, entries));
                None
            }
            Err(e) => Some(e),
        }
    }

    fn set_local(&mut self, entries: Vec<SaveBackupEntry>) {
        if self.local != entries {
            self.local_verified.forget_all_but(&entries);
            self.local = entries;
            self.revision += 1;
        }
    }

    /// Only an intact snapshot counts, so a damaged one is replaced by a new backup.
    fn is_backed_up(&mut self, p: &SaveProfileStatus) -> bool {
        newest_healthy(&self.local, &p.rel_dir).is_some_and(|e| {
            e.hash_hex == p.set_hash_hex
                && e.total_bytes == p.total_bytes
                && self.local_verified.check(&self.backup_dir, e)
        })
    }

    fn back_up_profile(&mut self, p: &SaveProfileStatus, kind: &'static str, now: u128) -> Result<(), SaveError> {
        let dir = self.custom_dir.join(&p.rel_dir);
        let mut files = read_set(&dir, &list_set_files(&dir)?)?;
        // Chunks left over from an older, longer save are not part of this one.
        files.retain(|f| is_set_member(&f.name, p.expected_chunks.unwrap_or(0)));
        // The bytes just read must be exactly the set that was judged complete and settled.
        if hash_set(&files) != p.set_hash_hex {
            return Err(SaveError::Busy);
        }
        self.create_backup(p, kind, &files, now, Prune::Now)
    }

    fn create_backup(
        &mut self,
        status: &SaveProfileStatus,
        kind: &'static str,
        files: &[SetFile],
        now: u128,
        prune: Prune,
    ) -> Result<(), SaveError> {
        let mut entries = present_entries(&self.backup_dir, load_index(&self.backup_dir)?);
        // If the clock went backwards, the new backup must still sort as the newest one.
        let newest = entries.iter().map(|e| e.backed_up_unix).max().unwrap_or(0);
        let unix = ((now / NANOS) as u64).max(newest);
        let seq = entries
            .iter()
            .chain(&self.mirror)
            .filter(|e| e.backed_up_unix == unix)
            .map(|e| e.order().1 + 1)
            .max()
            .unwrap_or(0);
        let hash_hex = hash_set(files);
        let entry = SaveBackupEntry {
            id: format!("{}_{}_{}", unix, &hash_hex[..8], seq),
            profile_name: status.profile_name.clone(),
            rel_dir: status.rel_dir.clone(),
            kind,
            complete: status.complete,
            file_count: files.len(),
            total_bytes: files.iter().map(|f| f.bytes.len() as u64).sum(),
            hash_hex,
            backed_up_unix: unix,
            backed_up_iso: format_iso_utc(unix),
            source: "local",
        };
        write_snapshot(&self.backup_dir, &entry.id, files)?;
        let id = entry.id.clone();
        entries.push(entry);
        let (kept, removed) = match prune {
            Prune::Now => retain_newest(entries),
            Prune::Later => (entries, Vec::new()),
        };
        if let Err(e) = save_index(&self.backup_dir, &kept) {
            remove_snapshot(&self.backup_dir, &id);
            return Err(e);
        }
        for e in removed {
            remove_snapshot(&self.backup_dir, &e.id);
        }
        self.set_local(kept);
        self.mirror_due = 0;
        Ok(())
    }

    fn prune_local(&mut self) -> Result<(), SaveError> {
        let entries = present_entries(&self.backup_dir, load_index(&self.backup_dir)?);
        let (kept, removed) = retain_newest(entries);
        if !removed.is_empty() {
            save_index(&self.backup_dir, &kept)?;
            for e in removed {
                remove_snapshot(&self.backup_dir, &e.id);
            }
        }
        self.set_local(kept);
        Ok(())
    }

    // MARK: - Mirror folder bookkeeping (in memory only, see `sync_mirror`)

    fn mirror_folder(&self) -> Option<MirrorFolder> {
        Some(MirrorFolder {
            dir: PathBuf::from(self.config.mirror_dir.as_deref()?),
            id: self.config.mirror_id.clone(),
            custom_dir: self.custom_dir.clone(),
            backup_dir: self.backup_dir.clone(),
        })
    }

    fn set_mirror(&mut self, chosen: Option<(String, FolderId)>) -> Result<(), SaveError> {
        let (mirror_dir, mirror_id) = chosen.unzip();
        let state = if mirror_dir.is_some() { MirrorState::Syncing } else { MirrorState::Unset };
        self.save_config(SaveConfig { mirror_dir, mirror_id, ..self.config.clone() })?;
        self.mirror_gen += 1;
        self.mirror_due = 0;
        self.mirror_state = state;
        self.mirror.clear();
        self.mirror_verified = Verified::default();
        self.last_latest_ids.clear();
        self.reload_local();
        Ok(())
    }

    /// Everything one sync needs, or `None` if there is no folder or it is not due yet.
    fn begin_mirror_sync(&mut self, now: u128) -> Option<MirrorSync> {
        let folder = self.mirror_folder()?;
        if now < self.mirror_due {
            return None;
        }
        self.mirror_due = now + RETRY_NANOS;
        Some(MirrorSync {
            folder,
            gen: self.mirror_gen,
            local: self.local.iter().filter(|e| e.is_healthy()).cloned().collect(),
            entries: Vec::new(),
            verified: std::mem::take(&mut self.mirror_verified),
            latest_ids: self.last_latest_ids.clone(),
        })
    }

    fn commit_mirror_sync(&mut self, done: MirrorSync, state: MirrorState) {
        if done.gen != self.mirror_gen {
            return;
        }
        if self.config.mirror_id != done.folder.id {
            // First check of an older config, or the same disk mounted under a new device number.
            let next = SaveConfig { mirror_id: done.folder.id, ..self.config.clone() };
            let _ = self.save_config(next);
        }
        self.mirror_verified = done.verified;
        self.mirror_verified.forget_all_but(&done.entries);
        self.last_latest_ids = done.latest_ids;
        if self.mirror_state != state || self.mirror != done.entries {
            self.mirror_state = state;
            self.mirror = done.entries;
            self.revision += 1;
        }
    }
}

/// Whether [`SaveManager::create_backup`] may already delete backups beyond the limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prune {
    Now,
    Later,
}

// MARK: - Operations that may touch the mirror folder
//
// These take the mutex instead of `&mut SaveManager` because they release it during mirror I/O.

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Brings the mirror folder up to date if that is due: prepare, perform without the lock, commit.
pub fn sync_mirror(saves: &Mutex<SaveManager>) {
    sync_mirror_at(saves, now_nanos());
}

fn sync_mirror_at(saves: &Mutex<SaveManager>, now: u128) {
    let io = Arc::clone(&lock(saves).mirror_io);
    let _io = lock(&io);
    sync_mirror_holding_io(saves, now);
}

fn sync_mirror_holding_io(saves: &Mutex<SaveManager>, now: u128) {
    let Some(mut job) = lock(saves).begin_mirror_sync(now) else { return };
    let state = job.run();
    lock(saves).commit_mirror_sync(job, state);
}

/// Sets (or clears) the extra backup folder and immediately syncs existing backups into it.
pub fn set_mirror_dir(saves: &Mutex<SaveManager>, raw: Option<&str>) -> Result<(), SaveError> {
    set_mirror_dir_at(saves, raw, now_nanos())
}

fn set_mirror_dir_at(saves: &Mutex<SaveManager>, raw: Option<&str>, now: u128) -> Result<(), SaveError> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return lock(saves).set_mirror(None);
    };
    let (custom_dir, backup_dir) = {
        let m = lock(saves);
        (m.custom_dir.clone(), m.backup_dir.clone())
    };
    let chosen = choose_mirror_dir(Path::new(raw), &custom_dir, &backup_dir)?;
    lock(saves).set_mirror(Some(chosen))?;
    sync_mirror_at(saves, now);
    Ok(())
}

pub fn restore_backup(saves: &Mutex<SaveManager>, id: &str) -> Result<SaveBackupEntry, SaveError> {
    restore_backup_at(saves, id, now_nanos())
}

/// Prefers the local copy. Only without an intact one is the mirror folder used.
fn restore_backup_at(saves: &Mutex<SaveManager>, id: &str, now: u128) -> Result<SaveBackupEntry, SaveError> {
    if !is_safe_backup_id(id) {
        return Err(SaveError::InvalidId);
    }
    let (local, problem) = {
        let mut m = lock(saves);
        m.reload_local();
        match m.local.iter().find(|e| e.id == id).cloned() {
            None => (None, SaveError::NotFound),
            Some(e) => match load_snapshot(&m.backup_dir, &e) {
                Ok(files) => return m.restore_loaded(e, files, now),
                Err(problem) => (Some(e), problem),
            },
        }
    };
    match load_from_mirror(saves, id, local, now) {
        Ok((entry, files)) => lock(saves).restore_loaded(entry, files, now),
        Err(SaveError::NotFound) => Err(problem),
        Err(e) => Err(e),
    }
}

/// `local` is the local index entry whose own snapshot turned out to be damaged.
fn load_from_mirror(
    saves: &Mutex<SaveManager>,
    id: &str,
    local: Option<SaveBackupEntry>,
    now: u128,
) -> Result<(SaveBackupEntry, Vec<SetFile>), SaveError> {
    let io = Arc::clone(&lock(saves).mirror_io);
    let _io = lock(&io);
    let load = || {
        let (folder, listed) = {
            let m = lock(saves);
            (m.mirror_folder(), m.mirror.iter().find(|e| e.id == id).cloned())
        };
        let (Some(mut folder), Some(listed)) = (folder, listed) else { return Err(SaveError::NotFound) };
        let entry = local.clone().unwrap_or(listed);
        let files = load_snapshot(&folder.open()?, &entry)?;
        Ok((entry, files))
    };
    match load() {
        // The list may be outdated.
        Err(SaveError::NotFound) => {
            lock(saves).mirror_due = 0;
            sync_mirror_holding_io(saves, now);
            load()
        }
        result => result,
    }
}

fn choose_mirror_dir(raw: &Path, custom_dir: &Path, backup_dir: &Path) -> Result<(String, FolderId), SaveError> {
    if !raw.is_absolute() {
        return Err(SaveError::UnsafePath);
    }
    let dir = fs::canonicalize(raw).map_err(|_| SaveError::MirrorUnavailable)?;
    let id = FolderId::of(&dir)?;
    if paths_overlap(&dir, custom_dir) || paths_overlap(&dir, backup_dir) {
        return Err(SaveError::MirrorOverlap);
    }
    Ok((dir.to_str().ok_or(SaveError::UnsafePath)?.to_string(), id))
}

struct MirrorFolder {
    dir: PathBuf,
    id: Option<FolderId>,
    custom_dir: PathBuf,
    backup_dir: PathBuf,
}

impl MirrorFolder {
    /// Returns the backup root inside the chosen folder after proving that it still is that folder.
    /// The folder itself is never created: an unmounted `/Volumes/X` must stay absent.
    fn open(&mut self) -> Result<PathBuf, SaveError> {
        let now = FolderId::of(&self.dir)?;
        if self.id.as_ref().is_some_and(|id| !id.is_same_folder(&now)) {
            return Err(SaveError::MirrorUnavailable);
        }
        if paths_overlap(&self.dir, &self.custom_dir) || paths_overlap(&self.dir, &self.backup_dir) {
            return Err(SaveError::MirrorOverlap);
        }
        self.id = Some(now);
        if self.dir.file_name().is_some_and(|n| n == MIRROR_FOLDER) {
            return Ok(self.dir.clone());
        }
        let root = self.dir.join(MIRROR_FOLDER);
        check_store_root(&root)?;
        Ok(root)
    }
}

/// One mirror sync. Runs without any lock on the [`SaveManager`].
struct MirrorSync {
    folder: MirrorFolder,
    gen: u64,
    /// Healthy local backups when the sync started.
    local: Vec<SaveBackupEntry>,
    /// Result: backups whose files are present in the mirror folder.
    entries: Vec<SaveBackupEntry>,
    verified: Verified,
    latest_ids: HashMap<String, String>,
}

impl MirrorSync {
    fn run(&mut self) -> MirrorState {
        let synced = self.folder.open().map(|root| self.sync(&root));
        match synced {
            Ok(Ok(())) => MirrorState::Ok,
            Ok(Err(_)) => MirrorState::WriteFailed,
            Err(SaveError::MirrorOverlap | SaveError::UnsafePath) => MirrorState::Overlap,
            Err(_) => MirrorState::Unavailable,
        }
    }

    fn sync(&mut self, root: &Path) -> Result<(), SaveError> {
        let indexed = load_index(root)?;
        // Usable for restore even if the folder turns out to be read-only.
        self.entries = present_entries(root, indexed.clone());
        ensure_dir_chain(root.parent().unwrap_or(root), MIRROR_FOLDER)?;

        // `pending`: a cloud client may deliver the index before the files of a newer backup.
        let (mut intact, mut pending): (Vec<_>, Vec<_>) =
            indexed.iter().cloned().partition(|e| self.verified.check(root, e));
        let mut missing: Vec<_> =
            self.local.iter().filter(|e| !intact.iter().any(|m| m.id == e.id)).cloned().collect();
        missing.sort_by_key(|e| std::cmp::Reverse(e.order()));
        for e in missing {
            let newer = intact.iter().filter(|m| m.is_healthy() && m.rel_dir == e.rel_dir && m.order() > e.order());
            if newer.count() >= KEEP_HEALTHY {
                continue; // would be pruned again right away
            }
            if !self.verified.check(root, &e) {
                // A damaged local snapshot is never published, nor does it block the healthy ones.
                let Ok(files) = load_snapshot(&self.folder.backup_dir, &e) else { continue };
                write_snapshot(root, &e.id, &files)?;
                if !self.verified.check(root, &e) {
                    return Err(SaveError::Corrupt);
                }
            }
            pending.retain(|p| p.id != e.id);
            intact.push(e);
        }

        // Only verified backups count towards the limit, so an entry that is still on its way can
        // never push out one that exists.
        let (kept, removed) = retain_newest(intact);
        let mut desired = kept.clone();
        desired.extend(pending);
        sort_newest_first(&mut desired);
        if desired != indexed {
            save_index(root, &desired)?;
        }
        for e in removed {
            remove_snapshot(root, &e.id);
        }
        self.entries = present_entries(root, desired);

        let rels: HashSet<&str> = kept.iter().map(|e| e.rel_dir.as_str()).collect();
        for rel in rels {
            let Some(e) = newest_healthy(&kept, rel) else { continue };
            if self.latest_ids.get(rel) == Some(&e.id) && is_real_dir(&root.join("latest").join(rel)) {
                continue;
            }
            update_latest(root, e)?;
            self.latest_ids.insert(rel.to_string(), e.id.clone());
        }
        Ok(())
    }
}

/// Refreshes the human-browsable `latest/<rel_dir>/` copy.
fn update_latest(root: &Path, e: &SaveBackupEntry) -> Result<(), SaveError> {
    let (ordr_root, name) = split_rel(&e.rel_dir);
    let parent = ensure_dir_chain(root, &format!("latest/{}", ordr_root))?;
    recover_interrupted(&parent, ordr_root);
    let dest = parent.join(name);
    if is_real_dir(&dest) {
        if hash_set(&read_set(&dest, &list_set_files(&dest)?)?) == e.hash_hex {
            return Ok(());
        }
    } else if exists(&dest) {
        return Err(SaveError::UnsafePath);
    }
    install_set(&parent, name, &load_snapshot(root, e)?, false, || Ok(()))
}

/// `{ok, message, created}` reply shared by the local HTTP API and the native UI.
pub fn result_json(ok: bool, message: &str, created: usize) -> String {
    format!(r#"{{"ok":{},"message":"{}","created":{}}}"#, ok, escape_json(message), created)
}

pub fn restored_message(entry: &SaveBackupEntry, lang: u8) -> String {
    let done = tr(lang, "✓ 세이브 복구 완료", "✓ Save restored", "✓ セーブを復元しました", "✓ 存档已恢复");
    format!("{} · {}", done, entry.profile_name)
}

// MARK: - Validation

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `<unix_secs>_<hash8>_<seq>`
pub fn is_safe_backup_id(id: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = id.split('_').collect();
    matches!(parts[..], [secs, hash, seq] if digits(secs) && hash.len() == 8 && is_lower_hex(hash) && digits(seq))
}

/// One visible path component. Rejecting a leading dot covers `.`, `..` and our staging folders.
fn is_safe_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.chars().any(|c| c == '/' || c == '\\' || c.is_control())
}

/// `ORDR2`, `ORDR3`, `ORDRS2`...
fn is_ordr_root(name: &str) -> bool {
    name.starts_with("ORDR") && name.len() <= 12 && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Account part of `<root>_<account>`.
fn account_of<'a>(root: &str, dir: &'a str) -> Option<&'a str> {
    dir.strip_prefix(root)?.strip_prefix('_').filter(|s| !s.is_empty())
}

/// Exactly `<root>/<root>_<account>`. Nothing else in `CustomMapData` is ever read or written.
fn is_safe_ordr_rel_path(rel: &str) -> bool {
    match rel.split_once('/') {
        Some((root, dir)) => is_ordr_root(root) && is_safe_component(dir) && account_of(root, dir).is_some(),
        None => false,
    }
}

/// Index of a canonical chunk file name: `0.txt`, `1.txt`, ... without leading zeros or signs.
fn chunk_index(name: &str) -> Option<u32> {
    let digits = name.strip_suffix(".txt")?;
    let canonical = digits.bytes().all(|b| b.is_ascii_digit()) && (digits == "0" || !digits.starts_with('0'));
    digits.parse().ok().filter(|n| canonical && *n < MAX_CHUNKS)
}

/// `true` for files of a save with `chunks` chunks.
fn is_set_member(name: &str, chunks: u32) -> bool {
    name == INDICE || name == ATTRIBUTE || chunk_index(name).is_some_and(|i| i < chunks)
}

/// Only these files are ever backed up, replaced or deleted. Everything else belongs to the user.
fn is_ordr_save_file(name: &str) -> bool {
    is_set_member(name, MAX_CHUNKS)
}

fn split_rel(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// A backup root may be absent, but not a symlink or a file.
fn check_store_root(root: &Path) -> Result<(), SaveError> {
    if exists(root) && !is_real_dir(root) {
        return Err(SaveError::UnsafePath);
    }
    Ok(())
}

/// `root/rel`, provided that `root` and every folder below it exist and none is a symlink.
fn verify_dir_no_symlinks(root: &Path, rel: &str) -> Result<PathBuf, SaveError> {
    let check = |path: &Path| match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(SaveError::UnsafePath),
        Err(_) => Err(SaveError::NotFound),
    };
    let mut path = root.to_path_buf();
    check(&path)?;
    for part in rel.split('/') {
        path.push(part);
        check(&path)?;
    }
    Ok(path)
}

/// Creates `base/rel` one component at a time, refusing to pass through a symlink or a file.
fn ensure_dir_chain(base: &Path, rel: &str) -> Result<PathBuf, SaveError> {
    let mut path = base.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
        if !exists(&path) {
            fs::create_dir(&path)?;
        } else if !is_real_dir(&path) {
            return Err(SaveError::UnsafePath);
        }
    }
    Ok(path)
}

/// Canonicalizes the part of `path` that exists and appends the rest.
fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return p;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolve_path(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Same folder, parent or child. Compared case-insensitively like the default macOS volume.
fn paths_overlap(a: &Path, b: &Path) -> bool {
    let lower = |p: &Path| PathBuf::from(resolve_path(p).to_string_lossy().to_lowercase());
    let (a, b) = (lower(a), lower(b));
    a.starts_with(&b) || b.starts_with(&a)
}

// MARK: - Save-set parsing

/// Extracts the value of a complete `BlzSetAbilityTooltip('AZZZ',"<value>", 0)` call.
pub fn parse_ordr_tooltip_value(text: &str) -> Option<String> {
    fn token(s: &str, c: char) -> Option<&str> {
        s.trim_start().strip_prefix(c)
    }
    let (_, rest) = text.split_once("BlzSetAbilityTooltip")?;
    let (code, rest) = token(token(rest, '(')?, '\'')?.split_once('\'')?;
    if code.len() != 4 || !code.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return None;
    }
    let (value, rest) = token(token(rest, ',')?, '"')?.split_once('"')?;
    token(token(token(rest, ',')?, '0')?, ')')?;
    Some(value.to_string())
}

fn profile_name_for(rel: &str) -> String {
    let (root, dir) = split_rel(rel);
    account_of(root, dir).unwrap_or(dir).to_string()
}

fn evaluate(rel: &str, files: &[SetFile]) -> SaveProfileStatus {
    evaluate_set(rel, files, true)
}

/// Structural check of a backup. Timestamps are ignored: cloud folders rewrite them.
fn is_valid_set(rel: &str, files: &[SetFile]) -> bool {
    evaluate_set(rel, files, false).complete
}

fn evaluate_set(rel: &str, files: &[SetFile], check_times: bool) -> SaveProfileStatus {
    let by_name: HashMap<&str, &SetFile> = files.iter().map(|f| (f.name.as_str(), f)).collect();
    let find = |name: &str| by_name.get(name).copied();
    // The map's own loader rejects any file without this tooltip call.
    let value = |f: &SetFile| {
        let ok = f.bytes.len() <= MAX_CHUNK_BYTES && !f.bytes.contains(&0);
        ok.then(|| parse_ordr_tooltip_value(&String::from_utf8_lossy(&f.bytes))).flatten()
    };
    let expected_chunks = find(INDICE)
        .and_then(value)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| (1..=MAX_CHUNKS).contains(n));
    // `I2S(StringHash(...))`
    let attribute = find(ATTRIBUTE).filter(|f| value(f).is_some_and(|v| v.trim().parse::<i32>().is_ok()));
    let chunks: Vec<&SetFile> = (0..expected_chunks.unwrap_or(0))
        .filter_map(|i| find(&format!("{}.txt", i)))
        .filter(|f| value(f).is_some_and(|v| !v.is_empty()))
        .collect();
    // The checksum is written last, right after the chunks. If a chunk is clearly newer, the game
    // died while overwriting an older save: all files exist, but they belong to different saves.
    let torn = check_times
        && attribute.is_some_and(|a| {
            let settled = a.mtime.saturating_add(SETTLE_NANOS);
            chunks.iter().copied().chain(find(INDICE)).any(|f| f.mtime > settled)
        });
    let complete = attribute.is_some() && expected_chunks == Some(chunks.len() as u32) && !torn;
    // A complete save is described without leftover chunks of an older, longer one.
    let limit = expected_chunks.filter(|_| complete).unwrap_or(MAX_CHUNKS);
    let members: Vec<&SetFile> = files.iter().filter(|f| is_set_member(&f.name, limit)).collect();
    let latest = files.iter().map(|f| f.mtime).max().unwrap_or(0);
    let latest_mtime_unix = (latest / NANOS) as u64;
    SaveProfileStatus {
        profile_name: profile_name_for(rel),
        rel_dir: rel.to_string(),
        expected_chunks,
        present_chunks: chunks.len() as u32,
        has_indice: find(INDICE).is_some(),
        has_attribute: attribute.is_some(),
        complete,
        file_count: members.len(),
        total_bytes: members.iter().map(|f| f.bytes.len() as u64).sum(),
        latest_mtime_unix,
        latest_mtime_iso: format_iso_utc(latest_mtime_unix),
        set_hash_hex: hash_set(members),
        settling: false,
    }
}

fn unreadable_status(rel: &str, stats: &[FileStat]) -> SaveProfileStatus {
    let latest_mtime_unix = (newest_mtime(stats) / NANOS) as u64;
    SaveProfileStatus {
        file_count: stats.len(),
        total_bytes: stats.iter().map(|f| f.len).sum(),
        latest_mtime_unix,
        latest_mtime_iso: format_iso_utc(latest_mtime_unix),
        ..evaluate(rel, &[])
    }
}

/// FNV-1a 64 over every file's name, length and bytes. `files` is sorted by name.
fn hash_set<'a>(files: impl IntoIterator<Item = &'a SetFile>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for f in files {
        feed(f.name.as_bytes());
        feed(&[0]);
        feed(&(f.bytes.len() as u64).to_le_bytes());
        feed(&f.bytes);
    }
    format!("{:016x}", h)
}

// MARK: - Filesystem helpers

fn now_nanos() -> u128 {
    to_nanos(SystemTime::now())
}

fn to_nanos(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

fn from_nanos(n: u128) -> SystemTime {
    UNIX_EPOCH + Duration::new((n / NANOS) as u64, (n % NANOS) as u32)
}

/// A timestamp far in the future is a clock problem, not a write in progress.
fn is_settling(mtime: u128, now: u128) -> bool {
    now.abs_diff(mtime) < SETTLE_NANOS
}

fn newest_mtime(stats: &[FileStat]) -> u128 {
    stats.iter().map(|f| f.mtime).max().unwrap_or(0)
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn volume_uuid(path: &Path) -> Option<String> {
    let path = c_path(path).ok()?;
    let mut attrs = AttrList {
        bitmap_count: 5,
        reserved: 0,
        common: 0,
        volume: ATTR_VOL_INFO | ATTR_VOL_UUID,
        dir: 0,
        file: 0,
        fork: 0,
    };
    let mut buf = [0u8; 20]; // u32 length + UUID
    let rc = unsafe { getattrlist(path.as_ptr(), &mut attrs, buf.as_mut_ptr().cast(), buf.len(), FSOPT_NOFOLLOW) };
    let (len, uuid) = buf.split_at(4);
    if rc != 0 || len != 20u32.to_ne_bytes() || uuid.iter().all(|b| *b == 0) {
        return None;
    }
    Some(uuid.iter().map(|b| format!("{:02x}", b)).collect())
}

/// Makes renames in `dir` durable. Best effort: not every external volume supports it.
fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

/// Every regular ORDR save file directly in `dir`, sorted by name. Symlinks are never included.
fn list_set_files(dir: &Path) -> Result<Vec<FileStat>, SaveError> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !is_ordr_save_file(&name) {
            continue;
        }
        let meta = entry.metadata()?; // does not follow symlinks
        if meta.is_file() {
            out.push(FileStat {
                name,
                len: meta.len(),
                mtime: meta.modified().map(to_nanos)?,
                ino: meta.ino(),
                ctime: meta.ctime().wrapping_mul(NANOS as i64).wrapping_add(meta.ctime_nsec()),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn read_regular(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "not a regular file or too large");
    let file = OpenOptions::new().read(true).custom_flags(O_NOFOLLOW).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(too_large()); // grew after `metadata()`
    }
    Ok(bytes)
}

fn read_set(dir: &Path, stats: &[FileStat]) -> Result<Vec<SetFile>, SaveError> {
    if stats.iter().map(|f| f.len).sum::<u64>() > MAX_SET_BYTES {
        return Err(SaveError::Corrupt);
    }
    let mut out = Vec::with_capacity(stats.len());
    for f in stats {
        let bytes = read_regular(&dir.join(&f.name), MAX_SET_BYTES)?;
        if bytes.len() as u64 != f.len {
            return Err(SaveError::Busy);
        }
        out.push(SetFile { name: f.name.clone(), bytes, mtime: f.mtime });
    }
    Ok(out)
}

/// Names of the folders directly in `dir`. `file_type()` does not follow symlinks.
fn real_subdirs(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect()
}

fn collect_set_dirs(custom_dir: &Path, out: &mut Vec<(String, Vec<FileStat>)>) {
    for root in real_subdirs(custom_dir).into_iter().filter(|n| is_ordr_root(n)) {
        for dir in real_subdirs(&custom_dir.join(&root)) {
            let rel = format!("{}/{}", root, dir);
            if !is_safe_ordr_rel_path(&rel) {
                continue;
            }
            let Ok(files) = list_set_files(&custom_dir.join(&rel)) else { continue };
            if files.iter().any(|f| f.name == INDICE || f.name == ATTRIBUTE) {
                out.push((rel, files));
            }
        }
    }
}

/// Writes a complete set into a new folder, keeping the original timestamps.
/// `seal` stamps the checksum file as newest, as the game does, because cloud folders may have
/// rewritten the timestamps in download order.
fn write_set_dir(dir: &Path, files: &[SetFile], seal: bool) -> Result<(), SaveError> {
    fs::create_dir(dir)?;
    let newest = files.iter().map(|f| f.mtime).max().unwrap_or(0);
    for f in files {
        let mut out = OpenOptions::new().write(true).create_new(true).open(dir.join(&f.name))?;
        out.write_all(&f.bytes)?;
        let mtime = if seal && f.name == ATTRIBUTE { newest } else { f.mtime };
        let _ = out.set_modified(from_nanos(mtime)); // not supported by every external volume
        out.sync_all()?;
    }
    sync_dir(dir);
    Ok(())
}

/// Stages `files` next to `parent/name` and swaps them in. `ready` has the last word.
fn install_set(
    parent: &Path,
    name: &str,
    files: &[SetFile],
    seal: bool,
    ready: impl FnOnce() -> Result<(), SaveError>,
) -> Result<(), SaveError> {
    // A leftover with user files in it is kept, so its name may be taken.
    let staged = (0..100)
        .map(|n| parent.join(format!("{}{}_{}", TMP_PREFIX, n, name)))
        .find(|p| !exists(p))
        .ok_or_else(|| SaveError::Io("too many leftover restore folders".into()))?;
    let result = write_set_dir(&staged, files, seal)
        .and_then(|_| ready())
        .and_then(|_| replace_dir(&staged, &parent.join(name), &parent.join(format!("{}{}", OLD_PREFIX, name))));
    if result.is_err() {
        let _ = fs::remove_dir_all(&staged); // still the new set: nothing was swapped
    }
    result
}

/// Puts `staged` in the place of `dest`. After an error `staged` still holds the new set.
fn replace_dir(staged: &Path, dest: &Path, old: &Path) -> Result<(), SaveError> {
    if !exists(dest) {
        fs::rename(staged, dest)?;
        sync_dir(dest.parent().unwrap_or(dest));
        return Ok(());
    }
    // One system call: at no moment is there no save at `dest`.
    match swap_dirs(staged, dest) {
        Ok(()) => {
            sync_dir(dest.parent().unwrap_or(dest));
            discard_old(staged, dest);
            Ok(())
        }
        Err(e) if matches!(e.raw_os_error(), Some(ENOTSUP | EINVAL | ENOSYS)) => replace_in_two_steps(staged, dest, old),
        Err(e) => Err(e.into()),
    }
}

fn swap_dirs(a: &Path, b: &Path) -> io::Result<()> {
    let (a, b) = (c_path(a)?, c_path(b)?);
    match unsafe { renamex_np(a.as_ptr(), b.as_ptr(), RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// For volumes without an atomic swap. `recover_interrupted` undoes it if it is cut short.
fn replace_in_two_steps(staged: &Path, dest: &Path, old: &Path) -> Result<(), SaveError> {
    let parent = dest.parent().unwrap_or(dest);
    fs::rename(dest, old)?;
    sync_dir(parent);
    if let Err(e) = fs::rename(staged, dest) {
        fs::rename(old, dest)?;
        sync_dir(parent);
        return Err(e.into());
    }
    sync_dir(parent);
    discard_old(old, dest);
    Ok(())
}

/// Cleans up after an interrupted [`replace_dir`] in `parent`, the folder of ORDR root `root`.
fn recover_interrupted(parent: &Path, root: &str) {
    let names = real_subdirs(parent);
    let is_profile = |name: &str| is_safe_ordr_rel_path(&format!("{}/{}", root, name));
    // Saves that were moved aside go first: they may be the only live copy.
    for name in &names {
        let Some(profile) = name.strip_prefix(OLD_PREFIX).filter(|p| is_profile(p)) else { continue };
        let (old, dest) = (parent.join(name), parent.join(profile));
        if exists(&dest) {
            discard_old(&old, &dest);
        } else if fs::rename(&old, &dest).is_ok() {
            sync_dir(parent);
        }
    }
    for name in &names {
        let Some(rest) = name.strip_prefix(TMP_PREFIX) else { continue };
        // Without a known profile only a folder that holds nothing but save files is deleted.
        let profile = rest.split_once('_').map(|(_, p)| p).filter(|p| is_profile(p)).unwrap_or(rest);
        discard_old(&parent.join(name), &parent.join(profile));
    }
}

/// Deletes a replaced or abandoned set. Everything that is not an ORDR save file (and therefore not
/// in any backup) first moves over to `dest`. If that is impossible, `old` is kept.
fn discard_old(old: &Path, dest: &Path) {
    let Ok(rd) = fs::read_dir(old) else { return };
    let mut extras = Vec::new();
    for entry in rd {
        let Ok(entry) = entry else { return };
        let Ok(kind) = entry.file_type() else { return };
        let name = entry.file_name();
        if !(kind.is_file() && name.to_str().is_some_and(is_ordr_save_file)) {
            extras.push(name);
        }
    }
    if extras.iter().any(|n| exists(&dest.join(n))) {
        return;
    }
    if extras.iter().all(|n| fs::rename(old.join(n), dest.join(n)).is_ok()) {
        if !extras.is_empty() {
            sync_dir(dest);
        }
        let _ = fs::remove_dir_all(old);
    }
}

fn write_atomic(path: &Path, text: &str) -> Result<(), SaveError> {
    let parent = path.parent().ok_or(SaveError::UnsafePath)?;
    check_store_root(parent)?;
    fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{}.{}.{}.tmp", name, std::process::id(), seq));
    let result = (|| {
        let mut f =
            OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(O_NOFOLLOW).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}

fn json_opt_str(s: Option<&str>) -> String {
    s.map(|s| format!("\"{}\"", escape_json(s))).unwrap_or_else(|| "null".into())
}

// MARK: - Snapshot store (same layout locally and in the mirror folder)

/// Existing folder of a snapshot, reached without any symlink.
fn verified_snapshot_dir(root: &Path, id: &str) -> Result<PathBuf, SaveError> {
    verify_dir_no_symlinks(root, &format!("snapshots/{}", id))
}

fn remove_snapshot(root: &Path, id: &str) {
    if let Ok(dir) = verified_snapshot_dir(root, id) {
        let _ = fs::remove_dir_all(dir);
    }
}

fn present_entries(root: &Path, mut entries: Vec<SaveBackupEntry>) -> Vec<SaveBackupEntry> {
    entries.retain(|e| verified_snapshot_dir(root, &e.id).is_ok());
    entries
}

fn newest_healthy<'a>(entries: &'a [SaveBackupEntry], rel: &str) -> Option<&'a SaveBackupEntry> {
    entries.iter().filter(|e| e.is_healthy() && e.rel_dir == rel).max_by_key(|e| e.order())
}

fn sort_newest_first(entries: &mut [SaveBackupEntry]) {
    entries.sort_by(|a, b| b.order().cmp(&a.order()).then_with(|| a.id.cmp(&b.id)));
}

/// Splits entries into (kept, removed), newest first, with separate limits per save folder for
/// healthy backups and pre-restore safety copies.
fn retain_newest(mut entries: Vec<SaveBackupEntry>) -> (Vec<SaveBackupEntry>, Vec<SaveBackupEntry>) {
    sort_newest_first(&mut entries);
    let mut counts: HashMap<(String, bool), usize> = HashMap::new();
    entries.into_iter().partition(|e| {
        let n = counts.entry((e.rel_dir.clone(), e.is_healthy())).or_insert(0);
        *n += 1;
        *n <= if e.is_healthy() { KEEP_HEALTHY } else { KEEP_PRE_RESTORE }
    })
}

/// A damaged index is set aside as `index.json.bak.<time>`. A file that merely cannot be read
/// right now is an error, so it is never replaced by an empty one.
fn load_index(root: &Path) -> Result<Vec<SaveBackupEntry>, SaveError> {
    check_store_root(root)?;
    let path = root.join(INDEX_FILE);
    let bytes = match read_regular(&path, MAX_INDEX_BYTES) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let Some(JsonVal::Arr(items)) = std::str::from_utf8(&bytes).ok().and_then(parse_json) else {
        fs::rename(&path, root.join(format!("{}.bak.{}", INDEX_FILE, now_nanos() / NANOS)))?;
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    let entries = items.iter().filter_map(SaveBackupEntry::from_json);
    Ok(entries.filter(|e| seen.insert(e.id.clone())).collect())
}

fn save_index(root: &Path, entries: &[SaveBackupEntry]) -> Result<(), SaveError> {
    let mut json = String::from("[");
    for (i, e) in entries.iter().enumerate() {
        json.push_str(if i > 0 { ",\n" } else { "\n" });
        e.push_json(&mut json);
    }
    json.push_str("\n]\n");
    if json.len() as u64 > MAX_INDEX_BYTES {
        return Err(SaveError::Io(format!("{} too large", INDEX_FILE))); // could not be read back
    }
    write_atomic(&root.join(INDEX_FILE), &json)
}

/// Writes (or repairs) a snapshot. An existing one is only replaced once the new one is complete.
fn write_snapshot(root: &Path, id: &str, files: &[SetFile]) -> Result<(), SaveError> {
    check_store_root(root)?;
    fs::create_dir_all(root)?;
    let snapshots = ensure_dir_chain(root, "snapshots")?;
    let (tmp, dir) = (snapshots.join(format!("{}.tmp", id)), snapshots.join(id));
    if is_real_dir(&tmp) {
        fs::remove_dir_all(&tmp)?;
    }
    let result = write_set_dir(&tmp, files, false).and_then(|_| {
        if exists(&dir) {
            fs::remove_dir_all(verified_snapshot_dir(root, id)?)?;
        }
        Ok(fs::rename(&tmp, &dir)?)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&tmp);
    }
    sync_dir(&snapshots);
    result
}

/// Reads a snapshot and proves it is byte-for-byte the set that was backed up.
fn load_snapshot(root: &Path, entry: &SaveBackupEntry) -> Result<Vec<SetFile>, SaveError> {
    let dir = verified_snapshot_dir(root, &entry.id)?;
    let files = read_set(&dir, &list_set_files(&dir)?)?;
    if files.is_empty() || hash_set(&files) != entry.hash_hex {
        return Err(SaveError::Corrupt);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const REL: &str = "ORDR2/ORDR2_Player#1234";
    const T0: u128 = 1_766_000_000 * NANOS;
    const MIN: u128 = 60 * NANOS;

    /// Drives the same functions as the app, on a manager that tests can look into directly.
    impl SaveManager {
        fn shared<R>(&mut self, f: impl FnOnce(&Mutex<SaveManager>) -> R) -> R {
            let empty = SaveManager::new(PathBuf::new(), PathBuf::new(), PathBuf::new());
            let shared = Mutex::new(std::mem::replace(self, empty));
            let out = f(&shared);
            *self = shared.into_inner().unwrap();
            out
        }

        fn tick_at(&mut self, now: u128) {
            self.tick_local(now);
            self.shared(|m| sync_mirror_at(m, now));
        }

        fn backup_now_at(&mut self, now: u128) -> BackupReport {
            let report = self.backup_now_local(now);
            self.shared(|m| sync_mirror_at(m, now));
            report
        }

        fn restore_at(&mut self, id: &str, now: u128) -> Result<SaveBackupEntry, SaveError> {
            self.shared(|m| restore_backup_at(m, id, now))
        }

        fn set_mirror_dir_at(&mut self, raw: Option<&str>, now: u128) -> Result<(), SaveError> {
            self.shared(|m| set_mirror_dir_at(m, raw, now))
        }
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn has_hidden(dir: &Path) -> bool {
        fs::read_dir(dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('.'))
    }

    struct Fixture {
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn tooltip(value: &str) -> String {
        format!(
            "function PreloadFiles takes nothing returns nothing\n\n\tcall PreloadStart()\n\tcall Preload( \"\")\n\tcall BlzSetAbilityTooltip('AZZZ',\"{}\", 0)\n\treturn//\" )\n\tcall PreloadEnd( 0.0 )\n\nendfunction\n",
            value
        )
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("ordr_saves_{}_{}_{}", tag, std::process::id(), now_nanos()));
            fs::create_dir_all(root.join("CustomMapData")).unwrap();
            fs::create_dir_all(root.join("cloud")).unwrap();
            Self { root }
        }

        fn manager(&self) -> SaveManager {
            SaveManager::new(self.custom(), self.backups(), self.root.join("app/save_config.json"))
        }

        fn custom(&self) -> PathBuf {
            self.root.join("CustomMapData")
        }

        fn backups(&self) -> PathBuf {
            self.root.join("app/save_backups")
        }

        fn cloud(&self) -> PathBuf {
            self.root.join("cloud")
        }

        fn set_dir(&self) -> PathBuf {
            self.custom().join(REL)
        }

        fn put(&self, name: &str, text: &str, mtime: u128) {
            let path = self.set_dir().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            let f = OpenOptions::new().write(true).open(&path).unwrap();
            f.set_modified(from_nanos(mtime)).unwrap();
        }

        /// Overwrites the set like the map does (extra chunks from an older save stay behind).
        fn save(&self, chunks: u32, tag: &str, mtime: u128) {
            self.put(INDICE, &tooltip(&chunks.to_string()), mtime);
            for i in 0..chunks {
                self.put(&format!("{}.txt", i), &tooltip(&format!("{},{}", tag, i)), mtime);
            }
            self.put(ATTRIBUTE, &tooltip("-1190482211"), mtime);
        }

        fn chunk0(&self) -> String {
            fs::read_to_string(self.set_dir().join("0.txt")).unwrap()
        }
    }

    fn kinds(m: &SaveManager, kind: &str) -> usize {
        m.list_backups().iter().filter(|b| b.kind == kind).count()
    }

    #[test]
    fn parses_real_ordr_set_as_complete() {
        assert_eq!(parse_ordr_tooltip_value(&tooltip("17")).as_deref(), Some("17"));
        assert_eq!(parse_ordr_tooltip_value("call BlzSetAbilityTooltip( 'A0B1' , \"-5\", 0)").as_deref(), Some("-5"));
        for bad in ["", "Preload(\"17\")", "BlzSetAbilityTooltip('AZZZ',\"17", "BlzSetAbilityTooltip('AZ',\"1\", 0)"] {
            assert!(parse_ordr_tooltip_value(bad).is_none(), "{}", bad);
        }

        let f = Fixture::new("parse");
        f.save(17, "a", T0);
        let mut m = f.manager();
        m.scan(T0 + MIN);
        assert_eq!(m.profiles.len(), 1);
        let p = &m.profiles[0];
        assert_eq!((p.profile_name.as_str(), p.rel_dir.as_str()), ("Player#1234", REL));
        assert_eq!((p.expected_chunks, p.present_chunks, p.file_count), (Some(17), 17, 19));
        assert!(p.complete && p.has_indice && p.has_attribute && !p.settling);

        // Absurd chunk counts are never treated as a valid save.
        for n in ["0", "2001", "abc"] {
            f.put(INDICE, &tooltip(n), T0);
            m.scan(T0 + MIN);
            assert!(m.profiles[0].expected_chunks.is_none() && !m.profiles[0].complete, "{}", n);
        }

        // A missing CustomMapData folder is simply "no saves yet".
        let mut none = SaveManager::new(f.root.join("absent"), f.backups(), f.root.join("c.json"));
        none.tick_at(T0);
        assert!(none.profiles.is_empty() && !none.has_incomplete_warning() && none.last_error.is_none());
    }

    #[test]
    fn incomplete_or_torn_set_warns_and_keeps_healthy_backup() {
        let f = Fixture::new("incomplete");
        f.save(4, "good", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        assert_eq!(m.list_backups().len(), 1);

        for broken in ["2.txt", ATTRIBUTE] {
            fs::remove_file(f.set_dir().join(broken)).unwrap();
            m.tick_at(T0 + 2 * MIN);
            assert!(!m.profiles[0].complete && m.has_incomplete_warning(), "{}", broken);
            assert_eq!(m.list_backups().len(), 1);
            assert_eq!(m.backup_now_at(T0 + 2 * MIN).incomplete, 1);
            assert!(m.summary_line(1).1);
            f.save(4, "good", T0);
        }

        // Empty and truncated chunks do not count as present.
        for text in ["", "function PreloadFiles takes nothing"] {
            f.put("1.txt", text, T0);
            m.tick_at(T0 + 2 * MIN);
            assert_eq!((m.profiles[0].present_chunks, m.profiles[0].complete), (3, false));
        }

        // Crash while overwriting: every file exists, but the checksum is from the older save.
        f.save(4, "good", T0);
        f.put(INDICE, &tooltip("4"), T0 + 10 * MIN);
        f.put("0.txt", &tooltip("new,0"), T0 + 10 * MIN);
        m.tick_at(T0 + 11 * MIN);
        assert_eq!(m.profiles[0].present_chunks, 4);
        assert!(m.has_incomplete_warning());
        assert_eq!(m.list_backups().len(), 1);

        // One click brings the healthy save back and keeps the damaged one as a safety copy.
        let id = m.list_backups()[0].id.clone();
        m.restore_at(&id, T0 + 12 * MIN).unwrap();
        assert!(f.chunk0().contains("good,0") && !m.has_incomplete_warning());
        assert_eq!(kinds(&m, KIND_PRE_RESTORE), 1);
    }

    #[test]
    fn settling_set_is_skipped_until_quiet() {
        let f = Fixture::new("settle");
        f.save(3, "a", T0);
        let mut m = f.manager();
        m.tick_at(T0 + NANOS);
        assert!(m.profiles[0].settling && m.list_backups().is_empty() && !m.has_incomplete_warning());
        assert_eq!(m.backup_now_at(T0 + NANOS).settling, 1);
        m.tick_at(T0 + 3 * NANOS);
        assert!(!m.profiles[0].settling);
        assert_eq!(m.list_backups().len(), 1);

        // Restoring while the game may be writing is refused.
        f.save(3, "b", T0 + MIN);
        let id = m.list_backups()[0].id.clone();
        assert_eq!(m.restore_at(&id, T0 + MIN + NANOS), Err(SaveError::Busy));
        assert!(f.chunk0().contains("b,0"));
    }

    #[test]
    fn unchanged_content_is_backed_up_once() {
        let f = Fixture::new("dedup");
        f.save(3, "a", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        m.tick_at(T0 + 2 * MIN);
        f.save(3, "a", T0 + 3 * MIN); // same bytes, new timestamps
        m.tick_at(T0 + 4 * MIN);
        let report = m.backup_now_at(T0 + 5 * MIN);
        assert_eq!((report.created, report.up_to_date, report.ok()), (0, 1, true));
        assert_eq!(f.manager().backup_now_at(T0 + 6 * MIN).created, 0); // survives a relaunch
        assert_eq!(m.list_backups().len(), 1);

        // Backups deleted in Finder are noticed and made again.
        fs::remove_dir_all(f.backups().join("snapshots")).unwrap();
        m.tick_at(T0 + 7 * MIN);
        assert_eq!(m.list_backups().len(), 1);

        // Auto-backup off: nothing until asked.
        m.set_auto_backup(false).unwrap();
        f.save(3, "b", T0 + 8 * MIN);
        m.tick_at(T0 + 9 * MIN);
        assert_eq!(m.list_backups().len(), 1);
        assert_eq!(m.backup_now_at(T0 + 9 * MIN).created, 1);
        assert!(!f.manager().config.auto_backup);
    }

    #[test]
    fn retention_keeps_ten_healthy_and_three_pre_restore() {
        let f = Fixture::new("retention");
        let mut m = f.manager();
        for i in 0..13u128 {
            f.save(2, &format!("v{}", i), T0 + i * MIN);
            m.tick_at(T0 + i * MIN + 10 * NANOS);
        }
        assert_eq!(kinds(&m, KIND_AUTO), KEEP_HEALTHY);
        let oldest = m.list_backups().last().unwrap().clone();
        assert_eq!(oldest.backed_up_unix, ((T0 + 3 * MIN) / NANOS) as u64 + 10);

        let mut now = T0 + 60 * MIN;
        for i in 0..5 {
            f.save(2, &format!("live{}", i), now);
            m.restore_at(&oldest.id, now + MIN).unwrap();
            now += 2 * MIN;
        }
        assert_eq!((kinds(&m, KIND_AUTO), kinds(&m, KIND_PRE_RESTORE)), (KEEP_HEALTHY, KEEP_PRE_RESTORE));
        assert_eq!(fs::read_dir(f.backups().join("snapshots")).unwrap().count(), 13);

        // Restoring the oldest safety copy still works although making a new one prunes it.
        let pre = m.list_backups().into_iter().filter(|b| b.kind == KIND_PRE_RESTORE).last().unwrap();
        m.restore_at(&pre.id, now).unwrap();
        assert!(f.chunk0().contains("live2,0"));

        // A clock that jumps back must not make the newest save the first one to be pruned.
        f.save(2, "clock", T0 - 100 * MIN);
        m.tick_at(T0 - 50 * MIN);
        assert!(m.is_backed_up(&m.profiles[0].clone()));
    }

    #[test]
    fn mirror_gets_snapshots_index_and_latest_and_degrades_gracefully() {
        let f = Fixture::new("mirror");
        f.save(3, "a", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        // Choosing a folder later syncs the backups that already exist.
        m.set_mirror_dir_at(Some(f.cloud().to_str().unwrap()), T0 + MIN).unwrap();
        let root = f.cloud().join(MIRROR_FOLDER);
        let first = m.list_backups()[0].clone();
        assert_eq!((m.mirror_state, first.source), (MirrorState::Ok, "both"));
        assert!(root.join("snapshots").join(&first.id).join(ATTRIBUTE).is_file());
        assert_eq!(load_index(&root).unwrap().len(), 1);
        let latest = root.join("latest").join(REL);
        assert!(fs::read_to_string(latest.join("0.txt")).unwrap().contains("a,0"));

        f.save(2, "b", T0 + 2 * MIN);
        fs::remove_file(f.set_dir().join("2.txt")).unwrap();
        m.tick_at(T0 + 3 * MIN);
        assert!(fs::read_to_string(latest.join("0.txt")).unwrap().contains("b,0"));
        assert!(!latest.join("2.txt").exists());

        // Drive disconnected: the local backup still succeeds and the folder is not recreated.
        let away = f.root.join("unplugged");
        fs::rename(f.cloud(), &away).unwrap();
        f.save(2, "c", T0 + 4 * MIN);
        m.tick_at(T0 + 5 * MIN);
        assert_eq!((m.local.len(), m.mirror_state), (3, MirrorState::Unavailable));
        assert!(m.last_error.is_none() && m.summary_line(0).1 && !f.cloud().exists());

        // Reconnected: catches up on its own.
        fs::rename(&away, f.cloud()).unwrap();
        m.tick_at(T0 + 6 * MIN);
        assert_eq!(m.mirror_state, MirrorState::Ok);
        assert_eq!(load_index(&root).unwrap().len(), 3);
        assert!(fs::read_to_string(latest.join("0.txt")).unwrap().contains("c,0"));

        // Picking the backup folder itself does not nest a second one, and clearing works.
        m.set_mirror_dir_at(Some(root.to_str().unwrap()), T0 + 7 * MIN).unwrap();
        assert!(!root.join(MIRROR_FOLDER).exists() && m.list_backups().iter().all(|b| b.source == "both"));
        m.set_mirror_dir_at(None, T0 + 7 * MIN).unwrap();
        assert!(m.list_backups().iter().all(|b| b.source == "local"));
    }

    #[test]
    fn new_mac_restores_from_mirror_only() {
        let a = Fixture::new("mac_a");
        a.save(5, "cloud", T0);
        let mut m = a.manager();
        m.set_mirror_dir_at(Some(a.cloud().to_str().unwrap()), T0).unwrap();
        m.tick_at(T0 + MIN);

        let b = Fixture::new("mac_b");
        fs::remove_dir_all(b.custom()).unwrap(); // Warcraft III never saved anything here
        let mut n = b.manager();
        n.set_mirror_dir_at(Some(a.cloud().to_str().unwrap()), T0 + MIN).unwrap();
        let list = n.list_backups();
        assert_eq!((list.len(), list[0].source), (1, "mirror"));

        // A half-synced snapshot is refused and nothing is written.
        let chunk = a.cloud().join(MIRROR_FOLDER).join("snapshots").join(&list[0].id).join("3.txt");
        let bytes = fs::read(&chunk).unwrap();
        fs::write(&chunk, b"partial").unwrap();
        assert_eq!(n.restore_at(&list[0].id, T0 + MIN), Err(SaveError::Corrupt));
        assert!(!b.set_dir().exists());

        // Download order scrambled the timestamps: the restored set must still be healthy.
        fs::write(&chunk, bytes).unwrap();
        n.restore_at(&list[0].id, T0 + MIN).unwrap();
        for name in [INDICE, "0.txt", "4.txt", ATTRIBUTE] {
            assert_eq!(fs::read(a.set_dir().join(name)).unwrap(), fs::read(b.set_dir().join(name)).unwrap());
        }
        assert!(n.profiles[0].complete);
    }

    #[test]
    fn restore_replaces_whole_set_after_safety_backup() {
        let f = Fixture::new("restore");
        f.save(15, "old", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let id = m.list_backups()[0].id.clone();

        f.save(21, "new", T0 + 2 * MIN);
        f.put("notes.md", "mine", T0);
        fs::create_dir_all(f.set_dir().join("sub")).unwrap();
        m.restore_at(&id, T0 + 3 * MIN).unwrap();

        assert!(f.chunk0().contains("old,0"));
        assert!(!f.set_dir().join("20.txt").exists() && !f.set_dir().join("15.txt").exists());
        assert!(m.profiles[0].complete);
        // Files no backup contains are carried over instead of being deleted.
        assert!(f.set_dir().join("notes.md").is_file() && f.set_dir().join("sub").is_dir());
        assert!(!has_hidden(f.set_dir().parent().unwrap()));

        // The replaced save can itself be restored.
        let pre = m.list_backups().into_iter().find(|b| b.kind == KIND_PRE_RESTORE).unwrap();
        assert_eq!(pre.file_count, 23);
        m.restore_at(&pre.id, T0 + 4 * MIN).unwrap();
        assert!(f.chunk0().contains("new,0") && f.set_dir().join("20.txt").exists());

        // If the safety backup cannot be made, the current save stays untouched.
        let safety_copies = kinds(&m, KIND_PRE_RESTORE);
        chmod(&f.backups(), 0o500);
        let refused = m.restore_at(&id, T0 + 5 * MIN);
        chmod(&f.backups(), 0o700);
        assert!(matches!(refused, Err(SaveError::Io(_))), "{:?}", refused);
        assert!(f.chunk0().contains("new,0") && f.set_dir().join("20.txt").exists());
        assert!(!has_hidden(f.set_dir().parent().unwrap()));
        m.tick_at(T0 + 5 * MIN);
        assert_eq!(kinds(&m, KIND_PRE_RESTORE), safety_copies);
        assert!(m.restore_at(&id, T0 + 6 * MIN).is_ok() && f.chunk0().contains("old,0"));
    }

    #[test]
    fn failed_or_two_step_replacement_never_loses_the_live_save() {
        let f = Fixture::new("swap");
        let (dest, old, staged) = (f.root.join("d"), f.root.join("o"), f.root.join("s"));
        let make = |dir: &Path, text: &str| {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("0.txt"), text).unwrap();
        };
        make(&dest, "live");
        fs::write(dest.join("notes.txt"), "mine").unwrap();
        // Nothing staged: both ways fail and leave the live save where it is.
        assert!(replace_dir(&staged, &dest, &old).is_err());
        assert!(replace_in_two_steps(&staged, &dest, &old).is_err());
        assert_eq!(fs::read_to_string(dest.join("0.txt")).unwrap(), "live");
        assert!(!old.exists());

        // The local volume really has the atomic swap, so the fallback is not what is tested here.
        make(&staged, "swapped");
        swap_dirs(&staged, &dest).unwrap();
        assert_eq!(fs::read_to_string(dest.join("0.txt")).unwrap(), "swapped");
        swap_dirs(&staged, &dest).unwrap();
        fs::remove_dir_all(&staged).unwrap();

        // Both ways install the new set and carry the user's file over.
        for (text, replace) in [("a", replace_dir as fn(&Path, &Path, &Path) -> _), ("b", replace_in_two_steps)] {
            make(&staged, text);
            replace(&staged, &dest, &old).unwrap();
            assert_eq!(fs::read_to_string(dest.join("0.txt")).unwrap(), text);
            assert_eq!(fs::read_to_string(dest.join("notes.txt")).unwrap(), "mine");
            assert!(!old.exists() && !staged.exists());
        }

        // A user file that cannot be moved keeps the whole old folder.
        make(&old, "old");
        fs::write(old.join("notes.txt"), "other").unwrap();
        discard_old(&old, &dest);
        assert!(old.join("0.txt").exists() && old.join("notes.txt").exists());
        assert_eq!(fs::read_to_string(dest.join("notes.txt")).unwrap(), "mine");
    }

    #[test]
    fn interrupted_restore_is_recovered_by_the_next_scan() {
        let f = Fixture::new("recover");
        f.save(3, "live", T0);
        f.put("notes.txt", "mine", T0);
        let parent = f.set_dir().parent().unwrap().to_path_buf();
        let name = REL.split('/').nth(1).unwrap();
        let old = parent.join(format!("{}{}", OLD_PREFIX, name));
        let tmp = parent.join(format!("{}0_{}", TMP_PREFIX, name));

        // Two-step rename cut short: the save only exists under its recovery name.
        fs::rename(f.set_dir(), &old).unwrap();
        fs::create_dir(&tmp).unwrap();
        fs::write(tmp.join("0.txt"), "half").unwrap();
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        assert!(f.chunk0().contains("live,0") && f.set_dir().join("notes.txt").is_file());
        assert!(m.profiles[0].complete && !has_hidden(&parent));

        // Cut short after the swap: the replaced save still holds the user's files.
        for leftover in [&old, &tmp] {
            fs::create_dir(leftover).unwrap();
            fs::write(leftover.join("0.txt"), "replaced").unwrap();
            fs::rename(f.set_dir().join("notes.txt"), leftover.join("notes.txt")).unwrap();
            m.tick_at(T0 + 2 * MIN);
            assert!(f.chunk0().contains("live,0") && f.set_dir().join("notes.txt").is_file());
            assert!(!has_hidden(&parent));
        }

        // A leftover of unknown origin goes only if it holds nothing but save files.
        let (junk, kept) = (parent.join(".ordr_restore_tmp_x"), parent.join(".ordr_restore_tmp_y"));
        fs::create_dir(&junk).unwrap();
        fs::write(junk.join("0.txt"), "junk").unwrap();
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("diary.txt"), "mine").unwrap();
        m.tick_at(T0 + 3 * MIN);
        assert!(!junk.exists() && kept.join("diary.txt").is_file());
    }

    #[test]
    fn unrelated_files_are_neither_save_members_nor_deleted() {
        for ok in [INDICE, ATTRIBUTE, "0.txt", "10.txt", "1999.txt"] {
            assert!(is_ordr_save_file(ok), "{}", ok);
        }
        for bad in ["notes.txt", "recovery.txt", "01.txt", "00.txt", "+1.txt", "-1.txt", "2000.txt", ".txt", "1.TXT", "1.txt.bak", "٣.txt", "1", "99999999999.txt"] {
            assert!(!is_ordr_save_file(bad), "{}", bad);
        }
        let f = Fixture::new("unrelated");
        f.save(3, "old", T0);
        let extras = ["notes.txt", "recovery.txt", "01.txt", "9999.txt"];
        for name in extras {
            f.put(name, name, T0);
        }
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let entry = m.list_backups()[0].clone();
        assert_eq!((entry.file_count, m.profiles[0].file_count), (5, 5));
        assert!(!snapshot_file(&f.backups(), &entry, "notes.txt").exists());

        f.save(3, "new", T0 + 2 * MIN);
        m.restore_at(&entry.id, T0 + 3 * MIN).unwrap();
        assert!(f.chunk0().contains("old,0"));
        for name in extras {
            assert_eq!(fs::read_to_string(f.set_dir().join(name)).unwrap(), name);
        }
    }

    fn snapshot_file(root: &Path, e: &SaveBackupEntry, name: &str) -> PathBuf {
        root.join("snapshots").join(&e.id).join(name)
    }

    #[test]
    fn leftover_chunks_of_a_longer_save_are_not_backed_up() {
        let f = Fixture::new("stale");
        f.save(21, "long", T0);
        f.save(15, "short", T0 + MIN);
        assert!(f.set_dir().join("20.txt").exists());
        let mut m = f.manager();
        m.tick_at(T0 + 2 * MIN);
        let e = m.list_backups()[0].clone();
        assert_eq!((e.file_count, m.profiles[0].file_count), (17, 17));
        assert!(snapshot_file(&f.backups(), &e, "14.txt").exists());
        assert!(!snapshot_file(&f.backups(), &e, "15.txt").exists());

        // They do not make the same save look like a different one either.
        fs::remove_file(f.set_dir().join("20.txt")).unwrap();
        assert_eq!(m.backup_now_at(T0 + 3 * MIN).up_to_date, 1);
        assert_eq!(m.list_backups().len(), 1);
    }

    #[test]
    fn empty_truncated_or_malformed_values_are_incomplete() {
        for bad in [
            "BlzSetAbilityTooltip('AZZZ',\"1\"",
            "BlzSetAbilityTooltip('AZZZ',\"1\",",
            "BlzSetAbilityTooltip('AZZZ',\"1\", 0",
            "BlzSetAbilityTooltip('AZZZ',\"1\", 1)",
            "BlzSetAbilityTooltip('AZZZ',\"1\", 00)",
            "BlzSetAbilityTooltip('AZ\tZ',\"1\", 0)",
            "BlzSetAbilityTooltip 'AZZZ',\"1\", 0)",
        ] {
            assert!(parse_ordr_tooltip_value(bad).is_none(), "{}", bad);
        }
        assert_eq!(parse_ordr_tooltip_value("BlzSetAbilityTooltip ( 'AZZZ' ,\n\"\" , 0 )").as_deref(), Some(""));

        let f = Fixture::new("strict");
        let mut m = f.manager();
        let truncated = "call BlzSetAbilityTooltip('AZZZ',\"1\"".to_string();
        for (name, text) in [
            ("1.txt", tooltip("")),
            ("1.txt", truncated.clone()),
            (ATTRIBUTE, truncated),
            (ATTRIBUTE, tooltip("")),
            (ATTRIBUTE, tooltip("abc")),
            (ATTRIBUTE, tooltip("2147483648")),
            (ATTRIBUTE, tooltip("1.5")),
        ] {
            f.save(3, "x", T0);
            f.put(name, &text, T0);
            m.tick_at(T0 + MIN);
            assert!(!m.profiles[0].complete && m.list_backups().is_empty(), "{} {}", name, text);
        }
        for value in ["-2147483648", "2147483647"] {
            f.save(3, "x", T0);
            f.put(ATTRIBUTE, &tooltip(value), T0);
            m.scan(T0 + MIN);
            assert!(m.profiles[0].complete, "{}", value);
        }
    }

    #[test]
    fn folders_of_other_maps_are_never_touched() {
        let bad = ["OtherMap/Player", "OtherMap/OtherMap_P", "ORDR2/ORDR3_P", "ORDR2/ORDR2_", "ORDR2/ORDR2", "ORDR2/Player", "ORDR-2/ORDR-2_P", "ORDR123456789/ORDR123456789_P"];
        for rel in bad {
            assert!(!is_safe_ordr_rel_path(rel), "{}", rel);
        }
        for rel in ["ORDR3/ORDR3_A", "ORDRS2/ORDRS2_A#1"] {
            assert!(is_safe_ordr_rel_path(rel), "{}", rel);
        }
        assert_eq!(profile_name_for("ORDRS2/ORDRS2_A#1"), "A#1");

        let f = Fixture::new("foreign");
        f.save(2, "a", T0);
        let other = f.custom().join("OtherMap/Player");
        fs::create_dir_all(&other).unwrap();
        for file in fs::read_dir(f.set_dir()).unwrap().flatten() {
            fs::copy(file.path(), other.join(file.file_name())).unwrap();
        }
        let mut m = f.manager();
        m.tick_at(T0 + 1000 * 86_400 * NANOS);
        assert_eq!(m.profiles.iter().map(|p| p.rel_dir.as_str()).collect::<Vec<_>>(), [REL]);

        // An index entry that points elsewhere is not even listed.
        let index = f.backups().join(INDEX_FILE);
        let text = fs::read_to_string(&index).unwrap();
        for rel in bad {
            fs::write(&index, text.replace(REL, rel)).unwrap();
            assert!(load_index(&f.backups()).unwrap().is_empty(), "{}", rel);
        }
        // Nor is one whose ID does not belong to it, or a "healthy" one marked as damaged.
        let e = m.list_backups()[0].clone();
        let other_hash = if e.hash_hex.starts_with('0') { "1" } else { "0" };
        for (from, to) in [
            (format!("\"backedUpUnix\":{}", e.backed_up_unix), "\"backedUpUnix\":5".to_string()),
            (format!("\"hash\":\"{}", &e.hash_hex[..1]), format!("\"hash\":\"{}", other_hash)),
            ("\"complete\":true".into(), "\"complete\":false".into()),
        ] {
            assert!(text.contains(&from));
            fs::write(&index, text.replace(&from, &to)).unwrap();
            assert!(load_index(&f.backups()).unwrap().is_empty(), "{}", to);
        }

        // Last line of defence: the restore itself checks the path and the contents.
        fs::write(&index, &text).unwrap();
        let files = load_snapshot(&f.backups(), &e).unwrap();
        let foreign = SaveBackupEntry { rel_dir: "OtherMap/Player".into(), ..e.clone() };
        let now = T0 + 2000 * 86_400 * NANOS;
        assert_eq!(m.restore_loaded(foreign, files.clone(), now), Err(SaveError::UnsafePath));
        let half: Vec<SetFile> = files.into_iter().filter(|f| f.name != "1.txt").collect();
        let half_entry = SaveBackupEntry { hash_hex: hash_set(&half), ..e };
        assert_eq!(m.restore_loaded(half_entry, half, now), Err(SaveError::Corrupt));
        assert!(f.set_dir().join("1.txt").exists());
    }

    #[test]
    fn restoring_a_damaged_safety_copy_does_not_make_it_healthy() {
        let f = Fixture::new("torn");
        f.save(4, "good", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let good = m.list_backups()[0].id.clone();

        // The game died while overwriting: all files are there, but from two different saves.
        f.put("0.txt", &tooltip("new,0"), T0 + 10 * MIN);
        m.restore_at(&good, T0 + 12 * MIN).unwrap();
        assert!(m.profiles[0].complete);
        let pre = m.list_backups().into_iter().find(|b| b.kind == KIND_PRE_RESTORE).unwrap();
        assert!(!pre.complete);

        m.restore_at(&pre.id, T0 + 14 * MIN).unwrap();
        assert!(f.chunk0().contains("new,0"));
        assert!(!m.profiles[0].complete && m.has_incomplete_warning());
        let healthy = m.list_backups().iter().filter(|b| b.is_healthy()).count();
        m.tick_at(T0 + 15 * MIN);
        assert_eq!(m.list_backups().iter().filter(|b| b.is_healthy()).count(), healthy);
    }

    #[test]
    fn selected_backup_survives_a_restore_that_fails_after_the_safety_copy() {
        let f = Fixture::new("pinned");
        f.save(2, "base", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let base = m.list_backups()[0].id.clone();
        for i in 1..=3u128 {
            f.save(2, &format!("live{}", i), T0 + i * 10 * MIN);
            m.restore_at(&base, T0 + (i * 10 + 1) * MIN).unwrap();
        }
        // The oldest safety copy is the next one to be pruned.
        let pinned = m.list_backups().into_iter().filter(|b| b.kind == KIND_PRE_RESTORE).last().unwrap();
        f.save(2, "live4", T0 + 50 * MIN);
        let parent = f.set_dir().parent().unwrap().to_path_buf();
        chmod(&parent, 0o500); // staging fails
        let refused = m.restore_at(&pinned.id, T0 + 51 * MIN);
        chmod(&parent, 0o700);
        assert!(matches!(refused, Err(SaveError::Io(_))), "{:?}", refused);
        assert!(f.chunk0().contains("live4,0"));
        assert_eq!(kinds(&m, KIND_PRE_RESTORE), 4);
        assert!(load_snapshot(&f.backups(), &pinned).is_ok());

        m.restore_at(&pinned.id, T0 + 52 * MIN).unwrap();
        assert!(f.chunk0().contains("live1,0"));
        assert_eq!(kinds(&m, KIND_PRE_RESTORE), KEEP_PRE_RESTORE);
    }

    #[test]
    fn same_size_same_time_overwrite_is_noticed() {
        let f = Fixture::new("ctime");
        f.save(2, "aaaa", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        f.save(2, "bbbb", T0); // same lengths and timestamps
        m.tick_at(T0 + 2 * MIN);
        assert_eq!(m.list_backups().len(), 2);
    }

    #[test]
    fn damaged_local_snapshot_is_backed_up_again() {
        let f = Fixture::new("rebackup");
        f.save(2, "a", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let first = m.list_backups()[0].clone();
        fs::remove_file(snapshot_file(&f.backups(), &first, "1.txt")).unwrap();
        m.tick_at(T0 + 2 * MIN);
        assert_eq!(m.list_backups().len(), 2);
        assert!(load_snapshot(&f.backups(), &m.list_backups()[0]).is_ok());
        m.tick_at(T0 + 3 * MIN);
        assert_eq!(m.list_backups().len(), 2);
    }

    /// A mirror folder filled by "another Mac" with `n` backups. Returns its manager as well.
    fn filled_mirror(tag: &str, n: u128) -> (Fixture, SaveManager, PathBuf) {
        let a = Fixture::new(tag);
        let mut m = a.manager();
        m.set_mirror_dir_at(Some(a.cloud().to_str().unwrap()), T0).unwrap();
        for i in 0..n {
            a.save(2, &format!("a{}", i), T0 + i * MIN);
            m.tick_at(T0 + i * MIN + 30 * NANOS);
        }
        let root = a.cloud().join(MIRROR_FOLDER);
        assert_eq!(m.mirror_state, MirrorState::Ok);
        (a, m, root)
    }

    #[test]
    fn index_that_arrives_before_its_files_deletes_nothing() {
        let (a, mut m, root) = filled_mirror("index_first", KEEP_HEALTHY as u128);
        let before = load_index(&root).unwrap();
        assert_eq!(before.len(), KEEP_HEALTHY);

        // Another Mac's index lists ten newer backups, but none of their files are here yet.
        let mut index = before.clone();
        for i in 0..KEEP_HEALTHY as u64 {
            let unix = before[0].backed_up_unix + 1000 + i;
            let hash_hex = format!("{:016x}", i + 1);
            index.push(SaveBackupEntry {
                id: format!("{}_{}_0", unix, &hash_hex[..8]),
                hash_hex,
                backed_up_unix: unix,
                backed_up_iso: format_iso_utc(unix),
                ..before[0].clone()
            });
        }
        // The files of one have started to arrive.
        let partial = snapshot_dir(&root, &index.last().unwrap().id);
        fs::create_dir(&partial).unwrap();
        fs::write(partial.join("0.txt"), "part").unwrap();
        save_index(&root, &index).unwrap();

        a.save(2, "own", T0 + 30 * MIN);
        m.tick_at(T0 + 31 * MIN);
        assert_eq!(m.mirror_state, MirrorState::Ok);
        let after = load_index(&root).unwrap();
        assert_eq!(after.len(), 2 * KEEP_HEALTHY); // ten verified and ten pending
        assert_eq!(after.iter().filter(|e| load_snapshot(&root, e).is_ok()).count(), KEEP_HEALTHY);
        assert!(index[KEEP_HEALTHY..].iter().all(|e| after.contains(e)) && partial.exists());
        // Only the oldest verified one made room, for the new verified one.
        let oldest = before.iter().min_by_key(|e| e.order()).unwrap();
        assert!(before.iter().filter(|e| *e != oldest).all(|e| after.contains(e)));
    }

    fn snapshot_dir(root: &Path, id: &str) -> PathBuf {
        root.join("snapshots").join(id)
    }

    #[test]
    fn damaged_local_backup_is_not_published_and_damaged_mirror_copy_is_repaired() {
        let (a, mut m, root) = filled_mirror("publish", KEEP_HEALTHY as u128);
        let before = load_index(&root).unwrap();

        // A new local backup is damaged before the mirror sees it.
        a.save(2, "new", T0 + 30 * MIN);
        m.tick_local(T0 + 31 * MIN);
        let bad = m.local[0].clone();
        fs::write(snapshot_file(&a.backups(), &bad, "0.txt"), "rot").unwrap();
        m.shared(|m| sync_mirror_at(m, T0 + 31 * MIN));
        assert_eq!(m.mirror_state, MirrorState::Ok);
        assert_eq!(load_index(&root).unwrap(), before);
        assert!(before.iter().all(|e| load_snapshot(&root, e).is_ok()));

        // Damage in the mirror folder is repaired from the intact local copy.
        let e = m.local[1].clone();
        for damage in ["chunk", "all"] {
            match damage {
                "chunk" => fs::write(snapshot_file(&root, &e, "0.txt"), "rot").unwrap(),
                _ => fs::remove_dir_all(snapshot_dir(&root, &e.id)).unwrap(),
            }
            m.mirror_due = 0;
            m.shared(|m| sync_mirror_at(m, T0 + 32 * MIN));
            assert!(load_snapshot(&root, &e).is_ok(), "{}", damage);
        }
        assert_eq!(load_index(&root).unwrap(), before);
    }

    #[test]
    fn mirror_folder_replaced_by_something_else_is_rejected() {
        let (a, mut m, root) = filled_mirror("identity", 1);
        let elsewhere = a.root.join("elsewhere");
        fs::rename(a.cloud(), &elsewhere).unwrap();
        let away = elsewhere.join(MIRROR_FOLDER);
        let impostor = a.root.join("impostor");
        fs::create_dir(&impostor).unwrap();
        let mut now = T0 + 10 * MIN;
        let mut check = |m: &mut SaveManager, expected: MirrorState| {
            now += MIN;
            a.save(2, &format!("n{}", now), now - 30 * NANOS);
            m.tick_at(now);
            assert_eq!(m.mirror_state, expected);
            assert!(m.last_error.is_none());
        };

        symlink(&impostor, a.cloud()).unwrap(); // symlink to another folder
        check(&mut m, MirrorState::Unavailable);
        fs::remove_file(a.cloud()).unwrap();
        symlink(&elsewhere, a.cloud()).unwrap(); // even one to the same folder
        check(&mut m, MirrorState::Unavailable);
        fs::remove_file(a.cloud()).unwrap();
        fs::create_dir(a.cloud()).unwrap(); // a different folder at the same path
        check(&mut m, MirrorState::Unavailable);
        let mut relaunched = a.manager();
        check(&mut relaunched, MirrorState::Unavailable);
        assert_eq!(fs::read_dir(&impostor).unwrap().count() + fs::read_dir(a.cloud()).unwrap().count(), 0);
        assert_eq!(load_index(&away).unwrap().len(), 1);

        fs::remove_dir(a.cloud()).unwrap();
        fs::rename(&elsewhere, a.cloud()).unwrap(); // the real one is back
        check(&mut m, MirrorState::Ok);
        assert!(load_index(&root).unwrap().len() > 1);

        // A config from before identities were recorded adopts the folder on first use.
        let config = a.root.join("app/save_config.json");
        fs::write(&config, format!("{{\"auto_backup\":true,\"mirror_dir\":\"{}\"}}", m.config.mirror_dir.clone().unwrap())).unwrap();
        let mut legacy = a.manager();
        assert!(legacy.config.mirror_id.is_none());
        check(&mut legacy, MirrorState::Ok);
        assert_eq!(a.manager().config.mirror_id, m.config.mirror_id);
        assert!(a.manager().config.mirror_id.is_some());
    }

    #[test]
    fn folder_identity_survives_a_remount_but_not_a_different_disk() {
        let id = |dev, ino, volume: Option<&str>| FolderId { dev, ino, volume: volume.map(str::to_string) };
        let saved = id(17, 2, Some("disk-a"));
        assert!(saved.is_same_folder(&id(23, 2, Some("disk-a")))); // replugged: new device number
        assert!(!saved.is_same_folder(&id(17, 2, Some("disk-b")))); // other disk, recycled number
        assert!(!saved.is_same_folder(&id(17, 3, Some("disk-a"))));
        assert!(!id(17, 2, None).is_same_folder(&id(23, 2, None)));
        assert!(volume_uuid(&std::env::temp_dir().canonicalize().unwrap()).is_some_and(|u| u.len() == 32));
    }

    #[test]
    fn symlinked_snapshots_folder_is_never_written_or_emptied() {
        let f = Fixture::new("ancestor");
        f.save(2, "a", T0);
        let mut m = f.manager();
        m.set_mirror_dir_at(Some(f.cloud().to_str().unwrap()), T0).unwrap();
        m.tick_at(T0 + MIN);
        let e = m.list_backups()[0].clone();
        let outside = f.root.join("outside");
        for root in [f.backups(), f.cloud().join(MIRROR_FOLDER)] {
            let real = root.join("snapshots");
            fs::rename(&real, &outside).unwrap();
            symlink(&outside, &real).unwrap();
            let files = read_set(&outside.join(&e.id), &list_set_files(&outside.join(&e.id)).unwrap()).unwrap();
            assert_eq!(write_snapshot(&root, "1766000000_abcdef12_0", &files), Err(SaveError::UnsafePath));
            assert_eq!(load_snapshot(&root, &e).err(), Some(SaveError::UnsafePath));
            assert!(present_entries(&root, vec![e.clone()]).is_empty());
            remove_snapshot(&root, &e.id);
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
            assert_eq!(list_set_files(&outside.join(&e.id)).unwrap().len(), 4);

            // The same goes for the backup root itself.
            fs::remove_file(&real).unwrap();
            fs::rename(&outside, &real).unwrap();
            fs::rename(&root, &outside).unwrap();
            symlink(&outside, &root).unwrap();
            assert_eq!(write_snapshot(&root, "1766000000_abcdef12_0", &files), Err(SaveError::UnsafePath));
            assert_eq!(save_index(&root, &[]), Err(SaveError::UnsafePath));
            assert_eq!(load_index(&root), Err(SaveError::UnsafePath));
            remove_snapshot(&root, &e.id);
            assert_eq!(list_set_files(&snapshot_dir(&outside, &e.id)).unwrap().len(), 4);
            fs::remove_file(&root).unwrap();
            fs::rename(&outside, &root).unwrap();
        }

        // End to end: the backup fails, and says so.
        fs::rename(f.backups().join("snapshots"), &outside).unwrap();
        symlink(&outside, f.backups().join("snapshots")).unwrap();
        f.save(2, "b", T0 + 2 * MIN);
        let report = m.backup_now_at(T0 + 3 * MIN);
        assert!(!report.ok() && report.error == Some(SaveError::UnsafePath));
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }

    #[test]
    fn latest_copy_follows_a_newer_backup_from_another_mac() {
        let (a, mut m, root) = filled_mirror("latest_a", 1);
        let latest = || fs::read_to_string(root.join("latest").join(REL).join("0.txt")).unwrap();
        assert!(latest().contains("a0,0"));

        // The other Mac syncs its newer backup, but the cloud client has not delivered `latest`.
        let b = Fixture::new("latest_b");
        let mut n = b.manager();
        n.set_mirror_dir_at(Some(a.cloud().to_str().unwrap()), T0 + 5 * MIN).unwrap();
        let old = fs::read(root.join("latest").join(REL).join("0.txt")).unwrap();
        b.save(2, "b0", T0 + 5 * MIN);
        n.tick_at(T0 + 6 * MIN);
        assert!(latest().contains("b0,0"));
        fs::write(root.join("latest").join(REL).join("0.txt"), old).unwrap();
        m.tick_at(T0 + 7 * MIN);
        assert!(latest().contains("b0,0"));
        assert_eq!(m.last_latest_ids[REL], n.last_latest_ids[REL]);

        // Deleted by hand: made again.
        fs::remove_dir_all(root.join("latest")).unwrap();
        m.tick_at(T0 + 8 * MIN);
        assert!(latest().contains("b0,0"));
    }

    #[test]
    fn stalled_mirror_blocks_nothing_and_a_replaced_one_is_ignored() {
        let (a, m, root) = filled_mirror("stalled", 1);
        let saves = Mutex::new(m);
        let io = Arc::clone(&lock(&saves).mirror_io);
        let stalled = lock(&io); // as held during mirror I/O
        a.save(2, "b", T0 + 5 * MIN);
        lock(&saves).tick_local(T0 + 6 * MIN);
        let id = lock(&saves).list_backups()[1].id.clone();
        assert_eq!(lock(&saves).local.len(), 2);
        assert!(lock(&saves).to_json(1).contains(r#""totalBackups":2"#));
        restore_backup_at(&saves, &id, T0 + 7 * MIN).unwrap();
        assert!(a.chunk0().contains("a0,0"));

        // The folder is cleared while a sync is still running: its result no longer matters.
        let mut job = lock(&saves).begin_mirror_sync(T0 + 8 * MIN).unwrap();
        set_mirror_dir_at(&saves, None, T0 + 8 * MIN).unwrap();
        let state = job.run();
        assert_eq!((state, load_index(&root).unwrap().len()), (MirrorState::Ok, 2));
        lock(&saves).commit_mirror_sync(job, state);
        let m = lock(&saves);
        assert!(m.mirror.is_empty() && m.mirror_state == MirrorState::Unset && m.config.mirror_id.is_none());
        drop(m);
        drop(stalled);
    }

    #[test]
    fn report_is_only_ok_if_every_save_is_safe() {
        let f = Fixture::new("report");
        f.save(2, "a", T0);
        let other = f.custom().join("ORDR2/ORDR2_Second#1");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join(INDICE), tooltip("5")).unwrap();
        let mut m = f.manager();
        let now = now_nanos() + 10 * MIN;
        let report = m.backup_now_at(now);
        assert_eq!((report.created, report.incomplete, report.ok()), (1, 1, false));
        for lang in 0..4 {
            assert!(report.message(lang).starts_with('⚠') && report.message(lang).ends_with(" 1"));
        }

        // An unreadable backup list is reported, not hidden.
        fs::remove_dir_all(&other).unwrap();
        assert!(m.backup_now_at(now).ok());
        chmod(&f.backups().join(INDEX_FILE), 0o000);
        let report = m.backup_now_at(now);
        chmod(&f.backups().join(INDEX_FILE), 0o600);
        assert!(!report.ok() && matches!(report.error, Some(SaveError::Io(_))));
    }

    #[test]
    fn revision_changes_only_with_visible_state() {
        let f = Fixture::new("revision");
        f.save(2, "a", T0);
        let mut m = f.manager();
        m.set_mirror_dir_at(Some(f.cloud().to_str().unwrap()), T0).unwrap();
        m.tick_at(T0 + MIN);
        m.tick_at(T0 + 2 * MIN);
        let (rev, json) = (m.revision(), m.to_json(0));
        m.tick_at(T0 + 3 * MIN);
        assert_eq!((m.revision(), m.to_json(0)), (rev, json));
        f.save(2, "b", T0 + 4 * MIN);
        m.tick_at(T0 + 5 * MIN);
        assert!(m.revision() > rev);
    }

    #[test]
    fn oversized_files_are_refused() {
        let f = Fixture::new("limits");
        let path = f.root.join("big");
        fs::write(&path, vec![b'x'; 100]).unwrap();
        assert!(read_regular(&path, 99).is_err() && read_regular(&path, 100).is_ok());
        fs::create_dir_all(f.root.join("app")).unwrap();
        let config = f.root.join("app/save_config.json");
        let pad = " ".repeat(MAX_CONFIG_BYTES as usize);
        fs::write(&config, format!("{{\"auto_backup\":false}}{}", pad)).unwrap();
        assert_eq!(SaveConfig::load(&config), SaveConfig::default());

        f.save(2, "a", T0);
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        let index = fs::read(f.backups().join(INDEX_FILE)).unwrap();
        let huge = vec![m.local[0].clone(); 20_000];
        assert!(matches!(save_index(&f.backups(), &huge), Err(SaveError::Io(_))));
        assert_eq!(fs::read(f.backups().join(INDEX_FILE)).unwrap(), index);
    }

    #[test]
    fn rejects_symlinks_traversal_and_overlapping_mirror() {
        for bad in ["", "../x", "1_2_3", "1766000000_ABCDEF12_0", "1766000000_abcdef12", "1766000000_abcdef12_0/..", "a_abcdef12_0"] {
            assert!(!is_safe_backup_id(bad), "{}", bad);
        }
        assert!(is_safe_backup_id("1766000000_abcdef12_0"));
        for bad in ["", "/etc", "../x", "ORDR2/../..", "ORDR2//x", "a/b/c/d", "ORDR2/ORDR2_x\0", "ORDR2/ORDR2_x\n", "ORDR2/.ordr_old", "ORDR2/ORDR2_x/y"] {
            assert!(!is_safe_ordr_rel_path(bad), "{:?}", bad);
        }
        assert!(is_safe_ordr_rel_path("ORDR2/ORDR2_홍길동#1234"));

        let f = Fixture::new("security");
        let outside = Fixture::new("outside");
        outside.save(2, "secret", T0);
        fs::create_dir_all(f.custom().join("ORDR2")).unwrap();
        symlink(outside.set_dir(), f.set_dir()).unwrap();
        let mut m = f.manager();
        m.tick_at(T0 + MIN);
        assert!(m.profiles.is_empty() && m.list_backups().is_empty());

        // A symlinked chunk is not read, so the set is incomplete.
        fs::remove_file(f.set_dir()).unwrap();
        f.save(2, "a", T0);
        m.tick_at(T0 + MIN);
        let id = m.list_backups()[0].id.clone();
        fs::remove_file(f.set_dir().join("1.txt")).unwrap();
        symlink(outside.set_dir().join("1.txt"), f.set_dir().join("1.txt")).unwrap();
        m.tick_at(T0 + 2 * MIN);
        assert!(m.has_incomplete_warning());

        // Restore never writes through a symlinked destination.
        fs::remove_dir_all(f.set_dir()).unwrap();
        symlink(outside.set_dir(), f.set_dir()).unwrap();
        assert_eq!(m.restore_at(&id, T0 + 3 * MIN), Err(SaveError::UnsafePath));
        assert_eq!(m.restore_at("../../etc", T0), Err(SaveError::InvalidId));
        assert!(outside.chunk0().contains("secret"));

        // A hostile index entry is dropped while valid ones survive.
        let text = fs::read_to_string(f.backups().join(INDEX_FILE)).unwrap();
        let evil = text.replace(REL, "../../evil");
        fs::write(f.backups().join(INDEX_FILE), evil).unwrap();
        assert!(load_index(&f.backups()).unwrap().is_empty());

        // The extra folder must be separate from the saves and the local backups.
        symlink(f.custom(), f.root.join("link")).unwrap();
        for bad in [f.custom(), f.custom().join("ORDR2"), f.backups(), f.backups().join("snapshots"), f.root.clone(), f.root.join("link")] {
            let got = m.set_mirror_dir_at(Some(bad.to_str().unwrap()), T0);
            assert_eq!(got, Err(SaveError::MirrorOverlap), "{}", bad.display());
        }
        assert_eq!(m.set_mirror_dir_at(Some("relative"), T0), Err(SaveError::UnsafePath));
        let gone = f.root.join("gone");
        assert_eq!(m.set_mirror_dir_at(Some(gone.to_str().unwrap()), T0), Err(SaveError::MirrorUnavailable));
        assert!(m.config.mirror_dir.is_none());
    }

    #[test]
    fn corrupt_config_and_index_fall_back_safely() {
        let f = Fixture::new("corrupt");
        fs::create_dir_all(f.backups()).unwrap();
        fs::write(f.root.join("app/save_config.json"), "{broken").unwrap();
        fs::write(f.backups().join(INDEX_FILE), "[{broken").unwrap();
        f.save(2, "a", T0);
        let mut m = f.manager();
        assert_eq!(m.config, SaveConfig::default());
        m.tick_at(T0 + MIN);
        assert_eq!(m.list_backups().len(), 1);
        let kept = fs::read_dir(f.backups()).unwrap().flatten();
        assert_eq!(kept.filter(|e| e.file_name().to_string_lossy().contains(".bak.")).count(), 1);

        for lang in 0..4 {
            assert!(parse_json(&m.to_json(lang)).is_some());
        }
        assert!(m.to_json(1).contains(r#""totalBackups":1"#));
    }
}

