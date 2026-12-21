mod clears;
mod json;
mod map_extract;
mod reader;
mod rules;
mod scanner;
mod server;

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;
use std::time::Duration;

use clears::ClearTracker;
use map_extract::{
    default_wc3_log_path, default_wc3_maps_dir, extract_map_to_dir, resolve_ordr_map_in,
    MapCatalog, MapCatalogWatcher,
};
use reader::{Snapshot, WC3Reader};
use server::{LocalServer, PostChatOutcome, DEFAULT_PORT};

extern "C" {
    fn menubar_run(
        on_rescan: extern "C" fn(),
        on_quit: extern "C" fn(),
        on_autochat_changed: extern "C" fn(i32),
        on_guard_changed: extern "C" fn(i32),
        on_manual_clear: extern "C" fn(),
        on_quick_chat: extern "C" fn(*const c_char),
        on_open_rules: extern "C" fn(),
        open_window_on_launch: i32,
    );
    fn menubar_notify_clears_changed();
    fn menubar_set_session_guard(active: i32);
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
static MANUAL_CLEAR_REQUESTED: AtomicBool = AtomicBool::new(false);
static SHARED_SNAP: OnceLock<Arc<RwLock<Snapshot>>> = OnceLock::new();

extern "C" fn handle_rescan() {
    RESCAN_REQUESTED.store(true, Ordering::Relaxed);
}

extern "C" fn handle_quit() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Relaxed);
}

extern "C" fn handle_autochat_changed(enabled: i32) {
    AUTO_CHAT_ENABLED.store(enabled != 0, Ordering::Relaxed);
}

extern "C" fn handle_guard_changed(enabled: i32) {
    GUARD_ENABLED.store(enabled != 0, Ordering::Relaxed);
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

fn build_menubar_state(
    snap: &Snapshot,
    clears_summary: &str,
    rules_summary: &str,
    rules_error: Option<&str>,
    server_status: &str,
    map_status: &str,
) -> MenubarState {
    let (conn_state, short_title) = if snap.in_game {
        (2, format!("● {}기", snap.owned_unit_total))
    } else if snap.attached {
        (1, "◐ ORDR".to_string())
    } else {
        (0, "○ ORDR".to_string())
    };

    let mut extras = Vec::new();
    if !snap.gorosei.is_empty() {
        extras.push(format!("오로성: {}", snap.gorosei.join("·")));
    }
    if !snap.abilities.is_empty() {
        extras.push(format!("특수: {}", snap.abilities.join("·")));
    }
    if !snap.banned.is_empty() {
        extras.push(format!("변질 밴: {}종", snap.banned.len()));
    }
    if let Some(ref evo) = snap.evolution_code {
        extras.push(format!("진화체: {}", evo));
    }
    if snap.attached && snap.wc3_mem_mb > 0 {
        let gb = (snap.wc3_mem_mb as f64) / 1024.0;
        if snap.wc3_mem_mb >= 5000 {
            extras.push(format!("⚠ 페이탈 위험 (워3 {:.1}GB · 재실행 권장)", gb));
        } else if snap.wc3_mem_mb >= 3800 {
            extras.push(format!("주의 · 워3 {:.1}GB", gb));
        } else if snap.guard_active {
            extras.push(format!("🛡 끊김방지 ON · 워3 {:.1}GB", gb));
        }
    } else if snap.guard_active {
        extras.push("🛡 절전·끊김방지 활성".to_string());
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

    MenubarState {
        conn_state,
        short_title,
        state_line: snap.status_detail.clone(),
        extra_line,
        clears_line: clears_summary.to_string(),
        server_line: combined_server,
        offset_line: format!("동적 오프셋: {}", snap.offset_summary),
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
    let shared = Arc::new(RwLock::new(Snapshot::default()));
    let shared_catalog = Arc::new(RwLock::new(MapCatalog::default()));
    let _ = SHARED_SNAP.set(Arc::clone(&shared));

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
                let guard_on = GUARD_ENABLED.load(Ordering::Relaxed);
                let guard_active = guard_on && snap.attached;
                snap.guard_enabled = guard_on;
                snap.guard_active = guard_active;
                if guard_active != last_guard_active {
                    last_guard_active = guard_active;
                    if !headless {
                        unsafe { menubar_set_session_guard(if guard_active { 1 } else { 0 }) };
                    }
                }
                if let Ok(mut guard) = shared_bg.write() {
                    *guard = snap.clone();
                }

                // Auto-detect & extract ORDR*.w3x map on startup, on entering/exiting a match,
                // on manual rescan, or every ~5 seconds when a newer map lands in Maps/Download.
                map_scan_ticks += 1;
                let game_toggled = snap.in_game != last_in_game;
                last_in_game = snap.in_game;
                if rescan_now || game_toggled || map_scan_ticks >= MAP_SCAN_INTERVAL_TICKS {
                    map_scan_ticks = 0;
                    if let Some(updated_cat) = map_watcher.refresh(snap.in_game, rescan_now) {
                        if headless {
                            eprintln!("[ordr_helper_mac] {}", updated_cat.status_line);
                        }
                        if let Ok(mut cg) = catalog_bg.write() {
                            *cg = updated_cat.clone();
                        }
                    }
                }

                if let Some(ev) = tracker.observe(&snap) {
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
