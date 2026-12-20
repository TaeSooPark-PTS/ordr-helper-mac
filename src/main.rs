mod clears;
mod json;
mod reader;
mod rules;
mod scanner;
mod server;

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::thread;
use std::time::Duration;

use clears::ClearTracker;
use reader::{Snapshot, WC3Reader};
use server::{LocalServer, PostChatOutcome, DEFAULT_PORT};

extern "C" {
    fn menubar_run(
        on_rescan: extern "C" fn(),
        on_quit: extern "C" fn(),
        on_autochat_changed: extern "C" fn(i32),
        on_manual_clear: extern "C" fn(),
        on_quick_chat: extern "C" fn(*const c_char),
        on_open_rules: extern "C" fn(),
        open_window_on_launch: i32,
    );
    fn menubar_notify_clears_changed();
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

fn push_menubar_state(snap: &Snapshot, clears_summary: &str, rules_summary: &str, server_status: &str) {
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
    let extra_line = if extras.is_empty() {
        rules_summary.to_string()
    } else {
        extras.join("  |  ")
    };

    let c_title = CString::new(short_title).unwrap_or_default();
    let c_state = CString::new(snap.status_detail.clone()).unwrap_or_default();
    let c_extra = CString::new(extra_line).unwrap_or_default();
    let c_clears = CString::new(clears_summary).unwrap_or_default();
    let c_server = CString::new(server_status).unwrap_or_default();
    let c_offset = CString::new(format!("동적 오프셋: {}", snap.offset_summary)).unwrap_or_default();

    unsafe {
        menubar_update(
            conn_state,
            c_title.as_ptr(),
            c_state.as_ptr(),
            c_extra.as_ptr(),
            c_clears.as_ptr(),
            c_server.as_ptr(),
            c_offset.as_ptr(),
        );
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

    let headless = args.iter().any(|a| a == "--headless");
    let background = args.iter().any(|a| a == "--background");
    let shared = Arc::new(RwLock::new(Snapshot::default()));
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

    let (server_opt, server_status) =
        match LocalServer::start(DEFAULT_PORT, Arc::clone(&shared), postchat_handler) {
            Ok(srv) => {
                let msg = format!("웹 브릿지 활성: http://127.0.0.1:{}", srv.port());
                (Some(srv), msg)
            }
            Err(err) => (None, format!("웹 브릿지 오류: {}", err)),
        };

    if headless {
        eprintln!("[ordr_helper_mac] headless mode · {}", server_status);
    }

    let shared_bg = Arc::clone(&shared);
    let srv_status_bg = server_status.clone();
    thread::Builder::new()
        .name("wc3-poller".into())
        .spawn(move || {
            let mut wc3 = WC3Reader::new();
            let mut tracker = ClearTracker::new_default();
            let mut clears_note: Option<String> = None;
            let mut note_ticks: u32 = 0;
            let mut last_log = String::new();

            while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
                if RESCAN_REQUESTED.swap(false, Ordering::Relaxed) {
                    wc3.force_rescan();
                }
                if RELOAD_RULES_REQUESTED.swap(false, Ordering::Relaxed) {
                    wc3.reload_rules_now();
                }
                let snap = wc3.poll();
                if let Ok(mut guard) = shared_bg.write() {
                    *guard = snap.clone();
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
                    push_menubar_state(&snap, &clears_line, &r_summary, &srv_status_bg);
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
    use std::collections::{BTreeSet, HashMap};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_dynamic_scanner_against_installed_wc3() {
        let wc3 = "/Applications/Warcraft III/_retail_/x86_64/Warcraft III.app/Contents/MacOS/Warcraft III";
        if !std::path::Path::new(wc3).exists() {
            return;
        }
        let off = scanner::scan_warcraft_binary(wc3).expect("dynamic scanner failed on installed WC3");
        println!("Dynamic scan completed in {}ms: {}", off.scan_ms, off.summary());

        assert_eq!(off.rva_fp_get_unit_type_id, 0x1e95241);
        assert_eq!(off.rva_fp_cunit_rtti, 0x1c33b90);
        assert_eq!(off.rva_cunit_vtable, 0x2238818);
        assert_eq!(off.rva_object_table_ptr, 0x22c68a0);
        assert_eq!(off.rva_game_war3_ptr, 0x22c8750);
        assert_eq!(off.rva_unit_pool_ptr, 0x22c9cc8);
        assert_eq!(off.expected_unit_size, 0x950);
        assert_eq!(off.game_local_player_offset, 0x2654);
        assert_eq!(off.game_player_count_offset, 0x26c0);
        assert_eq!(off.game_player_array_offset, 0x26c8);
        assert_eq!(off.game_start_loc_table_offset, 0x27b0);
        assert_eq!(off.player_start_loc_idx_offset, 0x4e8);
        assert_eq!(off.player_slot_state_offset, 0x4f0);
        assert_eq!(off.player_game_result_ref_offset, 0x180);
        assert_eq!(off.sync_int_id1_offset, 0x0c);
        assert_eq!(off.sync_int_value_offset, 0xd0);
        assert_eq!(off.player_techtree_offset, 0x638);
        assert_eq!(off.techtree_abil_buckets_offset, 0x80);
        assert_eq!(off.techtree_abil_mask_offset, 0x90);
        assert_eq!(off.techtree_node_key_offset, 0x28);
        assert_eq!(off.techtree_node_flag_offset, 0x2c);
        assert_eq!(off.unit_type_id_offset, 0x70);
        assert_eq!(off.unit_owner_offset, 0x1c4);
        assert_eq!(off.unit_hidden_offset, 0x38);
        assert_eq!(off.unit_hidden_mask, 0x01);
        assert_eq!(off.unit_dead_offset, 0x1c9);
        assert_eq!(off.unit_dead_mask, 0x01);
        assert_eq!(off.unit_illusion_offset, 0x1cb);
        assert_eq!(off.unit_illusion_mask, 0x40);
        assert_eq!(off.unit_pos_ref_offset, 0x498);
        assert_eq!(off.unit_ability_head_offset, 0x6f0);
        assert_eq!(off.unit_inventory_ptr_offset, 0x758);
        assert_eq!(off.unit_vertex_color_offset, 0x914);
        assert_eq!(off.inv_slot_count_offset, 0xd0);
        assert_eq!(off.inv_slots_array_offset, 0xd8);

        assert_eq!(off.game_war3_decrypt.eval(0xf59488586529eb6b), 0);
        assert!(!off.unit_pool_decrypt.ops.is_empty());
    }

    #[test]
    fn test_ordr_techtree_ai_rule() {
        let empty = HashMap::new();
        let mut out = BTreeSet::new();
        reader::evaluate_ordr_techtree_items(&empty, &mut out);
        assert!(out.is_empty());

        let mut ordr = HashMap::new();
        for i in 0..=21 {
            if i == 7 {
                continue;
            }
            ordr.insert(format!("AI{:02}", i), i == 4);
        }
        reader::evaluate_ordr_techtree_items(&ordr, &mut out);
        assert!(out.contains("AI04"));
        assert!(out.contains("AI07"));
        assert!(!out.contains("AI00"));
        assert!(!out.contains("AI21"));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn test_addon_rules_json_override_and_hot_reload() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ordr_rules_test_{}", nonce));
        let path = root.join("addon_rules.json");

        // Starts with defaults when file does not exist
        let mut loader = rules::RuleLoader::new(path.clone());
        assert!(!loader.rules().loaded_from_file);
        assert_eq!(loader.rules().record_items.len(), 22);
        assert_eq!(loader.rules().gorosei.len(), 3);

        // Create default template and verify lossless round-trip
        rules::ensure_rules_template(&path).expect("template write failed");
        assert!(loader.reload_now());
        assert!(loader.rules().loaded_from_file);
        assert_eq!(loader.rules().record_items.len(), 22);
        assert_eq!(loader.rules().banned_vertex_rgb, 0x0026_2626);

        // User edits addon_rules.json to add AI22, new gorosei, and new ability -> hot reloads!
        let mut custom = rules::AddonRules::default();
        custom.record_items.insert("AI22".into());
        custom.gorosei.insert("990o".into(), "신규오로성".into());
        custom
            .tracked_abilities
            .insert("ZZ0A".into(), ("A0ZZ".into(), "신규어빌".into()));
        fs::write(&path, custom.to_pretty_json()).unwrap();

        assert!(loader.reload_now());
        assert!(loader.rules().record_items.contains("AI22"));
        assert_eq!(loader.rules().gorosei.get("990o").map(|s| s.as_str()), Some("신규오로성"));
        assert_eq!(
            loader.rules().tracked_abilities.get("ZZ0A"),
            Some(&("A0ZZ".to_string(), "신규어빌".to_string()))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_clear_tracker_victory_custom_map_data_and_persistence() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ordr_clears_test_{}", nonce));
        let clears_path = root.join("clears.json");
        let cmd_dir = root.join("CustomMapData");
        fs::create_dir_all(cmd_dir.join("ORD")).unwrap();

        fs::write(cmd_dir.join("ORD/old.txt"), "old save data\n").unwrap();

        let mut tracker = ClearTracker::new(clears_path.clone(), cmd_dir.clone());
        assert_eq!(tracker.total_count(), 0);

        let mut snap = Snapshot {
            attached: true,
            in_game: true,
            pid: 1234,
            local_player_id: 0,
            local_player_slot_state: 1,
            local_player_game_result: clears::PLAYER_GAME_RESULT_NEUTRAL,
            owned_unit_total: 14,
            units: [("300h".into(), 2), ("AI00".into(), 1)].into_iter().collect(),
            record_items: vec!["AI00".into()],
            gorosei: vec!["새턴".into()],
            abilities: vec!["원피스".into()],
            evolution_code: Some("E001".into()),
            banned: vec!["200h".into()],
            overlay_session: "sess-clear-1".into(),
            ..Snapshot::default()
        };

        assert!(tracker.observe(&snap).is_none());
        assert_eq!(tracker.total_count(), 0);

        snap.local_player_game_result = clears::PLAYER_GAME_RESULT_VICTORY;
        let ev1 = tracker.observe(&snap).expect("expected memory_victory clear");
        assert_eq!(ev1.total_count, 1);

        assert!(tracker.observe(&snap).is_none());
        assert_eq!(tracker.total_count(), 1);

        thread::sleep(Duration::from_millis(1250));
        fs::write(
            cmd_dir.join("ORD/clear_save.txt"),
            "function PreloadFiles takes nothing returns nothing\n\tcall Preload( \"-load ABCD-1234-CLEAR\" )\nendfunction\n",
        )
        .unwrap();
        let ev2 = tracker.observe(&snap).expect("expected custom_map_data merge");
        assert_eq!(ev2.total_count, 1);

        let reloaded = clears::load_records(&clears_path);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].session_id, "sess-clear-1");
        assert_eq!(reloaded[0].trigger, "memory_victory+custom_map_data");
        assert_eq!(reloaded[0].player_id, 1);
        assert_eq!(reloaded[0].owned_unit_total, 14);
        assert_eq!(reloaded[0].record_items, vec!["AI00"]);
        assert_eq!(reloaded[0].gorosei, vec!["새턴"]);
        assert_eq!(reloaded[0].abilities, vec!["원피스"]);
        assert_eq!(reloaded[0].evolution_code.as_deref(), Some("E001"));
        assert_eq!(reloaded[0].banned, vec!["200h"]);
        assert_eq!(reloaded[0].save_file.as_deref(), Some("ORD/clear_save.txt"));
        assert_eq!(reloaded[0].save_snippet.as_deref(), Some("-load ABCD-1234-CLEAR"));

        let snap2 = Snapshot {
            in_game: true,
            local_player_id: 2,
            owned_unit_total: 9,
            overlay_session: "sess-manual-2".into(),
            ..Snapshot::default()
        };
        let mut tracker2 = ClearTracker::new(clears_path.clone(), cmd_dir.clone());
        assert_eq!(tracker2.total_count(), 1);
        let ev3 = tracker2.record_manual(&snap2).expect("manual clear save failed");
        assert_eq!(ev3.total_count, 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_local_http_server_protocol_postchat_and_security() {
        let shared = Arc::new(RwLock::new(Snapshot {
            attached: true,
            in_game: true,
            pid: 999,
            local_player_id: 0,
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

        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let cap_clone = Arc::clone(&captured);
        let handler = Arc::new(move |_snap: &Snapshot, cmd: &str| {
            cap_clone.lock().unwrap().push(cmd.to_string());
            PostChatOutcome::CopiedOnly
        });

        let srv = LocalServer::start(25627, shared, handler).expect("start test server");

        fn raw_http(req: &str) -> String {
            let mut s = TcpStream::connect("127.0.0.1:25627").expect("connect");
            s.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            resp
        }

        let r1 = raw_http("GET /status HTTP/1.1\r\nHost: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\n\r\n");
        assert!(r1.starts_with("HTTP/1.1 200 OK"));
        assert!(r1.contains("Access-Control-Allow-Origin: https://tmo.gg"));
        assert!(r1.contains("Access-Control-Allow-Private-Network: true"));
        assert!(r1.contains(r#""client":"native""#));

        let r2 = raw_http("OPTIONS /warcraft3/datas HTTP/1.1\r\nHost: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\n\r\n");
        assert!(r2.starts_with("HTTP/1.1 204 No Content"));

        let r3 = raw_http("GET /warcraft3/datas HTTP/1.1\r\nHost: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\n\r\n");
        assert!(r3.starts_with("HTTP/1.1 200 OK"));
        assert!(r3.contains(r#""300h":2"#));
        assert!(r3.contains(r#""banned":["200h"]"#));

        let r4 = raw_http(
            "GET /warcraft3/postchat/%EB%A0%88%EB%B2%A0%EC%B9%B4%EC%A1%B0%ED%95%A9?buildHelperSession=s1 HTTP/1.1\r\n\
             Host: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\n\r\n",
        );
        assert!(r4.starts_with("HTTP/1.1 200 OK"));
        assert!(r4.contains(r#""mode":"copied""#));
        assert!(r4.contains("레베카조합"));
        assert_eq!(captured.lock().unwrap().as_slice(), &["레베카조합"]);

        let r5 = raw_http(
            "GET /warcraft3/postchat/bad%0Aline HTTP/1.1\r\n\
             Host: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\n\r\n",
        );
        assert!(r5.starts_with("HTTP/1.1 400 Bad Request"));

        let r6 = raw_http(
            "GET /warcraft3/postchat/rebecca HTTP/1.1\r\n\
             Host: 127.0.0.1:25627\r\nOrigin: https://evil.example\r\n\r\n",
        );
        assert!(r6.starts_with("HTTP/1.1 403 Forbidden"));

        let r7 = raw_http(
            "POST /warcraft3/build-helper/overlay HTTP/1.1\r\n\
             Host: 127.0.0.1:25627\r\nOrigin: https://tmo.gg\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert!(r7.starts_with("HTTP/1.1 200 OK"));
        assert!(r7.contains(r#""ok":true"#));

        srv.stop();
    }
}
