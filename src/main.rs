mod clears;
mod json;
mod map_extract;
mod pins;
mod presets;
mod reader;
mod rules;
mod saves;
mod scanner;
mod server;

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use clears::ClearTracker;
use map_extract::{
    default_wc3_log_path, default_wc3_maps_dir, extract_map_to_dir, resolve_ordr_map_in,
    MapCatalog, MapCatalogWatcher,
};
use reader::{Snapshot, WC3Reader};
use saves::{lock, SaveBackupEntry, SaveError, SaveManager};
use server::{LocalServer, PostChatOutcome, DEFAULT_PORT};

extern "C" {
    fn menubar_run(
        on_rescan: extern "C" fn(),
        on_quit: extern "C" fn(),
        on_autochat_changed: extern "C" fn(i32),
        on_guard_changed: extern "C" fn(i32),
        on_lang_changed: extern "C" fn(i32),
        on_manual_clear: extern "C" fn(),
        on_quick_chat: extern "C" fn(*const c_char),
        on_open_rules: extern "C" fn(),
        open_window_on_launch: i32,
    );
    fn menubar_notify_clears_changed();
    fn menubar_notify_saves_changed();
    fn menubar_update_saves_summary(line: *const c_char, has_warning: i32);
    fn menubar_set_session_guard(active: i32);
    fn menubar_get_lang() -> i32;
    fn menubar_update(
        conn_state: i32,
        short_title: *const c_char,
        state_line: *const c_char,
        extra_line: *const c_char,
        clears_line: *const c_char,
        server_line: *const c_char,
        offset_line: *const c_char,
    );
    fn menubar_post_chat(wc3_pid: i32, utf8_cmd: *const c_char, want_auto_type: i32) -> i32;
}

static RESCAN_REQUESTED: AtomicBool = AtomicBool::new(false);
static RELOAD_RULES_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static AUTO_CHAT_ENABLED: AtomicBool = AtomicBool::new(false);
static GUARD_ENABLED: AtomicBool = AtomicBool::new(true);
static CURRENT_LANG: AtomicU8 = AtomicU8::new(0);
static MANUAL_CLEAR_REQUESTED: AtomicBool = AtomicBool::new(false);
static SAVES_SCAN_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Set after a restore: the changed files in `CustomMapData` are not a save made by the game.
static SAVES_RESTORED_FLAG: AtomicBool = AtomicBool::new(false);
static SHARED_SAVES: OnceLock<Arc<Mutex<SaveManager>>> = OnceLock::new();
static SHARED_SNAP: OnceLock<Arc<RwLock<Snapshot>>> = OnceLock::new();

extern "C" fn handle_rescan() {
    RESCAN_REQUESTED.store(true, Ordering::Relaxed);
}

extern "C" fn handle_quit() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Relaxed);
    // Let a running backup or restore finish, but never hang on an unresponsive disk.
    if let Some(saves) = SHARED_SAVES.get() {
        for _ in 0..30 {
            if saves.try_lock().is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

extern "C" fn handle_autochat_changed(enabled: i32) {
    AUTO_CHAT_ENABLED.store(enabled != 0, Ordering::Relaxed);
}

extern "C" fn handle_guard_changed(enabled: i32) {
    GUARD_ENABLED.store(enabled != 0, Ordering::Relaxed);
}

extern "C" fn handle_lang_changed(lang: i32) {
    let clamped = if (0..=3).contains(&lang) { lang as u8 } else { 1 };
    CURRENT_LANG.store(clamped, Ordering::Relaxed);
}

fn current_lang() -> u8 {
    CURRENT_LANG.load(Ordering::Relaxed)
}

fn lang_code_str(lang: u8) -> &'static str {
    match lang {
        0 => "ko",
        1 => "en",
        2 => "ja",
        3 => "zh",
        _ => "en",
    }
}

fn tr(lang: u8, ko: &'static str, en: &'static str, ja: &'static str, zh: &'static str) -> &'static str {
    match lang {
        0 => ko,
        1 => en,
        2 => ja,
        3 => zh,
        _ => en,
    }
}

/// Restores a backup and tells the clear tracker that this was not the game saving.
fn restore_save(saves: &Mutex<SaveManager>, id: &str) -> Result<SaveBackupEntry, SaveError> {
    let restored = saves::restore_backup(saves, id);
    if restored.is_ok() {
        SAVES_RESTORED_FLAG.store(true, Ordering::Release);
    }
    restored
}

// MARK: - Save backup FFI (menubar_saves.m). These may wait for file I/O, so the native UI only
// calls them from its background queues. Returned strings are released with `ordr_free_str`.

fn into_c_string(s: String) -> *mut c_char {
    CString::new(s).unwrap_or_default().into_raw()
}

fn with_saves(f: impl FnOnce(&Mutex<SaveManager>, u8) -> String) -> *mut c_char {
    into_c_string(SHARED_SAVES.get().map_or_else(|| "{}".to_string(), |saves| f(saves, current_lang())))
}

/// Copies a C string argument: `Ok(None)` for NULL, `Err` for invalid UTF-8.
///
/// # Safety
/// `ptr` must be NULL or point to a NUL-terminated string.
unsafe fn c_arg(ptr: *const c_char) -> Result<Option<String>, SaveError> {
    if ptr.is_null() {
        return Ok(None);
    }
    let text = unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| SaveError::UnsafePath)?;
    Ok(Some(text.to_string()))
}

#[no_mangle]
pub extern "C" fn ordr_saves_snapshot_json() -> *mut c_char {
    with_saves(|m, lang| lock(m).to_json(lang))
}

/// Scans again before answering, so the reply is as fresh as the "refreshed" note claims.
#[no_mangle]
pub extern "C" fn ordr_saves_refresh_json() -> *mut c_char {
    with_saves(|m, lang| {
        let mut m = lock(m);
        m.refresh();
        m.to_json(lang)
    })
}

#[no_mangle]
pub extern "C" fn ordr_saves_backup_now() -> *mut c_char {
    with_saves(|m, lang| {
        let report = lock(m).backup_now();
        saves::result_json(report.ok(), &report.message(lang), report.created)
    })
}

/// # Safety
/// `id` must be NULL or point to a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn ordr_saves_restore(id: *const c_char) -> *mut c_char {
    let id = unsafe { c_arg(id) }.ok().flatten().unwrap_or_default();
    with_saves(|m, lang| match restore_save(m, &id) {
        Ok(entry) => saves::result_json(true, &saves::restored_message(&entry, lang), 0),
        Err(e) => saves::result_json(false, &e.message(lang), 0),
    })
}

#[no_mangle]
pub extern "C" fn ordr_saves_set_auto_backup(enabled: i32) -> i32 {
    SHARED_SAVES.get().is_some_and(|s| lock(s).set_auto_backup(enabled != 0).is_ok()) as i32
}

/// NULL clears the folder. A path that is not valid UTF-8 is an error and changes nothing.
///
/// # Safety
/// `path` must be NULL or point to a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn ordr_saves_set_mirror_dir(path: *const c_char) -> *mut c_char {
    let dir = unsafe { c_arg(path) };
    with_saves(|m, lang| match dir.and_then(|d| saves::set_mirror_dir(m, d.as_deref())) {
        Ok(()) => {
            let m = lock(m);
            saves::result_json(m.mirror_ok(), m.mirror_message(lang), 0)
        }
        Err(e) => saves::result_json(false, &e.message(lang), 0),
    })
}

/// # Safety
/// `ptr` must be NULL or a string returned by one of the functions above, not freed before.
#[no_mangle]
pub unsafe extern "C" fn ordr_free_str(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

/// Seconds between `CustomMapData` scans for new, complete save sets.
const SAVES_SCAN_INTERVAL: Duration = Duration::from_secs(2);
const SAVES_POLL_INTERVAL: Duration = Duration::from_millis(400);

/// Watches the local save sets on its own thread, apart from live match polling.
fn run_save_watcher(saves: Arc<Mutex<SaveManager>>, headless: bool) {
    let mut last_scan: Option<Instant> = None;
    let mut last_shown: Option<(u64, u8)> = None;
    let mut last_line = String::new();
    while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
        let requested = SAVES_SCAN_REQUESTED.swap(false, Ordering::Relaxed);
        let lang = current_lang();
        let update = {
            let mut m = lock(&saves);
            if requested || last_scan.map_or(true, |t| t.elapsed() >= SAVES_SCAN_INTERVAL) {
                m.tick();
                last_scan = Some(Instant::now());
            }
            let shown = Some((m.revision(), lang));
            (last_shown != shown).then(|| {
                last_shown = shown;
                m.summary_line(lang)
            })
        };
        if let Some((line, warning)) = update {
            if headless {
                if line != last_line {
                    eprintln!("[ordr_helper_mac] {}", line);
                }
            } else {
                let c_line = CString::new(line.as_str()).unwrap_or_default();
                unsafe {
                    menubar_update_saves_summary(c_line.as_ptr(), warning as i32);
                    menubar_notify_saves_changed();
                }
            }
            last_line = line;
        }
        thread::sleep(SAVES_POLL_INTERVAL);
    }
}

/// Keeps the extra backup folder in sync. A separate thread, so that a stalled external or network
/// drive cannot even delay automatic local backups.
fn run_mirror_sync(saves: Arc<Mutex<SaveManager>>) {
    while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
        saves::sync_mirror(&saves);
        thread::sleep(SAVES_POLL_INTERVAL);
    }
}

extern "C" fn handle_manual_clear() {
    MANUAL_CLEAR_REQUESTED.store(true, Ordering::Relaxed);
}

extern "C" fn handle_open_rules() {
    let path = rules::default_rules_path();
    let _ = rules::ensure_rules_template(&path);
    RELOAD_RULES_REQUESTED.store(true, Ordering::Relaxed);
}

extern "C" fn handle_quick_chat(c_cmd: *const c_char) {
    if c_cmd.is_null() {
        return;
    }
    let Ok(cmd) = unsafe { CStr::from_ptr(c_cmd) }.to_str() else {
        return;
    };
    let snap = SHARED_SNAP
        .get()
        .and_then(|s| s.read().ok())
        .map(|g| g.clone())
        .unwrap_or_default();
    let want_auto = AUTO_CHAT_ENABLED.load(Ordering::Relaxed) && snap.in_game && snap.pid > 0;
    let pid = if snap.in_game { snap.pid } else { 0 };
    if let Ok(c_str) = CString::new(cmd) {
        unsafe {
            menubar_post_chat(pid, c_str.as_ptr(), if want_auto { 1 } else { 0 });
        }
    }
}

/// Number of poll ticks (350ms each) after which the menu bar is refreshed even if nothing
/// changed, so UI-side state such as the Accessibility permission badge stays current.
const MENUBAR_FORCE_REFRESH_TICKS: u32 = 8;

/// Poll ticks (350ms each) between automatic checks for newly downloaded `ORDR*.w3x` maps (~5s).
const MAP_SCAN_INTERVAL_TICKS: u32 = 14;

#[derive(Clone, PartialEq, Eq)]
struct MenubarState {
    conn_state: i32,
    short_title: String,
    state_line: String,
    extra_line: String,
    clears_line: String,
    server_line: String,
    offset_line: String,
}

fn fmt_thousands(n: u32) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn build_menubar_state(
    snap: &Snapshot,
    clears_summary: &str,
    rules_summary: &str,
    rules_error: Option<&str>,
    server_status: &str,
    map_status: &str,
    lang: u8,
) -> MenubarState {
    let (conn_state, short_title) = if snap.in_game {
        let unit_suf = tr(lang, "기", "", "体", "个");
        (2, format!("● {}{}", snap.owned_unit_total, unit_suf))
    } else if snap.attached {
        (1, "◐ ORDR".to_string())
    } else {
        (0, "○ ORDR".to_string())
    };

    let mut extras = Vec::new();
    // Put critical fatal/memory warnings FIRST so they are never truncated on narrow labels!
    if snap.attached && snap.wc3_mem_mb >= 5000 {
        let gb = (snap.wc3_mem_mb as f64) / 1024.0;
        extras.push(format!(
            "{} (WC3 {:.1}GB)",
            tr(lang, "⚠ 페이탈 위험 · 재실행 권장", "⚠ Fatal Risk · Restart WC3", "⚠ フェイタル危険・再起動推奨", "⚠ 崩溃风险 · 建议重启魔兽"),
            gb
        ));
    } else if snap.attached && snap.wc3_mem_mb >= 3800 {
        let gb = (snap.wc3_mem_mb as f64) / 1024.0;
        extras.push(format!("{} · WC3 {:.1}GB", tr(lang, "주의", "Warn", "注意", "注意"), gb));
    }
    if snap.in_game {
        let mut res_parts = Vec::new();
        if let Some(g) = snap.gold {
            res_parts.push(format!("🪙 {}", fmt_thousands(g)));
        }
        if let Some(l) = snap.lumber {
            res_parts.push(format!("🪵 {}", fmt_thousands(l)));
        }
        if !res_parts.is_empty() {
            extras.push(res_parts.join(" · "));
        }
    }
    if !snap.gorosei.is_empty() {
        extras.push(format!("{}: {}", tr(lang, "오로성", "Elders", "五老星", "五老星"), snap.gorosei.join("·")));
    }
    if !snap.abilities.is_empty() {
        extras.push(format!("{}: {}", tr(lang, "특수", "Special", "特殊", "特殊"), snap.abilities.join("·")));
    }
    if !snap.banned.is_empty() {
        extras.push(format!("{}: {}", tr(lang, "변질 밴", "Banned", "BAN", "禁用"), snap.banned.len()));
    }
    if let Some(ref evo) = snap.evolution_code {
        extras.push(format!("{}: {}", tr(lang, "진화체", "Evo", "進化", "进化"), evo));
    }
    if snap.attached && snap.wc3_mem_mb > 0 && snap.wc3_mem_mb < 3800 && snap.guard_active {
        let gb = (snap.wc3_mem_mb as f64) / 1024.0;
        extras.push(format!("{} · WC3 {:.1}GB", tr(lang, "🛡 끊김방지 ON", "🛡 Guard ON", "🛡 切断防止 ON", "🛡 防断线 ON"), gb));
    } else if snap.guard_active && !(snap.attached && snap.wc3_mem_mb > 0) {
        extras.push(tr(lang, "🛡 절전·끊김방지 활성", "🛡 Anti-Disconnect Active", "🛡 スリープ・切断防止中", "🛡 防休眠防断线已启用").to_string());
    }
    let mut extra_line = if extras.is_empty() {
        rules_summary.to_string()
    } else {
        extras.join("  |  ")
    };
    // A broken addon_rules.json must be visible, not silently ignored.
    if let Some(err) = rules_error {
        extra_line = if extras.is_empty() {
            err.to_string()
        } else {
            format!("{}  |  {}", err, extra_line)
        };
    }

    let combined_server = if map_status.is_empty() {
        server_status.to_string()
    } else {
        format!("{} · {}", map_status, server_status)
    };

    let state_line = if lang == 0 {
        snap.status_detail.clone()
    } else if snap.in_game {
        format!(
            "{} · P{} · {} ({}ms)",
            tr(lang, "실시간 연동 중", "Live", "ライブ連携中", "实时联动中"),
            snap.local_player_id + 1,
            snap.owned_unit_total,
            snap.latency_ms
        )
    } else if snap.attached {
        format!("{} (PID {})", tr(lang, "WC3 연결됨 · 로비", "WC3 Connected · Lobby", "WC3接続済・ロビー", "已连接魔兽 · 大厅"), snap.pid)
    } else {
        tr(lang, "Warcraft III 대기 중 (실행 시 자동 연동)", "Waiting for Warcraft III (auto-connects on launch)", "Warcraft III 待機中 (起動時に自動連携)", "等待魔兽争霸 III（启动后自动联动）").to_string()
    };

    MenubarState {
        conn_state,
        short_title,
        state_line,
        extra_line,
        clears_line: clears_summary.to_string(),
        server_line: combined_server,
        offset_line: format!("{}: {}", tr(lang, "동적 오프셋", "Offsets", "オフセット", "偏移"), snap.offset_summary),
    }
}

fn push_menubar_state(st: &MenubarState) {
    let c_title = CString::new(st.short_title.as_str()).unwrap_or_default();
    let c_state = CString::new(st.state_line.as_str()).unwrap_or_default();
    let c_extra = CString::new(st.extra_line.as_str()).unwrap_or_default();
    let c_clears = CString::new(st.clears_line.as_str()).unwrap_or_default();
    let c_server = CString::new(st.server_line.as_str()).unwrap_or_default();
    let c_offset = CString::new(st.offset_line.as_str()).unwrap_or_default();

    unsafe {
        menubar_update(
            st.conn_state,
            c_title.as_ptr(),
            c_state.as_ptr(),
            c_extra.as_ptr(),
            c_clears.as_ptr(),
            c_server.as_ptr(),
            c_offset.as_ptr(),
        );
    }
}

fn run_cli_extract_map(args: &[String]) -> i32 {
    let idx = args.iter().position(|a| a == "--extract-map").unwrap();
    let map_arg = args.get(idx + 1).filter(|a| !a.starts_with("--"));
    let out_arg = if map_arg.is_some() {
        args.get(idx + 2).filter(|a| !a.starts_with("--"))
    } else {
        None
    };

    let map_path = match map_arg {
        Some(p) => PathBuf::from(p),
        None => match resolve_ordr_map_in(&default_wc3_maps_dir(), &default_wc3_log_path(), false) {
            Some(p) => p,
            None => {
                eprintln!(
                    "EXTRACT FAILED: ORDR*.w3x 맵을 찾지 못했습니다 ({})",
                    default_wc3_maps_dir().display()
                );
                return 1;
            }
        },
    };

    let out_dir = match out_arg {
        Some(p) => PathBuf::from(p),
        None => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
            PathBuf::from(home).join("Library/Application Support/ordr_helper_mac/extracted")
        }
    };

    match extract_map_to_dir(&map_path, &out_dir, None) {
        Ok(cat) => {
            println!("MAP: {}", cat.map_path.display());
            println!("OUT: {}", cat.cache_dir.display());
            println!(
                "DONE: {} units, {} recipes, {} icons in {} ms",
                cat.unit_count, cat.recipe_count, cat.icon_count, cat.extract_ms
            );
            0
        }
        Err(err) => {
            eprintln!("EXTRACT FAILED: {}", err);
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--scan") {
        let path = args
            .windows(2)
            .find(|w| w[0] == "--scan")
            .map(|w| w[1].as_str())
            .unwrap_or("/Applications/Warcraft III/_retail_/x86_64/Warcraft III.app/Contents/MacOS/Warcraft III");
        match scanner::scan_warcraft_binary(path) {
            Ok(off) => {
                println!("{:#?}", off);
                println!("SUMMARY: {}", off.summary());
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("SCAN FAILED: {}", e);
                std::process::exit(1);
            }
        }
    }

    if args.iter().any(|a| a == "--extract-map") {
        std::process::exit(run_cli_extract_map(&args));
    }

    let headless = args.iter().any(|a| a == "--headless");
    let background = args.iter().any(|a| a == "--background");
    let init_lang = unsafe { menubar_get_lang() };
    CURRENT_LANG.store(if (0..=3).contains(&init_lang) { init_lang as u8 } else { 0 }, Ordering::Relaxed);
    let shared = Arc::new(RwLock::new(Snapshot::default()));
    let shared_catalog = Arc::new(RwLock::new(MapCatalog::default()));
    let shared_pins = Arc::new(pins::PinStore::new_default());
    let shared_presets = Arc::new(presets::PresetStore::new_default());
    let default_clears_path = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join("Library/Application Support/ordr_helper_mac/clears.json");
    let _ = SHARED_SNAP.set(Arc::clone(&shared));
    let shared_saves = Arc::new(Mutex::new(SaveManager::new_default()));
    let _ = SHARED_SAVES.set(Arc::clone(&shared_saves));

    let postchat_handler = Arc::new(move |snap: &Snapshot, cmd: &str| -> PostChatOutcome {
        let want_auto = AUTO_CHAT_ENABLED.load(Ordering::Relaxed) && snap.in_game && snap.pid > 0;
        let pid = if snap.in_game { snap.pid } else { 0 };
        let Ok(c_cmd) = CString::new(cmd) else {
            return PostChatOutcome::CopiedOnly;
        };
        let res = unsafe { menubar_post_chat(pid, c_cmd.as_ptr(), if want_auto { 1 } else { 0 }) };
        if headless {
            eprintln!(
                "[ordr_helper_mac] postchat '{}' -> {}",
                cmd,
                if res == 2 { "typed" } else { "copied" }
            );
        }
        if res == 2 {
            PostChatOutcome::AutoTyped
        } else {
            PostChatOutcome::CopiedOnly
        }
    });

    let (server_opt, server_status) = match LocalServer::start(
        DEFAULT_PORT,
        Arc::clone(&shared),
        Arc::clone(&shared_catalog),
        Arc::clone(&shared_pins),
        Arc::clone(&shared_presets),
        Arc::clone(&shared_saves),
        default_clears_path,
        postchat_handler,
    ) {
        Ok(srv) => {
            let msg = format!("http://127.0.0.1:{}/helper", srv.port());
            (Some(srv), msg)
        }
        Err(err) => (None, format!("로컬 서버 오류: {}", err)),
    };

    if headless {
        eprintln!("[ordr_helper_mac] headless mode · {}", server_status);
    }

    let mirror_saves = Arc::clone(&shared_saves);
    thread::Builder::new()
        .name("save-mirror".into())
        .spawn(move || run_mirror_sync(mirror_saves))
        .expect("failed to start save mirror thread");
    thread::Builder::new()
        .name("save-backup".into())
        .spawn(move || run_save_watcher(shared_saves, headless))
        .expect("failed to start save backup thread");

    let shared_bg = Arc::clone(&shared);
    let catalog_bg = Arc::clone(&shared_catalog);
    let srv_status_bg = server_status.clone();
    thread::Builder::new()
        .name("wc3-poller".into())
        .spawn(move || {
            let mut wc3 = WC3Reader::new();
            let mut tracker = ClearTracker::new_default();
            let mut map_watcher = MapCatalogWatcher::new_default();
            let mut clears_note: Option<String> = None;
            let mut note_ticks: u32 = 0;
            let mut last_log = String::new();
            let mut last_rules_error: Option<String> = None;
            let mut last_pushed: Option<MenubarState> = None;
            let mut ticks_since_push: u32 = 0;
            let mut map_scan_ticks: u32 = MAP_SCAN_INTERVAL_TICKS;
            let mut last_in_game = false;
            let mut last_guard_active = false;

            while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
                let rescan_now = RESCAN_REQUESTED.swap(false, Ordering::Relaxed);
                if rescan_now {
                    wc3.force_rescan();
                }
                if RELOAD_RULES_REQUESTED.swap(false, Ordering::Relaxed) {
                    wc3.reload_rules_now();
                }
                let mut snap = wc3.poll();
                let lang = CURRENT_LANG.load(Ordering::Relaxed);
                let guard_on = GUARD_ENABLED.load(Ordering::Relaxed);
                let guard_active = guard_on && snap.attached;
                snap.guard_enabled = guard_on;
                snap.guard_active = guard_active;
                snap.ui_lang = lang_code_str(lang).to_string();
                if guard_active != last_guard_active {
                    last_guard_active = guard_active;
                    if !headless {
                        unsafe { menubar_set_session_guard(if guard_active { 1 } else { 0 }) };
                    }
                }

                // Auto-detect & extract ORDR*.w3x map on startup, on entering/exiting a match,
                // on manual rescan, or every ~5 seconds when a newer map lands in Maps/Download.
                map_scan_ticks += 1;
                let game_toggled = snap.in_game != last_in_game;
                last_in_game = snap.in_game;
                if rescan_now || game_toggled {
                    SAVES_SCAN_REQUESTED.store(true, Ordering::Relaxed);
                }
                if rescan_now || game_toggled || map_scan_ticks >= MAP_SCAN_INTERVAL_TICKS {
                    map_scan_ticks = 0;
                    if let Some(updated_cat) = map_watcher.refresh(snap.in_game, rescan_now) {
                        if headless {
                            eprintln!("[ordr_helper_mac] {}", updated_cat.status_line);
                        }
                        tracker.set_current_map_label(&updated_cat.map_label);
                        if let Ok(mut cg) = catalog_bg.write() {
                            *cg = updated_cat.clone();
                        }
                    }
                }

                // Observe match state BEFORE publishing elapsed time & milestones so the first tick
                // of a brand-new session never exposes the previous session's elapsed clock.
                if SAVES_RESTORED_FLAG.swap(false, Ordering::AcqRel) {
                    tracker.refresh_baseline();
                }
                if let Some(ev) = tracker.observe(&snap) {
                    SAVES_SCAN_REQUESTED.store(true, Ordering::Relaxed);
                    if headless {
                        eprintln!(
                            "[ordr_helper_mac] clear auto-saved (#{} -> {}): {}",
                            ev.total_count,
                            tracker.clears_path().display(),
                            ev.summary_line
                        );
                    } else {
                        unsafe { menubar_notify_clears_changed() };
                    }
                    clears_note = Some(format!("✓ 자동 저장됨 · {}", ev.summary_line));
                    note_ticks = 20;
                }
                if snap.in_game {
                    let (elapsed_sec, partial) = tracker.current_elapsed_info();
                    snap.match_elapsed_sec = elapsed_sec;
                    snap.match_elapsed_partial = partial;
                    snap.match_milestones = tracker.current_milestones();
                } else {
                    snap.match_elapsed_sec = 0;
                    snap.match_elapsed_partial = false;
                    snap.match_milestones.clear();
                }
                if let Ok(mut guard) = shared_bg.write() {
                    *guard = snap.clone();
                }

                if MANUAL_CLEAR_REQUESTED.swap(false, Ordering::Relaxed) {
                    match tracker.record_manual(&snap) {
                        Ok(ev) => {
                            if !headless {
                                unsafe { menubar_notify_clears_changed() };
                            }
                            clears_note = Some(format!("✓ 수동 저장 완료 · {}", ev.summary_line));
                            note_ticks = 20;
                        }
                        Err(msg) => {
                            clears_note = Some(format!("클리어 저장 불가: {}", msg));
                            note_ticks = 14;
                        }
                    }
                }

                let clears_line = if let Some(ref note) = clears_note {
                    if note_ticks > 0 {
                        note_ticks -= 1;
                        note.clone()
                    } else {
                        clears_note = None;
                        tracker.latest_summary()
                    }
                } else {
                    tracker.latest_summary()
                };

                let rules_error = wc3.rules_error();
                if headless && rules_error != last_rules_error {
                    match rules_error {
                        Some(ref err) => eprintln!("[ordr_helper_mac] {}", err),
                        None => eprintln!("[ordr_helper_mac] addon_rules.json 적용됨 · {}", wc3.rules_summary()),
                    }
                }
                last_rules_error = rules_error.clone();

                if headless {
                    if snap.status_detail != last_log {
                        eprintln!(
                            "[ordr_helper_mac] {} | {}",
                            snap.status_detail, snap.offset_summary
                        );
                        last_log = snap.status_detail.clone();
                    }
                } else {
                    let r_summary = wc3.rules_summary();
                    let map_status = map_watcher.current().status_line.as_str();
                    let state = build_menubar_state(
                        &snap,
                        &clears_line,
                        &r_summary,
                        rules_error.as_deref(),
                        &srv_status_bg,
                        map_status,
                        lang,
                    );
                    ticks_since_push += 1;
                    if last_pushed.as_ref() != Some(&state) || ticks_since_push >= MENUBAR_FORCE_REFRESH_TICKS {
                        push_menubar_state(&state);
                        last_pushed = Some(state);
                        ticks_since_push = 0;
                    }
                }
                thread::sleep(Duration::from_millis(350));
            }
            wc3.detach();
        })
        .expect("failed to start WC3 poller thread");

    if headless {
        while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(1));
        }
    } else {
        unsafe {
            menubar_run(
                handle_rescan,
                handle_quit,
                handle_autochat_changed,
                handle_guard_changed,
                handle_lang_changed,
                handle_manual_clear,
                handle_quick_chat,
                handle_open_rules,
                if background { 0 } else { 1 },
            );
        }
    }

    SHUTDOWN_REQUESTED.store(true, Ordering::Relaxed);
    drop(server_opt);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menubar_state_formats_resources_independently_and_prioritizes_fatal_warnings() {
        let mut snap = Snapshot {
            attached: true,
            in_game: true,
            wc3_mem_mb: 5300,
            gold: Some(12500),
            lumber: Some(7),
            guard_active: true,
            ..Snapshot::default()
        };
        let st = build_menubar_state(&snap, "", "rules", None, "srv", "map", 0);
        // Critical fatal warning must appear BEFORE gold/lumber so narrow labels never truncate it
        let warn_pos = st.extra_line.find("페이탈 위험").expect("fatal warning");
        let gold_pos = st.extra_line.find("12,500").expect("formatted gold");
        assert!(warn_pos < gold_pos, "extra_line: {}", st.extra_line);
        assert!(st.extra_line.contains("🪵 7"));

        // Partial availability (gold only) still displays gold
        snap.wc3_mem_mb = 2000;
        snap.lumber = None;
        let st_partial = build_menubar_state(&snap, "", "rules", None, "srv", "map", 1);
        assert!(st_partial.extra_line.contains("🪙 12,500"));
        assert!(!st_partial.extra_line.contains("🪵"));

        // Out-of-game suppresses gold/lumber
        snap.in_game = false;
        let st_lobby = build_menubar_state(&snap, "", "rules", None, "srv", "map", 0);
        assert!(!st_lobby.extra_line.contains("12,500"));
    }
}
