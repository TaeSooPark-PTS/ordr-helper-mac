//! Zero-crate, read-only Warcraft III `.w3x` (MPQ v1/v2) auto-detector and ORDR catalog extractor.
//!
//! Automatically discovers the active/latest `ORDR*.w3x` map in Warcraft III's Maps folder
//! (and `War3Log.txt` while in-game), extracts `war3map.wts`, `war3map.w3u`, `war3map.w3a`,
//! `war3map.j`, and embedded 64x64 DDS unit icons using streaming file I/O + macOS system
//! `libz`/`libbz2`, and caches `units.json`, `recipes.json`, and `icons/*.png` per map version.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

use crate::json::{escape_json, parse_json, JsonVal};

extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    fn uncompress(
        dest: *mut u8,
        dest_len: *mut usize,
        source: *const u8,
        source_len: usize,
    ) -> i32;
    fn compress2(
        dest: *mut u8,
        dest_len: *mut usize,
        source: *const u8,
        source_len: usize,
        level: i32,
    ) -> i32;
    fn BZ2_bzBuffToBuffDecompress(
        dest: *mut u8,
        dest_len: *mut u32,
        source: *const u8,
        source_len: u32,
        small: i32,
        verbosity: i32,
    ) -> i32;
}

const CACHE_SCHEMA_VERSION: u32 = 1;
const MAX_CACHED_VERSIONS: usize = 3;
const MIN_ORDR_MAP_BYTES: u64 = 1_000_000;

// ---------------------------------------------------------------------------
// Public Catalog Snapshot (shared with HTTP server and UI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MapCatalog {
    pub ready: bool,
    pub map_name: String,
    pub map_label: String,
    pub map_path: PathBuf,
    pub cache_dir: PathBuf,
    pub catalog_version: String,
    pub unit_count: usize,
    pub recipe_count: usize,
    pub icon_count: usize,
    pub extract_ms: u64,
    pub from_cache: bool,
    pub catalog_json: String,
    pub status_line: String,
    pub error: Option<String>,
}

impl Default for MapCatalog {
    fn default() -> Self {
        Self {
            ready: false,
            map_name: String::new(),
            map_label: String::new(),
            map_path: PathBuf::new(),
            cache_dir: PathBuf::new(),
            catalog_version: String::new(),
            unit_count: 0,
            recipe_count: 0,
            icon_count: 0,
            extract_ms: 0,
            from_cache: false,
            catalog_json: r#"{"apiVersion":1,"ready":false,"mapName":"","mapLabel":"","version":"","units":{},"recipes":[]}"#.to_string(),
            status_line: "맵 스캔 대기 중 (ORDR*.w3x 자동 탐색)".to_string(),
            error: None,
        }
    }
}

/// Tracks the currently loaded ORDR map and automatically re-extracts when a newer or different
/// `.w3x` map appears or is loaded in Warcraft III.
pub struct MapCatalogWatcher {
    maps_dir: PathBuf,
    log_path: PathBuf,
    cache_root: PathBuf,
    current_stamp: Option<(PathBuf, u64, u128)>,
    current: MapCatalog,
}

impl MapCatalogWatcher {
    pub fn new_default() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let wc3_base = PathBuf::from(&home).join("Library/Application Support/Blizzard/Warcraft III");
        let app_support = PathBuf::from(&home).join("Library/Application Support/ordr_helper_mac");
        Self {
            maps_dir: wc3_base.join("Maps"),
            log_path: wc3_base.join("Logs/War3Log.txt"),
            cache_root: app_support.join("map_cache"),
            current_stamp: None,
            current: MapCatalog::default(),
        }
    }

    /// Checks whether the active/latest `ORDR*.w3x` map changed. Returns `Some(&MapCatalog)` only
    /// when the catalog was newly loaded, updated, or its error state changed.
    pub fn refresh(&mut self, in_game: bool, force: bool) -> Option<&MapCatalog> {
        let Some(map_path) = resolve_ordr_map_in(&self.maps_dir, &self.log_path, in_game) else {
            let msg = format!(
                "ORDR*.w3x 맵을 찾지 못했습니다 ({})",
                self.maps_dir.join("Download").display()
            );
            if self.current.error.as_deref() != Some(msg.as_str()) || self.current.ready {
                self.current = MapCatalog {
                    status_line: "맵 미발견 · Maps/Download에 ORDR*.w3x 필요".to_string(),
                    error: Some(msg),
                    ..MapCatalog::default()
                };
                self.current_stamp = None;
                return Some(&self.current);
            }
            return None;
        };

        let stamp = match file_stamp(&map_path) {
            Some((sz, mt)) => (map_path.clone(), sz, mt),
            None => return None,
        };

        if !force && self.current_stamp.as_ref() == Some(&stamp) && self.current.ready {
            return None;
        }

        match load_or_extract_cached(&map_path, &self.cache_root, force) {
            Ok(cat) => {
                self.current_stamp = Some(stamp);
                self.current = cat;
                prune_old_caches(&self.cache_root, &self.current.cache_dir, MAX_CACHED_VERSIONS);
                Some(&self.current)
            }
            Err(err) => {
                let status = format!("맵 추출 오류: {}", err);
                if self.current.error.as_deref() != Some(err.as_str()) {
                    self.current = MapCatalog {
                        map_name: file_name_str(&map_path),
                        map_label: map_label_from_path(&map_path),
                        map_path,
                        status_line: status,
                        error: Some(err),
                        ..MapCatalog::default()
                    };
                    self.current_stamp = Some(stamp);
                    return Some(&self.current);
                }
                None
            }
        }
    }

    pub fn current(&self) -> &MapCatalog {
        &self.current
    }
}

// ---------------------------------------------------------------------------
// Automatic ORDR*.w3x Discovery (War3Log.txt + Recursive Maps/ Natural Sort)
// ---------------------------------------------------------------------------

pub fn default_wc3_maps_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/Blizzard/Warcraft III/Maps")
}

pub fn default_wc3_log_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join("Library/Application Support/Blizzard/Warcraft III/Logs/War3Log.txt")
}

pub fn is_ordr_map_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("ordr") && lower.ends_with(".w3x")
}

/// Natural numeric version key extracted from a map filename.
/// Example: `ORDR_S2_2.335[R].w3x` -> `[2, 2, 335]`, `ORDR_S3_1.0[R].w3x` -> `[3, 1, 0]`.
pub fn parse_natural_version(name: &str) -> Vec<u64> {
    let mut nums = Vec::new();
    let mut cur: Option<u64> = None;
    for b in name.bytes() {
        if b.is_ascii_digit() {
            let d = (b - b'0') as u64;
            cur = Some(cur.unwrap_or(0).saturating_mul(10).saturating_add(d));
        } else if let Some(n) = cur.take() {
            nums.push(n);
        }
    }
    if let Some(n) = cur {
        nums.push(n);
    }
    nums
}

/// Parses the tail of `War3Log.txt` to find the most recently opened `ORDR*.w3x` map path.
pub fn find_recent_ordr_map_in_log(log_path: &Path) -> Option<PathBuf> {
    let mut f = File::open(log_path).ok()?;
    let len = f.metadata().ok()?.len();
    let read_len = len.min(64 * 1024);
    f.seek(SeekFrom::Start(len - read_len)).ok()?;
    let mut buf = vec![0u8; read_len as usize];
    f.read_exact(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);

    for line in text.lines().rev() {
        let rest = line
            .split_once("Opening map - ")
            .or_else(|| line.split_once("Opening mod - "))
            .map(|(_, r)| r.trim());
        if let Some(raw_path) = rest {
            let p = PathBuf::from(raw_path);
            let name = file_name_str(&p);
            if is_ordr_map_filename(&name) && p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn collect_ordr_maps_recursive(dir: &Path, depth: u32, out: &mut Vec<(PathBuf, u128)>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_ordr_maps_recursive(&path, depth - 1, out);
        } else if meta.is_file() && meta.len() >= MIN_ORDR_MAP_BYTES {
            let name = file_name_str(&path);
            if is_ordr_map_filename(&name) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                out.push((path, mtime));
            }
        }
    }
}

/// Resolves the best `ORDR*.w3x` map to use:
/// - While `in_game` is true, prefers the exact map recorded by Warcraft III in `War3Log.txt`
///   (so joining a lobby on an older or newer version matches that match 1:1).
/// - Outside a match (or if the log doesn't point to an ORDR map), selects the highest-version
///   `ORDR*.w3x` found under `maps_dir` (including `Download/`), tie-breaking by newest mtime.
pub fn resolve_ordr_map_in(maps_dir: &Path, log_path: &Path, in_game: bool) -> Option<PathBuf> {
    if in_game {
        if let Some(p) = find_recent_ordr_map_in_log(log_path) {
            return Some(p);
        }
    }
    let mut found = Vec::new();
    collect_ordr_maps_recursive(maps_dir, 3, &mut found);
    found.sort_by(|(pa, ma), (pb, mb)| {
        let na = file_name_str(pa);
        let nb = file_name_str(pb);
        let va = parse_natural_version(&na);
        let vb = parse_natural_version(&nb);
        vb.cmp(&va).then_with(|| mb.cmp(ma)).then_with(|| nb.cmp(&na))
    });
    if let Some((best, _)) = found.into_iter().next() {
        return Some(best);
    }
    find_recent_ordr_map_in_log(log_path)
}

fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn map_label_from_path(path: &Path) -> String {
    let name = file_name_str(path);
    name.strip_suffix(".w3x")
        .or_else(|| name.strip_suffix(".W3X"))
        .unwrap_or(&name)
        .to_string()
}

fn sanitize_cache_key(name: &str, size: u64, mtime: u128) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mtime_secs = (mtime / 1_000_000_000) as u64;
    format!("v{}_{}_{}_{}", CACHE_SCHEMA_VERSION, clean, size, mtime_secs)
}

// ---------------------------------------------------------------------------
// Cache Loading / Saving / Pruning & Standalone CLI Extractor
// ---------------------------------------------------------------------------

fn load_or_extract_cached(
    map_path: &Path,
    cache_root: &Path,
    force_reextract: bool,
) -> Result<MapCatalog, String> {
    let (size, mtime) =
        file_stamp(map_path).ok_or_else(|| format!("맵 파일 읽기 실패: {}", map_path.display()))?;
    let map_label = map_label_from_path(map_path);
    let key = sanitize_cache_key(&map_label, size, mtime);
    let cache_dir = cache_root.join(&key);

    if !force_reextract {
        if let Some(cat) = try_load_cached(map_path, &cache_dir, &key) {
            return Ok(cat);
        }
    }

    extract_map_to_dir(map_path, &cache_dir, Some(&key))
}

fn try_load_cached(map_path: &Path, cache_dir: &Path, version_key: &str) -> Option<MapCatalog> {
    let t0 = Instant::now();
    let meta_str = fs::read_to_string(cache_dir.join("meta.json")).ok()?;
    let JsonVal::Obj(meta) = parse_json(&meta_str)? else {
        return None;
    };
    let schema = match meta.get("schema") {
        Some(JsonVal::Num(n)) => *n as u32,
        _ => 0,
    };
    if schema != CACHE_SCHEMA_VERSION {
        return None;
    }
    let unit_count = match meta.get("unitCount") {
        Some(JsonVal::Num(n)) => *n as usize,
        _ => 0,
    };
    let recipe_count = match meta.get("recipeCount") {
        Some(JsonVal::Num(n)) => *n as usize,
        _ => 0,
    };
    let icon_count = match meta.get("iconCount") {
        Some(JsonVal::Num(n)) => *n as usize,
        _ => 0,
    };
    let units_json = fs::read_to_string(cache_dir.join("units.json")).ok()?;
    let recipes_json = fs::read_to_string(cache_dir.join("recipes.json")).ok()?;

    let map_name = file_name_str(map_path);
    let map_label = map_label_from_path(map_path);
    let catalog_json = build_combined_catalog_json(
        &map_name,
        &map_label,
        version_key,
        unit_count,
        recipe_count,
        icon_count,
        &units_json,
        &recipes_json,
    );
    let elapsed = t0.elapsed().as_millis() as u64;
    let status_line = format!(
        "맵: {} ({}유닛 · {}조합 · {}아이콘 · 캐시)",
        map_label, unit_count, recipe_count, icon_count
    );

    Some(MapCatalog {
        ready: true,
        map_name,
        map_label,
        map_path: map_path.to_path_buf(),
        cache_dir: cache_dir.to_path_buf(),
        catalog_version: version_key.to_string(),
        unit_count,
        recipe_count,
        icon_count,
        extract_ms: elapsed,
        from_cache: true,
        catalog_json,
        status_line,
        error: None,
    })
}

fn prune_old_caches(cache_root: &Path, keep_dir: &Path, keep_count: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else {
        return;
    };
    let mut dirs: Vec<(PathBuf, u128)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() || p == keep_dir {
            continue;
        }
        let mt = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        dirs.push((p, mt));
    }
    dirs.sort_by(|a, b| b.1.cmp(&a.1));
    let allowed_others = keep_count.saturating_sub(1);
    for (old, _) in dirs.into_iter().skip(allowed_others) {
        let _ = fs::remove_dir_all(old);
    }
}

/// Extracts `units.json`, `recipes.json`, `meta.json`, and `icons/*.png` from a `.w3x` map
/// into `out_dir` and returns the in-memory `MapCatalog`.
pub fn extract_map_to_dir(
    map_path: &Path,
    out_dir: &Path,
    version_key: Option<&str>,
) -> Result<MapCatalog, String> {
    let t0 = Instant::now();
    let (size, mtime) =
        file_stamp(map_path).ok_or_else(|| format!("맵 파일 접근 불가: {}", map_path.display()))?;
    let map_name = file_name_str(map_path);
    let map_label = map_label_from_path(map_path);
    let key = version_key
        .map(str::to_string)
        .unwrap_or_else(|| sanitize_cache_key(&map_label, size, mtime));

    let mut mpq = MpqArchive::open(map_path)?;

    let wts_bytes = mpq
        .extract("war3map.wts")
        .ok_or_else(|| "war3map.wts 추출 실패".to_string())?;
    let w3u_bytes = mpq
        .extract("war3map.w3u")
        .ok_or_else(|| "war3map.w3u 추출 실패".to_string())?;
    let w3a_bytes = mpq
        .extract("war3map.w3a")
        .ok_or_else(|| "war3map.w3a 추출 실패".to_string())?;
    let jass_bytes = mpq
        .extract("war3map.j")
        .ok_or_else(|| "war3map.j 추출 실패".to_string())?;

    let wts = parse_wts(&String::from_utf8_lossy(&wts_bytes));
    let w3u = parse_w3_obj(&w3u_bytes, false, &wts)?;
    let w3a = parse_w3_obj(&w3a_bytes, true, &wts)?;
    let jass_text = String::from_utf8_lossy(&jass_bytes);
    let parsed_j = parse_jass_data(&jass_text);

    // Collect every unit that participates in recipes (as target, ingredient, or UPUN upgrade)
    // plus any unit present in the tier table or common tier.
    let mut relevant_ids = BTreeSet::<String>::new();
    for rec in &parsed_j.recipes {
        relevant_ids.insert(rec.target_id.clone());
        for (ing_id, _) in &rec.unit_ingredients {
            relevant_ids.insert(ing_id.clone());
        }
        for up_id in &rec.upgrades_to {
            relevant_ids.insert(up_id.clone());
        }
    }
    for uid in parsed_j.tier_table.keys() {
        relevant_ids.insert(uid.clone());
    }
    for (uid, props) in &w3u {
        if let Some(PropVal::Str(name)) = props.get("unam") {
            let clean = strip_wc3_colors(name);
            if clean.contains("- 흔함") {
                relevant_ids.insert(uid.clone());
            }
        }
    }

    // Build reverse upgrade map from both UPUN hints and actual recipe edges.
    let mut used_in_map: HashMap<String, BTreeSet<String>> = HashMap::new();
    for rec in &parsed_j.recipes {
        for (ing_id, _) in &rec.unit_ingredients {
            used_in_map
                .entry(ing_id.clone())
                .or_default()
                .insert(rec.target_id.clone());
        }
        for up_id in &rec.upgrades_to {
            used_in_map
                .entry(rec.target_id.clone())
                .or_default()
                .insert(up_id.clone());
        }
    }

    // Prepare output directories.
    let icons_dir = out_dir.join("icons");
    fs::create_dir_all(&icons_dir)
        .map_err(|e| format!("캐시 디렉토리 생성 실패 ({}): {}", icons_dir.display(), e))?;

    // Extract unit records and icons.
    let mut units: BTreeMap<String, ExtractedUnit> = BTreeMap::new();
    let mut icon_count = 0usize;
    let mut icon_png_cache: HashMap<String, Option<Vec<u8>>> = HashMap::new();

    for uid in &relevant_ids {
        let props = w3u.get(uid);
        let raw_name = props
            .and_then(|p| prop_str(p, "unam"))
            .unwrap_or_else(|| uid.clone());
        let clean_full = strip_wc3_colors(&raw_name);
        let uabi_str = props.and_then(|p| prop_str(p, "uabi")).unwrap_or_default();
        let abil_ids: Vec<&str> = uabi_str
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        let tier = detect_tier(uid, &clean_full, &abil_ids, &w3a, &parsed_j.tier_table);
        let display_name = strip_tier_suffix(&clean_full);
        let mem_id: String = uid.chars().rev().collect();

        let dmg = props.and_then(|p| prop_int(p, "ua1b")).unwrap_or(0);
        let cooldown = props.and_then(|p| prop_float(p, "ua1c")).unwrap_or(0.0);
        let range = props.and_then(|p| prop_int(p, "ua1r")).unwrap_or(0);
        let atk_type = props.and_then(|p| prop_str(p, "ua1t")).unwrap_or_default();

        let attrs = analyze_unit_abilities(&abil_ids, &w3a);
        let chat_cmds = parsed_j.chat_cmds.get(uid).cloned().unwrap_or_default();
        let used_in = used_in_map
            .get(uid)
            .map(|s| s.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();

        // Extract icon (with extension normalization & war3map.j icon table fallback).
        let uico = props.and_then(|p| prop_str(p, "uico")).unwrap_or_default();
        let j_icon = parsed_j.icon_paths.get(uid).cloned().unwrap_or_default();
        let mut has_icon = false;

        let mut candidate_paths = Vec::new();
        if !uico.is_empty() {
            push_icon_candidates(&uico, &mut candidate_paths);
        }
        if !j_icon.is_empty() && j_icon != uico {
            push_icon_candidates(&j_icon, &mut candidate_paths);
        }

        for cand in candidate_paths {
            let key_lower = cand.to_ascii_lowercase();
            let png_opt = if let Some(cached) = icon_png_cache.get(&key_lower) {
                cached.as_ref()
            } else {
                let extracted = mpq
                    .extract(&cand)
                    .and_then(|blob| decode_dds(&blob))
                    .and_then(|(w, h, rgba)| encode_png(w, h, &rgba));
                icon_png_cache.insert(key_lower.clone(), extracted);
                icon_png_cache.get(&key_lower).and_then(|o| o.as_ref())
            };
            if let Some(png_bytes) = png_opt {
                if is_safe_fourcc(uid) {
                    let out_png = icons_dir.join(format!("{}.png", uid));
                    if fs::write(&out_png, png_bytes).is_ok() {
                        has_icon = true;
                        icon_count += 1;
                    }
                }
                break;
            }
        }

        units.insert(
            uid.clone(),
            ExtractedUnit {
                id: uid.clone(),
                mem_id,
                name: display_name,
                full_name: clean_full,
                tier,
                dmg,
                cooldown,
                range,
                atk_type,
                has_icon,
                chat_cmds,
                used_in,
                attrs,
            },
        );
    }

    let units_json = serialize_units_json(&units);
    let recipes_json = serialize_recipes_json(&parsed_j.recipes);
    let elapsed_ms = t0.elapsed().as_millis() as u64;

    let unit_count = units.len();
    let recipe_count = parsed_j.recipes.len();

    let meta_json = format!(
        "{{\"schema\":{},\"mapName\":\"{}\",\"mapLabel\":\"{}\",\"version\":\"{}\",\"size\":{},\"unitCount\":{},\"recipeCount\":{},\"iconCount\":{},\"extractMs\":{}}}",
        CACHE_SCHEMA_VERSION,
        escape_json(&map_name),
        escape_json(&map_label),
        escape_json(&key),
        size,
        unit_count,
        recipe_count,
        icon_count,
        elapsed_ms
    );

    // Atomic-ish write of cache files.
    fs::write(out_dir.join("units.json"), &units_json)
        .map_err(|e| format!("units.json 저장 실패: {}", e))?;
    fs::write(out_dir.join("recipes.json"), &recipes_json)
        .map_err(|e| format!("recipes.json 저장 실패: {}", e))?;
    fs::write(out_dir.join("meta.json"), &meta_json)
        .map_err(|e| format!("meta.json 저장 실패: {}", e))?;

    let catalog_json = build_combined_catalog_json(
        &map_name,
        &map_label,
        &key,
        unit_count,
        recipe_count,
        icon_count,
        &units_json,
        &recipes_json,
    );

    let status_line = format!(
        "맵: {} ({}유닛 · {}조합 · {}아이콘 · {}ms)",
        map_label, unit_count, recipe_count, icon_count, elapsed_ms
    );

    // Release temporary parsing buffers (war3map.j / w3a / wts) back to macOS immediately so
    // background footprint stays minimal (~10-12 MB) right after a cold map extraction.
    drop(units);
    drop(parsed_j);
    drop(w3a);
    drop(w3u);
    drop(wts);
    drop(jass_bytes);
    drop(w3a_bytes);
    drop(w3u_bytes);
    drop(wts_bytes);
    drop(mpq);
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }

    Ok(MapCatalog {
        ready: true,
        map_name,
        map_label,
        map_path: map_path.to_path_buf(),
        cache_dir: out_dir.to_path_buf(),
        catalog_version: key,
        unit_count,
        recipe_count,
        icon_count,
        extract_ms: elapsed_ms,
        from_cache: false,
        catalog_json,
        status_line,
        error: None,
    })
}

fn build_combined_catalog_json(
    map_name: &str,
    map_label: &str,
    version: &str,
    unit_count: usize,
    recipe_count: usize,
    icon_count: usize,
    units_json: &str,
    recipes_json: &str,
) -> String {
    let mut out = String::with_capacity(units_json.len() + recipes_json.len() + 256);
    out.push_str(r#"{"apiVersion":1,"ready":true,"mapName":""#);
    out.push_str(&escape_json(map_name));
    out.push_str(r#"","mapLabel":""#);
    out.push_str(&escape_json(map_label));
    out.push_str(r#"","version":""#);
    out.push_str(&escape_json(version));
    out.push_str(r#"","unitCount":"#);
    out.push_str(&unit_count.to_string());
    out.push_str(r#","recipeCount":"#);
    out.push_str(&recipe_count.to_string());
    out.push_str(r#","iconCount":"#);
    out.push_str(&icon_count.to_string());
    out.push_str(r#","units":"#);
    out.push_str(units_json);
    out.push_str(r#","recipes":"#);
    out.push_str(recipes_json);
    out.push('}');
    out
}

pub fn is_safe_fourcc(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn push_icon_candidates(raw: &str, out: &mut Vec<String>) {
    let norm = raw.trim().replace('/', "\\");
    if norm.is_empty() {
        return;
    }
    let lower = norm.to_ascii_lowercase();
    if lower.ends_with(".blp") {
        let stem = &norm[..norm.len() - 4];
        out.push(norm.clone());
        out.push(format!("{}.dds", stem));
    } else if lower.ends_with(".dds") {
        out.push(norm);
    } else {
        out.push(format!("{}.dds", norm));
        out.push(format!("{}.blp", norm));
        out.push(norm);
    }
}

// ---------------------------------------------------------------------------
// Data Structures & Serialization
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ExtractedSkill {
    name: String,
    desc: String,
}

#[derive(Debug, Clone, Default)]
struct UnitAttrs {
    dmg_type: &'static str, // "magic" | "phys" | "both" | "none"
    slow_pct: u32,
    armor_shred: u32,
    magic_amp: bool,
    stun: bool,
    splash: bool,
    utility: bool,
    skills: Vec<ExtractedSkill>,
}

#[derive(Debug, Clone)]
struct ExtractedUnit {
    id: String,
    mem_id: String,
    name: String,
    full_name: String,
    tier: &'static str,
    dmg: i32,
    cooldown: f32,
    range: i32,
    atk_type: String,
    has_icon: bool,
    chat_cmds: Vec<String>,
    used_in: Vec<String>,
    attrs: UnitAttrs,
}

#[derive(Debug, Clone)]
struct ExtractedRecipe {
    id: String,
    target_id: String,
    target_qty: i32,
    unit_ingredients: Vec<(String, i32)>,
    wood: i32,
    gold: i32,
    items: Vec<(String, i32)>,
    upgrades_to: Vec<String>,
    conditions: Vec<(String, i32)>,
}

fn serialize_units_json(units: &BTreeMap<String, ExtractedUnit>) -> String {
    let mut out = String::with_capacity(units.len() * 480);
    out.push('{');
    for (idx, (uid, u)) in units.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escape_json(uid));
        out.push_str(r#"":{"id":""#);
        out.push_str(&escape_json(&u.id));
        out.push_str(r#"","memId":""#);
        out.push_str(&escape_json(&u.mem_id));
        out.push_str(r#"","name":""#);
        out.push_str(&escape_json(&u.name));
        out.push_str(r#"","fullName":""#);
        out.push_str(&escape_json(&u.full_name));
        out.push_str(r#"","tier":""#);
        out.push_str(u.tier);
        out.push_str(r#"","dmg":"#);
        out.push_str(&u.dmg.to_string());
        out.push_str(r#","cd":"#);
        let cd = if u.cooldown.is_finite() { u.cooldown } else { 0.0 };
        out.push_str(&format!("{:.2}", cd));
        out.push_str(r#","range":"#);
        out.push_str(&u.range.to_string());
        out.push_str(r#","atkType":""#);
        out.push_str(&escape_json(&u.atk_type));
        out.push_str(r#"","hasIcon":"#);
        out.push_str(if u.has_icon { "true" } else { "false" });
        out.push_str(r#","dmgType":""#);
        out.push_str(u.attrs.dmg_type);
        out.push_str(r#"","slow":"#);
        out.push_str(&u.attrs.slow_pct.to_string());
        out.push_str(r#","armor":"#);
        out.push_str(&u.attrs.armor_shred.to_string());
        out.push_str(r#","magicAmp":"#);
        out.push_str(if u.attrs.magic_amp { "true" } else { "false" });
        out.push_str(r#","stun":"#);
        out.push_str(if u.attrs.stun { "true" } else { "false" });
        out.push_str(r#","splash":"#);
        out.push_str(if u.attrs.splash { "true" } else { "false" });
        out.push_str(r#","utility":"#);
        out.push_str(if u.attrs.utility { "true" } else { "false" });

        out.push_str(r#","chat":["#);
        for (i, c) in u.chat_cmds.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(c));
            out.push('"');
        }
        out.push_str(r#"],"usedIn":["#);
        for (i, up) in u.used_in.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(&escape_json(up));
            out.push('"');
        }
        out.push_str(r#"],"skills":["#);
        for (i, sk) in u.attrs.skills.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(r#"{"name":""#);
            out.push_str(&escape_json(&sk.name));
            out.push_str(r#"","desc":""#);
            out.push_str(&escape_json(&sk.desc));
            out.push_str(r#""}"#);
        }
        out.push_str("]}");
    }
    out.push('}');
    out
}

fn serialize_recipes_json(recipes: &[ExtractedRecipe]) -> String {
    let mut out = String::with_capacity(recipes.len() * 200);
    out.push('[');
    for (idx, r) in recipes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(r#"{"id":""#);
        out.push_str(&escape_json(&r.id));
        out.push_str(r#"","target":""#);
        out.push_str(&escape_json(&r.target_id));
        out.push_str(r#"","qty":"#);
        out.push_str(&r.target_qty.to_string());
        out.push_str(r#","wood":"#);
        out.push_str(&r.wood.to_string());
        out.push_str(r#","gold":"#);
        out.push_str(&r.gold.to_string());
        out.push_str(r#","ingredients":["#);
        for (i, (ing, qty)) in r.unit_ingredients.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(r#"{"id":""#);
            out.push_str(&escape_json(ing));
            out.push_str(r#"","qty":"#);
            out.push_str(&qty.to_string());
            out.push('}');
        }
        out.push_str(r#"],"items":["#);
        for (i, (it, qty)) in r.items.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(r#"{"id":""#);
            out.push_str(&escape_json(it));
            out.push_str(r#"","qty":"#);
            out.push_str(&qty.to_string());
            out.push('}');
        }
        out.push_str(r#"],"conditions":["#);
        for (i, (tag, val)) in r.conditions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(r#"{"tag":""#);
            out.push_str(&escape_json(tag));
            out.push_str(r#"","label":""#);
            out.push_str(&escape_json(&condition_label(tag, *val)));
            out.push_str(r#"","val":"#);
            out.push_str(&val.to_string());
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push(']');
    out
}

fn condition_label(tag: &str, val: i32) -> String {
    match tag {
        "UBAN" => "중복 불가".to_string(),
        "KING" => "패왕의 길".to_string(),
        "RMAX" => format!("{}R 이하", val),
        "CHCT" => format!("변화 횟수 {}", val),
        "SKPT" => format!("특성포인트 {}", val),
        "PICK" => "랜덤전용 선택".to_string(),
        "GREN" => "그린블러드".to_string(),
        "IFCT" => format!("목재 {}+", val),
        "SPEC" => "특수 조건".to_string(),
        "RDUN" => "랜덤 조건".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Tier & Skill Attribute Analysis
// ---------------------------------------------------------------------------

fn detect_tier(
    uid: &str,
    clean_name: &str,
    abil_ids: &[&str],
    w3a: &HashMap<String, HashMap<String, PropVal>>,
    tier_table: &HashMap<String, u32>,
) -> &'static str {
    // 1. Check authoritative name suffix ("... - 전설", "... - 흔함", etc.)
    if let Some((_, suffix)) = clean_name.rsplit_once(" - ") {
        let s = suffix.trim();
        if let Some(t) = korean_tier_to_code(s) {
            return t;
        }
    }
    // 2. Check war3map.j tier table (1=초월 .. 9=왜곡)
    if let Some(&tnum) = tier_table.get(uid) {
        match tnum {
            1 => return "transcendent",
            2 => return "immortal",
            3 => return "eternal",
            4 => return "limited",
            5 => return "mythic",
            6 => return "altered",
            7 => return "legend",
            8 => return "hidden",
            9 => return "distorted",
            _ => {}
        }
    }
    // 3. Check marker abilities in war3map.w3a (#전설유닛, !초월공용, etc.)
    for ab in abil_ids {
        if let Some(ap) = w3a.get(*ab) {
            if let Some(an) = prop_str(ap, "anam") {
                if an.contains("초월") {
                    return "transcendent";
                }
                if an.contains("불멸") {
                    return "immortal";
                }
                if an.contains("영원") {
                    return "eternal";
                }
                if an.contains("제한") {
                    return "limited";
                }
                if an.contains("신비") {
                    return "mythic";
                }
                if an.contains("변화") {
                    return "altered";
                }
                if an.contains("전설") {
                    return "legend";
                }
                if an.contains("히든") {
                    return "hidden";
                }
                if an.contains("왜곡") {
                    return "distorted";
                }
            }
        }
    }
    if clean_name.contains("세라핌") {
        return "token";
    }
    "token"
}

fn korean_tier_to_code(s: &str) -> Option<&'static str> {
    if s.contains("안흔함") {
        return Some("uncommon");
    }
    if s.contains("흔함") {
        return Some("common");
    }
    if s.contains("특별") {
        return Some("special");
    }
    if s.contains("희귀") {
        return Some("rare");
    }
    if s.contains("히든") {
        return Some("hidden");
    }
    if s.contains("전설") {
        return Some("legend");
    }
    if s.contains("변화") {
        return Some("altered");
    }
    if s.contains("왜곡") {
        return Some("distorted");
    }
    if s.contains("초월") {
        return Some("transcendent");
    }
    if s.contains("불멸") {
        return Some("immortal");
    }
    if s.contains("영원") {
        return Some("eternal");
    }
    if s.contains("제한") {
        return Some("limited");
    }
    if s.contains("신비") {
        return Some("mythic");
    }
    None
}

fn strip_tier_suffix(clean_name: &str) -> String {
    if let Some((head, suffix)) = clean_name.rsplit_once(" - ") {
        if korean_tier_to_code(suffix.trim()).is_some() {
            return head.trim().to_string();
        }
    }
    clean_name.trim().to_string()
}

fn clean_skill_name(raw: &str) -> String {
    let stripped = strip_wc3_colors(raw);
    // Strip ORDR internal prefixes like "!0504_금전감각" -> "금전감각"
    if let Some(rest) = stripped.strip_prefix('!') {
        if let Some((_, after)) = rest.split_once('_') {
            return after.trim().to_string();
        }
        return rest.trim().to_string();
    }
    stripped
}

fn analyze_unit_abilities(
    abil_ids: &[&str],
    w3a: &HashMap<String, HashMap<String, PropVal>>,
) -> UnitAttrs {
    let mut attrs = UnitAttrs {
        dmg_type: "none",
        ..UnitAttrs::default()
    };
    let mut has_magic = false;
    let mut has_phys = false;

    for ab in abil_ids {
        let Some(ap) = w3a.get(*ab) else {
            continue;
        };
        let raw_name = prop_str(ap, "anam").unwrap_or_default();
        let raw_tip = prop_str(ap, "aub1").unwrap_or_default();

        // Skip internal marker abilities & recipe preview buttons.
        if raw_name.starts_with('#')
            || raw_name.starts_with("!!")
            || raw_name.contains("공용")
            || raw_name.starts_with('[')
            || raw_tip.trim().is_empty()
        {
            continue;
        }

        let tip_lower = raw_tip.to_ascii_lowercase();
        let clean_tip = strip_wc3_colors(&raw_tip).replace("\r\n", "\n").replace('\r', "\n");

        // Color-coded damage types in ORDR tooltips:
        // Blue (#4374D9 / #4374d9) = magic damage; Red (#FF0000 / #ff0000 / #cc3d3d) = physical.
        if tip_lower.contains("|cff4374d9")
            || clean_tip.contains("마법 데미지")
            || clean_tip.contains("마법 피해")
        {
            has_magic = true;
        }
        if tip_lower.contains("|cffff0000")
            || tip_lower.contains("|cffcc3d3d")
            || tip_lower.contains("|cfff15f5f")
            || clean_tip.contains("물리 데미지")
            || clean_tip.contains("물리 피해")
        {
            has_phys = true;
        }

        for line in clean_tip.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            // Movement speed slow %: require slow keyword + '%' on same line.
            if (l.contains("이동속도") || l.contains("이동 속도") || l.contains("이감"))
                && (l.contains("감소") || l.contains("저하") || l.contains("느려") || l.contains("이감"))
            {
                if let Some(pct) = extract_percent_after_keyword(l, &["이동속도", "이동 속도", "이감"]) {
                    if (1..=95).contains(&pct) {
                        attrs.slow_pct = attrs.slow_pct.max(pct);
                    }
                }
            }
            // Armor reduction (physical armor shred, excluding magic armor).
            if l.contains("방어력")
                && !l.contains("마법 방어력")
                && !l.contains("마법방어력")
                && (l.contains("감소") || l.contains("깍") || l.contains("깎"))
            {
                if let Some(val) = extract_int_after_keyword(l, "방어력") {
                    if (1..=200).contains(&val) {
                        attrs.armor_shred = attrs.armor_shred.max(val);
                    }
                }
            }
            // Magic amp / magic armor shred.
            if (l.contains("마법 피해") && l.contains("증가"))
                || (l.contains("마법 데미지") && l.contains("증가"))
                || (l.contains("받는 마법") && l.contains("증가"))
                || ((l.contains("마법 방어력") || l.contains("마법방어력") || l.contains("마방"))
                    && l.contains("감소"))
            {
                attrs.magic_amp = true;
            }
            // Stun / hard CC.
            if l.contains("기절")
                || l.contains("스턴")
                || l.contains("빙결")
                || l.contains("속박")
                || l.contains("정지")
                || l.contains("행동 불가")
            {
                attrs.stun = true;
            }
            // Splash / AoE.
            if l.contains("스플래시") || l.contains("광역") || l.contains("◎범위") {
                attrs.splash = true;
            }
            // Economy / Exploration / Team Utility.
            if l.contains("탐색")
                || l.contains("보물")
                || l.contains("골드 획득")
                || l.contains("목재")
                || (l.contains("아군") && (l.contains("공격속도") || l.contains("공격력")))
            {
                attrs.utility = true;
            }
        }

        let sk_name = clean_skill_name(&raw_name);
        if !sk_name.is_empty() && attrs.skills.len() < 8 {
            // Compact blank lines for readable tooltips.
            let compact = clean_tip
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            attrs.skills.push(ExtractedSkill {
                name: sk_name,
                desc: compact,
            });
        }
    }

    attrs.dmg_type = match (has_magic, has_phys) {
        (true, true) => "both",
        (true, false) => "magic",
        (false, true) => "phys",
        (false, false) => "none",
    };
    attrs
}

fn extract_percent_after_keyword(line: &str, keywords: &[&str]) -> Option<u32> {
    let start = keywords
        .iter()
        .filter_map(|kw| line.find(kw).map(|i| i + kw.len()))
        .min()?;
    let slice = &line[start..];
    let bytes = slice.as_bytes();
    let mut i = 0;
    let mut best: Option<u32> = None;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                j += 1;
            }
            let mut k = j;
            while k < bytes.len() && bytes[k] == b' ' {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'%' {
                if let Ok(f) = slice[i..j].parse::<f32>() {
                    let v = f.round() as u32;
                    best = Some(best.map_or(v, |b| b.max(v)));
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    best
}

fn extract_int_after_keyword(line: &str, keyword: &str) -> Option<u32> {
    let start = line.find(keyword)? + keyword.len();
    let slice = &line[start..];
    let bytes = slice.as_bytes();
    let mut i = 0;
    // Limit search window so we don't accidentally grab a range number far later on the line.
    let limit = bytes.len().min(32);
    while i < limit {
        if bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            // Ignore percentages like "방어력 10% 감소" if we only want flat armor? Actually flat
            // armor shred in ORDR is always an integer without '%'.
            if bytes.get(j) == Some(&b'%') {
                i = j + 1;
                continue;
            }
            return slice[i..j].parse::<u32>().ok();
        }
        i += 1;
    }
    None
}

pub fn strip_wc3_colors(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'|' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if (next == b'c' || next == b'C') && i + 10 <= bytes.len() {
                if bytes[i + 2..i + 10].iter().all(|b| b.is_ascii_hexdigit()) {
                    i += 10;
                    continue;
                }
            } else if next == b'r' || next == b'R' {
                i += 2;
                continue;
            } else if next == b'n' || next == b'N' {
                out.push(b'\n');
                i += 2;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

// ---------------------------------------------------------------------------
// Structural war3map.j Parser (Zero Hardcoded Variable Names!)
// ---------------------------------------------------------------------------

struct ParsedJass {
    recipes: Vec<ExtractedRecipe>,
    chat_cmds: HashMap<String, Vec<String>>,
    tier_table: HashMap<String, u32>,
    icon_paths: HashMap<String, String>,
}

fn parse_jass_data(jass: &str) -> ParsedJass {
    let lines: Vec<&str> = jass.lines().map(str::trim).collect();
    let mut recipes = Vec::new();
    let mut chat_cmds: HashMap<String, Vec<String>> = HashMap::new();
    let mut icon_paths: HashMap<String, String> = HashMap::new();
    let mut tier_candidates: HashMap<&str, Vec<(u32, String)>> = HashMap::new();

    // Pass 1: Extract structural recipe blocks, chat commands, icon table, and tier table candidates.
    let mut i = 0usize;
    let n = lines.len();
    while i < n {
        let line = lines[i];

        // Recipe block header: `call SaveBoolean(<H>, $<REC_ID>, 1, true)`
        if let Some(rec_id) = parse_recipe_block_start(line) {
            let mut k = i + 1;
            let mut si_buf: Vec<(&str, &str, &str)> = Vec::new();
            while k < n {
                let s = lines[k];
                if s == "endfunction" || parse_recipe_block_start(s).is_some() {
                    break;
                }
                if let Some(args) = parse_save_integer_args(s) {
                    si_buf.push((args.1, args.2, args.3));
                } else if let Some((a1, a2, str_val)) = parse_save_str_args(s) {
                    record_jass_save_str(a1, a2, str_val, &mut icon_paths, &mut chat_cmds);
                }
                k += 1;
            }

            let mut target_id: Option<String> = None;
            let mut target_qty: i32 = 1;
            let mut unit_ingredients: Vec<(String, i32)> = Vec::new();
            let mut wood = 0i32;
            let mut gold = 0i32;
            let mut items: Vec<(String, i32)> = Vec::new();
            let mut upgrades_to: Vec<String> = Vec::new();
            let mut conditions: Vec<(String, i32)> = Vec::new();

            let mut idx = 0usize;
            while idx < si_buf.len() {
                let (a1, a2, a3) = si_buf[idx];
                // Output unit triple:
                //   SaveInteger(h, $REC_ID, 0, $554e4954)
                //   SaveInteger(h, vrec, vout, $TARGET)
                //   SaveInteger(h, vrec, vout, qty)
                if a2 == "0" && a3.eq_ignore_ascii_case("$554e4954") && idx + 2 < si_buf.len() {
                    let (_, o2, oval) = si_buf[idx + 1];
                    let (_, q2, qval) = si_buf[idx + 2];
                    if o2 == q2 {
                        if let (Some(u4), Some(qty)) = (parse_jass_4cc(oval), parse_jass_int(qval)) {
                            if target_id.is_none() {
                                target_id = Some(u4);
                                target_qty = qty;
                            }
                            idx += 3;
                            continue;
                        }
                    }
                }

                // Ingredient / condition triple sharing (arg1, arg2) where arg3 is a 4CC tag.
                if idx + 2 < si_buf.len() && a2 != "0" && a2 != "2" && a2 != "3" {
                    if let Some(tag) = parse_jass_4cc(a3) {
                        let (v1, v2, val) = si_buf[idx + 1];
                        let (q1, q2, qty_s) = si_buf[idx + 2];
                        if a1 == v1 && a1 == q1 && a2 == v2 && a2 == q2 {
                            let qty = parse_jass_int(qty_s).unwrap_or(1);
                            match tag.as_str() {
                                "UNIT" => {
                                    if let Some(u4) = parse_jass_4cc(val) {
                                        if let Some(existing) =
                                            unit_ingredients.iter_mut().find(|(id, _)| id == &u4)
                                        {
                                            existing.1 += qty;
                                        } else {
                                            unit_ingredients.push((u4, qty));
                                        }
                                    }
                                }
                                "WOOD" => wood += qty,
                                "GOLD" => gold += qty,
                                "ITEM" => {
                                    if let Some(it4) = parse_jass_4cc(val) {
                                        items.push((it4, qty));
                                    }
                                }
                                "UPUN" => {
                                    if let Some(u4) = parse_jass_4cc(val) {
                                        if !upgrades_to.contains(&u4) {
                                            upgrades_to.push(u4);
                                        }
                                    }
                                }
                                other => {
                                    if other.bytes().all(|b| b.is_ascii_uppercase()) {
                                        if !conditions.iter().any(|(t, _)| t == other) {
                                            conditions.push((other.to_string(), qty));
                                        }
                                    }
                                }
                            }
                            idx += 3;
                            continue;
                        }
                    }
                }
                idx += 1;
            }

            if let Some(tid) = target_id {
                recipes.push(ExtractedRecipe {
                    id: rec_id,
                    target_id: tid,
                    target_qty,
                    unit_ingredients,
                    wood,
                    gold,
                    items,
                    upgrades_to,
                    conditions,
                });
            }
            i = k;
            continue;
        }

        // Chat command or icon registration via SaveStr
        if let Some((a1, a2, str_val)) = parse_save_str_args(line) {
            record_jass_save_str(a1, a2, str_val, &mut icon_paths, &mut chat_cmds);
        } else if let Some((tbl, a1, a2, a3)) = parse_save_integer_args(line) {
            // Tier index table candidate: `call SaveInteger(<tbl>, 1..=9, <num>, $<UID>)`
            if let (Ok(tnum), Ok(_idx), Some(uid)) =
                (a1.parse::<u32>(), a2.parse::<u32>(), parse_jass_4cc(a3))
            {
                if (1..=9).contains(&tnum) {
                    tier_candidates.entry(tbl).or_default().push((tnum, uid));
                }
            }
        }

        i += 1;
    }

    // Pick the single hashtable that contains the recipe units indexed by tier 1..=9.
    let recipe_target_set: HashSet<&str> = recipes.iter().map(|r| r.target_id.as_str()).collect();
    let mut tier_table = HashMap::new();
    let mut best_score = 30usize;
    for (_, entries) in tier_candidates {
        let hits = entries
            .iter()
            .filter(|(_, u)| recipe_target_set.contains(u.as_str()))
            .count();
        if hits > best_score {
            best_score = hits;
            tier_table.clear();
            for (tnum, uid) in entries {
                tier_table.insert(uid, tnum);
            }
        }
    }

    ParsedJass {
        recipes,
        chat_cmds,
        tier_table,
        icon_paths,
    }
}

fn record_jass_save_str(
    a1: &str,
    a2: &str,
    str_val: &str,
    icon_paths: &mut HashMap<String, String>,
    chat_cmds: &mut HashMap<String, Vec<String>>,
) {
    if a1 == "0" {
        if let Some(uid) = parse_jass_4cc(a2) {
            if str_val.contains('\\') || str_val.starts_with("BTN") {
                icon_paths.entry(uid).or_insert_with(|| str_val.to_string());
            }
        }
    } else if let Some(uid) = parse_jass_4cc(a1) {
        if !str_val.is_empty()
            && !str_val.contains('\\')
            && !str_val.contains('/')
            && !str_val.starts_with("BTN")
            && !str_val.starts_with("Replaceable")
            && str_val.len() <= 48
            && a2.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            let list = chat_cmds.entry(uid).or_default();
            let cmd = str_val.to_string();
            if !list.contains(&cmd) {
                list.push(cmd);
            }
        }
    }
}

fn parse_recipe_block_start(line: &str) -> Option<String> {
    let rest = line.strip_prefix("call SaveBoolean(")?.strip_suffix(')')?;
    let mut parts = rest.split(',');
    let _tbl = parts.next()?;
    let rec_hex = parts.next()?;
    let key = parts.next()?;
    let val = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if key == "1" && val == "true" {
        parse_jass_4cc(rec_hex)
    } else {
        None
    }
}

fn parse_save_integer_args(line: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = line.strip_prefix("call SaveInteger(")?.strip_suffix(')')?;
    let mut parts = rest.split(',');
    let h = parts.next()?;
    let a1 = parts.next()?;
    let a2 = parts.next()?;
    let a3 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((h, a1, a2, a3))
}

fn parse_save_str_args(line: &str) -> Option<(&str, &str, &str)> {
    let rest = line.strip_prefix("call SaveStr(")?.strip_suffix(')')?;
    let c1 = rest.find(',')?;
    let r1 = &rest[c1 + 1..];
    let c2 = r1.find(',')?;
    let a1 = &r1[..c2];
    let r2 = &r1[c2 + 1..];
    let c3 = r2.find(',')?;
    let a2 = &r2[..c3];
    let raw_str = &r2[c3 + 1..];
    let inner = raw_str.strip_prefix('"')?.strip_suffix('"')?;
    Some((a1, a2, inner))
}

fn parse_jass_int(tok: &str) -> Option<i32> {
    if let Some(hex) = tok.strip_prefix('$') {
        u32::from_str_radix(hex, 16).ok().map(|v| v as i32)
    } else {
        tok.parse::<i32>().ok()
    }
}

fn parse_jass_4cc(tok: &str) -> Option<String> {
    let hex = tok.strip_prefix('$')?;
    if hex.len() != 8 {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    let b = val.to_be_bytes();
    if b.iter().all(|&c| (0x20..=0x7e).contains(&c)) {
        String::from_utf8(b.to_vec()).ok()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// war3map.wts / war3map.w3u / war3map.w3a Parsers
// ---------------------------------------------------------------------------

fn parse_wts(text: &str) -> HashMap<u32, String> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut map = HashMap::new();
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let Some(rel) = body[pos..].find("STRING ") else {
            break;
        };
        let hdr_start = pos + rel + 7;
        let Some(nl) = body[hdr_start..].find('\n') else {
            break;
        };
        let num_str = body[hdr_start..hdr_start + nl].trim();
        let Ok(id) = num_str.parse::<u32>() else {
            pos = hdr_start + nl + 1;
            continue;
        };
        let after_hdr = hdr_start + nl + 1;
        let Some(open_rel) = body[after_hdr..].find('{') else {
            break;
        };
        let content_start = after_hdr + open_rel + 1;
        let Some(close_rel) = body[content_start..].find('}') else {
            break;
        };
        let raw_val = &body[content_start..content_start + close_rel];
        let cleaned = raw_val
            .trim_start_matches(['\r', '\n'])
            .trim_end_matches(['\r', '\n'])
            .to_string();
        map.insert(id, cleaned);
        pos = content_start + close_rel + 1;
    }
    map
}

#[derive(Debug, Clone)]
enum PropVal {
    Int(i32),
    Float(f32),
    Str(String),
}

fn prop_str(props: &HashMap<String, PropVal>, key: &str) -> Option<String> {
    match props.get(key) {
        Some(PropVal::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn prop_int(props: &HashMap<String, PropVal>, key: &str) -> Option<i32> {
    match props.get(key) {
        Some(PropVal::Int(v)) => Some(*v),
        _ => None,
    }
}

fn prop_float(props: &HashMap<String, PropVal>, key: &str) -> Option<f32> {
    match props.get(key) {
        Some(PropVal::Float(v)) => Some(*v),
        _ => None,
    }
}

fn resolve_trigstr(s: &str, wts: &HashMap<u32, String>) -> String {
    if let Some(rest) = s.strip_prefix("TRIGSTR_") {
        if let Ok(id) = rest.parse::<u32>() {
            if let Some(v) = wts.get(&id) {
                return v.clone();
            }
        }
    }
    s.to_string()
}

fn parse_w3_obj(
    raw: &[u8],
    has_level: bool,
    wts: &HashMap<u32, String>,
) -> Result<HashMap<String, HashMap<String, PropVal>>, String> {
    if raw.len() < 12 {
        return Err("오브젝트 파일이 너무 짧습니다".into());
    }
    let mut pos = 4usize; // skip version u32
    let mut objs = HashMap::new();

    for _table in 0..2 {
        if pos + 4 > raw.len() {
            break;
        }
        let obj_cnt = le_u32(raw, pos) as usize;
        pos += 4;
        for _ in 0..obj_cnt {
            if pos + 12 > raw.len() {
                return Err("오브젝트 헤더 파싱 범위 초과".into());
            }
            let orig = &raw[pos..pos + 4];
            let new_id = &raw[pos + 4..pos + 8];
            let uid_bytes = if new_id == [0, 0, 0, 0] { orig } else { new_id };
            let uid = String::from_utf8_lossy(uid_bytes).into_owned();
            let mod_cnt = le_u32(raw, pos + 8) as usize;
            pos += 12;

            let mut props = HashMap::new();
            for _ in 0..mod_cnt {
                if pos + 8 > raw.len() {
                    return Err("오브젝트 수정자 범위 초과".into());
                }
                let fid = String::from_utf8_lossy(&raw[pos..pos + 4]).into_owned();
                let vtype = le_u32(raw, pos + 4);
                pos += 8;

                let mut lvl = 0u32;
                if has_level {
                    if pos + 8 > raw.len() {
                        return Err("어빌리티 레벨 필드 범위 초과".into());
                    }
                    lvl = le_u32(raw, pos);
                    pos += 8;
                }

                let val = match vtype {
                    0 => {
                        if pos + 4 > raw.len() {
                            return Err("int 필드 범위 초과".into());
                        }
                        let v = le_i32(raw, pos);
                        pos += 4;
                        PropVal::Int(v)
                    }
                    1 | 2 => {
                        if pos + 4 > raw.len() {
                            return Err("float 필드 범위 초과".into());
                        }
                        let v = f32::from_le_bytes([
                            raw[pos],
                            raw[pos + 1],
                            raw[pos + 2],
                            raw[pos + 3],
                        ]);
                        pos += 4;
                        PropVal::Float(v)
                    }
                    3 => {
                        let rel = raw[pos..]
                            .iter()
                            .position(|&b| b == 0)
                            .ok_or_else(|| "문자열 NUL 종결자 없음".to_string())?;
                        let s = String::from_utf8_lossy(&raw[pos..pos + rel]);
                        let resolved = resolve_trigstr(&s, wts);
                        pos += rel + 1;
                        PropVal::Str(resolved)
                    }
                    other => return Err(format!("알 수 없는 오브젝트 값 타입 {}", other)),
                };

                if pos + 4 > raw.len() {
                    return Err("오브젝트 종료 마커 범위 초과".into());
                }
                pos += 4; // end marker

                if !props.contains_key(&fid) || lvl <= 1 {
                    props.insert(fid, val);
                }
            }
            objs.insert(uid, props);
        }
    }
    Ok(objs)
}

// ---------------------------------------------------------------------------
// Zero-Crate Streaming MPQ v1/v2 Reader (-lz, -lbz2)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct HashEntry {
    hash_a: u32,
    hash_b: u32,
    block_idx: u32,
}

#[derive(Clone, Copy)]
struct BlockEntry {
    file_offset: u64,
    comp_size: u32,
    file_size: u32,
    flags: u32,
}

const MAX_MPQ_ENTRY_BYTES: u32 = 64 * 1024 * 1024;

struct MpqArchive {
    file: File,
    file_len: u64,
    mpq_offset: u64,
    ht_cnt: usize,
    hash_table: Vec<HashEntry>,
    block_table: Vec<BlockEntry>,
    crypt_table: [u32; 0x500],
}

impl MpqArchive {
    fn open(path: &Path) -> Result<Self, String> {
        let mut file =
            File::open(path).map_err(|e| format!("MPQ 파일 열기 실패 ({}): {}", path.display(), e))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("파일 메타데이터 실패: {}", e))?
            .len();

        let probe_len = file_len.min(64 * 1024) as usize;
        let mut probe = vec![0u8; probe_len];
        file.read_exact(&mut probe)
            .map_err(|e| format!("MPQ 헤더 스캔 실패: {}", e))?;

        let mut mpq_offset: Option<u64> = None;
        let mut off = 0usize;
        while off + 32 <= probe.len() {
            if &probe[off..off + 4] == b"MPQ\x1a" {
                mpq_offset = Some(off as u64);
                break;
            }
            off += 512;
        }
        let mpq_offset = mpq_offset.ok_or_else(|| "유효한 MPQ\\x1a 헤더를 찾지 못했습니다".to_string())?;

        let mut hdr = [0u8; 44];
        file.seek(SeekFrom::Start(mpq_offset))
            .map_err(|e| format!("MPQ 헤더 seek 실패: {}", e))?;
        let read_hdr_len = hdr.len().min((file_len - mpq_offset) as usize);
        file.read_exact(&mut hdr[..read_hdr_len])
            .map_err(|e| format!("MPQ 헤더 읽기 실패: {}", e))?;

        let fmt_ver = u16::from_le_bytes([hdr[12], hdr[13]]);
        let ht_off_lo = le_u32(&hdr, 16) as u64;
        let bt_off_lo = le_u32(&hdr, 20) as u64;
        let ht_cnt = le_u32(&hdr, 24) as usize;
        let bt_cnt = le_u32(&hdr, 28) as usize;

        if ht_cnt == 0 || !ht_cnt.is_power_of_two() || ht_cnt > 1_048_576 || bt_cnt > 1_048_576 {
            return Err(format!("비정상 MPQ 테이블 크기 (ht={}, bt={})", ht_cnt, bt_cnt));
        }

        let (ht_hi, bt_hi) = if fmt_ver >= 1 && read_hdr_len >= 44 {
            (
                u16::from_le_bytes([hdr[40], hdr[41]]) as u64,
                u16::from_le_bytes([hdr[42], hdr[43]]) as u64,
            )
        } else {
            (0, 0)
        };
        let ht_off = ht_off_lo | (ht_hi << 32);
        let bt_off = bt_off_lo | (bt_hi << 32);

        let ht_bytes = (ht_cnt as u64).saturating_mul(16);
        let ht_abs = mpq_offset
            .checked_add(ht_off)
            .ok_or_else(|| "MPQ 해시테이블 오프셋 오버플로우".to_string())?;
        if ht_abs.checked_add(ht_bytes).map_or(true, |end| end > file_len) {
            return Err("MPQ 해시테이블이 파일 범위를 벗어났습니다".to_string());
        }

        let bt_bytes = (bt_cnt as u64).saturating_mul(16);
        let bt_abs = mpq_offset
            .checked_add(bt_off)
            .ok_or_else(|| "MPQ 블록테이블 오프셋 오버플로우".to_string())?;
        if bt_abs.checked_add(bt_bytes).map_or(true, |end| end > file_len) {
            return Err("MPQ 블록테이블이 파일 범위를 벗어났습니다".to_string());
        }

        let crypt_table = build_crypt_table();

        let mut ht_raw = vec![0u8; ht_cnt * 16];
        file.seek(SeekFrom::Start(ht_abs))
            .map_err(|e| format!("MPQ 해시테이블 seek 실패: {}", e))?;
        file.read_exact(&mut ht_raw)
            .map_err(|e| format!("MPQ 해시테이블 읽기 실패: {}", e))?;
        mpq_decrypt(&mut ht_raw, mpq_hash(&crypt_table, "(hash table)", 3), &crypt_table);

        let mut hash_table = Vec::with_capacity(ht_cnt);
        for i in 0..ht_cnt {
            let b = i * 16;
            hash_table.push(HashEntry {
                hash_a: le_u32(&ht_raw, b),
                hash_b: le_u32(&ht_raw, b + 4),
                block_idx: le_u32(&ht_raw, b + 12),
            });
        }

        let mut bt_raw = vec![0u8; bt_cnt * 16];
        file.seek(SeekFrom::Start(bt_abs))
            .map_err(|e| format!("MPQ 블록테이블 seek 실패: {}", e))?;
        file.read_exact(&mut bt_raw)
            .map_err(|e| format!("MPQ 블록테이블 읽기 실패: {}", e))?;
        mpq_decrypt(&mut bt_raw, mpq_hash(&crypt_table, "(block table)", 3), &crypt_table);

        let mut block_table = Vec::with_capacity(bt_cnt);
        for i in 0..bt_cnt {
            let b = i * 16;
            block_table.push(BlockEntry {
                file_offset: le_u32(&bt_raw, b) as u64,
                comp_size: le_u32(&bt_raw, b + 4),
                file_size: le_u32(&bt_raw, b + 8),
                flags: le_u32(&bt_raw, b + 12),
            });
        }

        Ok(Self {
            file,
            file_len,
            mpq_offset,
            ht_cnt,
            hash_table,
            block_table,
            crypt_table,
        })
    }

    fn extract(&mut self, name: &str) -> Option<Vec<u8>> {
        let mask = self.ht_cnt - 1;
        let start = (mpq_hash(&self.crypt_table, name, 0) as usize) & mask;
        let ha = mpq_hash(&self.crypt_table, name, 1);
        let hb = mpq_hash(&self.crypt_table, name, 2);

        let mut candidates = Vec::new();
        for step in 0..self.ht_cnt {
            let entry = self.hash_table[(start + step) & mask];
            if entry.block_idx == 0xFFFF_FFFF {
                break;
            }
            if entry.hash_a == ha && entry.hash_b == hb && (entry.block_idx as usize) < self.block_table.len() {
                candidates.push(self.block_table[entry.block_idx as usize]);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        // Prefer largest valid block (skips 88-byte locale-0 decoy war3map.j in protected ORDR maps).
        candidates.sort_by(|a, b| b.file_size.cmp(&a.file_size));

        let base_name = name
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(name);

        for blk in candidates {
            if blk.file_size == 0
                || blk.comp_size == 0
                || blk.file_size > MAX_MPQ_ENTRY_BYTES
                || blk.comp_size > MAX_MPQ_ENTRY_BYTES
            {
                continue;
            }
            let Some(abs_start) = self.mpq_offset.checked_add(blk.file_offset) else {
                continue;
            };
            if abs_start
                .checked_add(blk.comp_size as u64)
                .map_or(true, |end| end > self.file_len)
            {
                continue;
            }
            if let Some(out) = self.extract_block(base_name, blk) {
                return Some(out);
            }
        }
        None
    }

    fn extract_block(&mut self, base_name: &str, blk: BlockEntry) -> Option<Vec<u8>> {
        if blk.file_size == 0
            || blk.comp_size == 0
            || blk.file_size > MAX_MPQ_ENTRY_BYTES
            || blk.comp_size > MAX_MPQ_ENTRY_BYTES
        {
            return None;
        }
        let abs_start = self.mpq_offset.checked_add(blk.file_offset)?;
        if abs_start
            .checked_add(blk.comp_size as u64)
            .map_or(true, |end| end > self.file_len)
        {
            return None;
        }
        let fsz = blk.file_size as usize;
        let csz = blk.comp_size as usize;
        let mut raw = vec![0u8; csz];
        self.file.seek(SeekFrom::Start(abs_start)).ok()?;
        self.file.read_exact(&mut raw).ok()?;

        let is_enc = (blk.flags & 0x0001_0000) != 0;
        let is_fix = (blk.flags & 0x0002_0000) != 0;
        let is_cmp = (blk.flags & 0x0000_0200) != 0;

        let mut key = mpq_hash(&self.crypt_table, base_name, 3);
        if is_fix {
            key = key.wrapping_add(blk.file_offset as u32) ^ blk.file_size;
        }

        if !is_cmp {
            if is_enc {
                mpq_decrypt(&mut raw, key, &self.crypt_table);
            }
            return if raw.len() >= fsz {
                raw.truncate(fsz);
                Some(raw)
            } else {
                None
            };
        }

        // Probe sector offset table FIRST (even if SINGLE_UNIT 0x01000000 is set by protector).
        if csz >= 8 {
            let mut first4 = [raw[0], raw[1], raw[2], raw[3]];
            if is_enc {
                mpq_decrypt(&mut first4, key.wrapping_sub(1), &self.crypt_table);
            }
            let o0 = u32::from_le_bytes(first4) as usize;
            if o0 >= 8 && o0 <= csz && o0 % 4 == 0 && o0 <= 1024 * 1024 {
                let n_sec = (o0 / 4) - 1;
                let mut tbl = raw[..o0].to_vec();
                if is_enc {
                    mpq_decrypt(&mut tbl, key.wrapping_sub(1), &self.crypt_table);
                }
                let mut offs = Vec::with_capacity(n_sec + 1);
                for i in 0..=n_sec {
                    offs.push(le_u32(&tbl, i * 4) as usize);
                }
                let valid_table = offs[0] == o0
                    && offs[n_sec] == csz
                    && offs.windows(2).all(|w| w[0] <= w[1]);
                if valid_table {
                    let mut out = Vec::with_capacity(fsz);
                    let mut ok = true;
                    for i in 0..n_sec {
                        let mut sraw = raw[offs[i]..offs[i + 1]].to_vec();
                        if is_enc {
                            mpq_decrypt(&mut sraw, key.wrapping_add(i as u32), &self.crypt_table);
                        }
                        let rem = fsz.saturating_sub(out.len());
                        if rem == 0 {
                            ok = false;
                            break;
                        }
                        if i == n_sec - 1 && sraw.len() == rem {
                            out.extend_from_slice(&sraw);
                            continue;
                        }
                        match decompress_mpq_sector(&sraw, rem) {
                            Some(dec) => out.extend_from_slice(&dec),
                            None => {
                                // Uncompressed full sector fallback
                                if sraw.len() <= rem {
                                    out.extend_from_slice(&sraw);
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                    }
                    if ok && out.len() == fsz {
                        return Some(out);
                    }
                }
            }
        }

        // Single-unit fallback.
        if is_enc {
            mpq_decrypt(&mut raw, key, &self.crypt_table);
        }
        if raw.len() == fsz {
            return Some(raw);
        }
        let dec = decompress_mpq_sector(&raw, fsz)?;
        if dec.len() == fsz {
            Some(dec)
        } else {
            None
        }
    }
}

fn build_crypt_table() -> [u32; 0x500] {
    let mut table = [0u32; 0x500];
    let mut seed: u32 = 0x0010_0001;
    for i in 0..0x100 {
        let mut idx = i;
        for _ in 0..5 {
            seed = (seed.wrapping_mul(125).wrapping_add(3)) % 0x002A_AAAB;
            let t1 = (seed & 0xFFFF) << 16;
            seed = (seed.wrapping_mul(125).wrapping_add(3)) % 0x002A_AAAB;
            let t2 = seed & 0xFFFF;
            table[idx] = t1 | t2;
            idx += 0x100;
        }
    }
    table
}

fn mpq_hash(ct: &[u32; 0x500], s: &str, htype: usize) -> u32 {
    let mut s1: u32 = 0x7FED_7FED;
    let mut s2: u32 = 0xEEEE_EEEE;
    for mut b in s.bytes() {
        if b == b'/' {
            b = b'\\';
        } else {
            b = b.to_ascii_uppercase();
        }
        s1 = ct[(htype << 8) + (b as usize)] ^ s1.wrapping_add(s2);
        s2 = (b as u32)
            .wrapping_add(s1)
            .wrapping_add(s2)
            .wrapping_add(s2 << 5)
            .wrapping_add(3);
    }
    s1
}

fn mpq_decrypt(buf: &mut [u8], mut key: u32, ct: &[u32; 0x500]) {
    let mut s2: u32 = 0xEEEE_EEEE;
    let end = buf.len() & !3;
    let mut i = 0;
    while i < end {
        s2 = s2.wrapping_add(ct[0x400 + ((key & 0xFF) as usize)]);
        let mut v = u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        v ^= key.wrapping_add(s2);
        key = ((!key).wrapping_shl(0x15).wrapping_add(0x1111_1111)) | (key >> 0x0B);
        s2 = v
            .wrapping_add(s2)
            .wrapping_add(s2 << 5)
            .wrapping_add(3);
        let out = v.to_le_bytes();
        buf[i..i + 4].copy_from_slice(&out);
        i += 4;
    }
}

fn decompress_mpq_sector(raw: &[u8], max_out: usize) -> Option<Vec<u8>> {
    if raw.is_empty() {
        return None;
    }
    let ctype = raw[0];
    let payload = &raw[1..];
    match ctype {
        0x02 => zlib_decompress(payload, max_out),
        0x10 => bz2_decompress(payload, max_out),
        0x12 => {
            let mid = bz2_decompress(payload, max_out)?;
            zlib_decompress(&mid, max_out)
        }
        _ => None,
    }
}

pub(crate) fn zlib_decompress(src: &[u8], hint_max: usize) -> Option<Vec<u8>> {
    let cap_limit = hint_max.clamp(4096, 8 * 1024 * 1024);
    let mut cap = hint_max.clamp(4096, 262_144);
    loop {
        let mut out = vec![0u8; cap];
        let mut out_len = cap;
        let rc = unsafe { uncompress(out.as_mut_ptr(), &mut out_len, src.as_ptr(), src.len()) };
        if rc == 0 {
            out.truncate(out_len);
            return Some(out);
        }
        // Z_BUF_ERROR == -5
        if rc == -5 && cap < cap_limit {
            cap = (cap * 2).min(cap_limit);
            continue;
        }
        return None;
    }
}

fn bz2_decompress(src: &[u8], hint_max: usize) -> Option<Vec<u8>> {
    let cap_limit = hint_max.clamp(4096, 8 * 1024 * 1024);
    let mut cap = hint_max.clamp(4096, 262_144);
    loop {
        let mut out = vec![0u8; cap];
        let mut out_len = cap as u32;
        let rc = unsafe {
            BZ2_bzBuffToBuffDecompress(
                out.as_mut_ptr(),
                &mut out_len,
                src.as_ptr(),
                src.len() as u32,
                0,
                0,
            )
        };
        if rc == 0 {
            out.truncate(out_len as usize);
            return Some(out);
        }
        // BZ_OUTBUFF_FULL == -8
        if rc == -8 && cap < cap_limit {
            cap = (cap * 2).min(cap_limit);
            continue;
        }
        return None;
    }
}

fn zlib_compress(src: &[u8], level: i32) -> Option<Vec<u8>> {
    let mut cap = src.len() + (src.len() / 100) + 64;
    let mut out = vec![0u8; cap];
    let rc = unsafe { compress2(out.as_mut_ptr(), &mut cap, src.as_ptr(), src.len(), level) };
    if rc == 0 {
        out.truncate(cap);
        Some(out)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust DDS (DXT1 / DXT3 / DXT5 / RGBA) -> PNG Encoder
// ---------------------------------------------------------------------------

fn decode_dds(blob: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if blob.len() < 128 || &blob[0..4] != b"DDS " {
        return None;
    }
    let height = le_u32(blob, 12);
    let width = le_u32(blob, 16);
    if width == 0 || height == 0 || width > 512 || height > 512 {
        return None;
    }
    let pf_flags = le_u32(blob, 80);
    let data = &blob[128..];
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];

    if (pf_flags & 0x4) != 0 {
        let fourcc = &blob[84..88];
        let bw = (width as usize).div_ceil(4);
        let bh = (height as usize).div_ceil(4);
        match fourcc {
            b"DXT1" => {
                if data.len() < bw * bh * 8 {
                    return None;
                }
                for by in 0..bh {
                    for bx in 0..bw {
                        let off = (by * bw + bx) * 8;
                        decode_dxt1_block(&data[off..off + 8], &mut rgba, width as usize, height as usize, bx * 4, by * 4, true);
                    }
                }
            }
            b"DXT3" => {
                if data.len() < bw * bh * 16 {
                    return None;
                }
                for by in 0..bh {
                    for bx in 0..bw {
                        let off = (by * bw + bx) * 16;
                        decode_dxt1_block(&data[off + 8..off + 16], &mut rgba, width as usize, height as usize, bx * 4, by * 4, false);
                        for py in 0..4 {
                            let row_bits = u16::from_le_bytes([data[off + py * 2], data[off + py * 2 + 1]]);
                            for px in 0..4 {
                                let x = bx * 4 + px;
                                let y = by * 4 + py;
                                if x < width as usize && y < height as usize {
                                    let a4 = ((row_bits >> (px * 4)) & 0xF) as u8;
                                    rgba[(y * width as usize + x) * 4 + 3] = (a4 << 4) | a4;
                                }
                            }
                        }
                    }
                }
            }
            b"DXT5" => {
                if data.len() < bw * bh * 16 {
                    return None;
                }
                for by in 0..bh {
                    for bx in 0..bw {
                        let off = (by * bw + bx) * 16;
                        decode_dxt1_block(&data[off + 8..off + 16], &mut rgba, width as usize, height as usize, bx * 4, by * 4, false);
                        decode_dxt5_alpha(&data[off..off + 8], &mut rgba, width as usize, height as usize, bx * 4, by * 4);
                    }
                }
            }
            _ => return None,
        }
        Some((width, height, rgba))
    } else if (pf_flags & 0x40) != 0 {
        let bpp = le_u32(blob, 88);
        if bpp != 32 || data.len() < rgba.len() {
            return None;
        }
        let r_mask = le_u32(blob, 92);
        let is_bgra = r_mask == 0x00FF_0000;
        for i in (0..rgba.len()).step_by(4) {
            if is_bgra {
                rgba[i] = data[i + 2];
                rgba[i + 1] = data[i + 1];
                rgba[i + 2] = data[i];
                rgba[i + 3] = data[i + 3];
            } else {
                rgba[i..i + 4].copy_from_slice(&data[i..i + 4]);
            }
        }
        Some((width, height, rgba))
    } else {
        None
    }
}

#[inline]
fn rgb565_to_rgba(c: u16) -> [u8; 4] {
    let r = (((c >> 11) & 0x1F) * 255 / 31) as u8;
    let g = (((c >> 5) & 0x3F) * 255 / 63) as u8;
    let b = ((c & 0x1F) * 255 / 31) as u8;
    [r, g, b, 255]
}

fn decode_dxt1_block(
    blk: &[u8],
    out: &mut [u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    allow_transparent: bool,
) {
    let c0 = u16::from_le_bytes([blk[0], blk[1]]);
    let c1 = u16::from_le_bytes([blk[2], blk[3]]);
    let bits = le_u32(blk, 4);

    let p0 = rgb565_to_rgba(c0);
    let p1 = rgb565_to_rgba(c1);
    let mut pal = [p0, p1, [0, 0, 0, 255], [0, 0, 0, 255]];

    if c0 > c1 || !allow_transparent {
        for ch in 0..3 {
            pal[2][ch] = ((2 * p0[ch] as u16 + p1[ch] as u16 + 1) / 3) as u8;
            pal[3][ch] = ((p0[ch] as u16 + 2 * p1[ch] as u16 + 1) / 3) as u8;
        }
    } else {
        for ch in 0..3 {
            pal[2][ch] = ((p0[ch] as u16 + p1[ch] as u16) / 2) as u8;
        }
        pal[3] = [0, 0, 0, 0];
    }

    for py in 0..4 {
        let y = y0 + py;
        if y >= h {
            continue;
        }
        for px in 0..4 {
            let x = x0 + px;
            if x >= w {
                continue;
            }
            let code = ((bits >> ((py * 4 + px) * 2)) & 0x3) as usize;
            let dst = (y * w + x) * 4;
            out[dst..dst + 4].copy_from_slice(&pal[code]);
        }
    }
}

fn decode_dxt5_alpha(blk: &[u8], out: &mut [u8], w: usize, h: usize, x0: usize, y0: usize) {
    let a0 = blk[0] as u16;
    let a1 = blk[1] as u16;
    let mut pal = [0u8; 8];
    pal[0] = a0 as u8;
    pal[1] = a1 as u8;
    if a0 > a1 {
        for k in 1..=6 {
            pal[k + 1] = (((7 - k as u16) * a0 + (k as u16) * a1 + 3) / 7) as u8;
        }
    } else {
        for k in 1..=4 {
            pal[k + 1] = (((5 - k as u16) * a0 + (k as u16) * a1 + 2) / 5) as u8;
        }
        pal[6] = 0;
        pal[7] = 255;
    }

    let mut bits: u64 = 0;
    for i in 0..6 {
        bits |= (blk[2 + i] as u64) << (i * 8);
    }

    for py in 0..4 {
        let y = y0 + py;
        if y >= h {
            continue;
        }
        for px in 0..4 {
            let x = x0 + px;
            if x >= w {
                continue;
            }
            let idx = ((bits >> ((py * 4 + px) * 3)) & 0x7) as usize;
            out[(y * w + x) * 4 + 3] = pal[idx];
        }
    }
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let row_bytes = (width as usize) * 4;
    if rgba.len() != row_bytes * (height as usize) {
        return None;
    }
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0); // filter type 0 (None)
        let s = y * row_bytes;
        raw.extend_from_slice(&rgba[s..s + row_bytes]);
    }
    let compressed = zlib_compress(&raw, 6)?;

    let mut png = Vec::with_capacity(compressed.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    push_png_chunk(&mut png, b"IHDR", &ihdr);
    push_png_chunk(&mut png, b"IDAT", &compressed);
    push_png_chunk(&mut png, b"IEND", &[]);
    Some(png)
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = crc32_ieee(tag, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(tag: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in tag.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[inline]
fn le_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline]
fn le_i32(buf: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_version_sorts_newer_ordr_maps_first() {
        let mut names = vec![
            "ORDR_S2_2.334[R].w3x",
            "ORDR_S2_2.335[R].w3x",
            "ORDR_S2_2.40[R].w3x",
            "ORDR_S2_2.1000[R].w3x",
            "ORDR_S3_1.001[R].w3x",
        ];
        names.sort_by(|a, b| parse_natural_version(b).cmp(&parse_natural_version(a)));
        assert_eq!(
            names,
            vec![
                "ORDR_S3_1.001[R].w3x",
                "ORDR_S2_2.1000[R].w3x",
                "ORDR_S2_2.335[R].w3x",
                "ORDR_S2_2.334[R].w3x",
                "ORDR_S2_2.40[R].w3x",
            ]
        );
    }

    #[test]
    fn wc3_color_stripping_handles_mixed_case() {
        assert_eq!(
            strip_wc3_colors("|CFFFFFA78보아 핸콕 - |CFFC15AF4영원|r"),
            "보아 핸콕 - 영원"
        );
        assert_eq!(
            strip_wc3_colors("|cffffd700나미 도둑고양이|r - |cffFF0000전설|r"),
            "나미 도둑고양이 - 전설"
        );
        assert_eq!(strip_tier_suffix("나미 도둑고양이 - 전설"), "나미 도둑고양이");
        assert_eq!(strip_tier_suffix("보아 핸콕 - 영원"), "보아 핸콕");
    }

    #[test]
    fn slow_and_armor_parsers_avoid_range_false_positives() {
        assert_eq!(
            extract_percent_after_keyword("범위 250 내 적 이동속도 35% 감소", &["이동속도"]),
            Some(35)
        );
        assert_eq!(
            extract_int_after_keyword("850범위 적 방어력 18 감소", "방어력"),
            Some(18)
        );
        assert_eq!(
            extract_percent_after_keyword("범위 250 내 적 이동속도 감소", &["이동속도"]),
            None
        );
    }

    #[test]
    fn structural_jass_parser_works_with_arbitrary_obfuscated_names() {
        let sample = r#"
call SaveBoolean(xx1,$54523031,1,true)
set vv=$54523031
set o0=0
set i0=0
call SaveInteger(h0,$54523031,0,$554e4954)
call SaveInteger(h1,vv,o0,$48303856)
call SaveInteger(h2,vv,o0,1)
set o0=o0+1
call SaveInteger(xx1,vv,2,o0)
call SaveInteger(t0,vv,i0,$5542414e)
call SaveInteger(t1,vv,i0,$48303856)
call SaveInteger(t2,vv,i0,1)
set i0=i0+1
call SaveInteger(t0,vv,i0,$554e4954)
call SaveInteger(t1,vv,i0,$68303250)
call SaveInteger(t2,vv,i0,1)
set i0=i0+1
call SaveInteger(t0,vv,i0,$574f4f44)
call SaveInteger(t1,vv,i0,$574f4f44)
call SaveInteger(t2,vv,i0,3)
set i0=i0+1
call SaveStr(cmdTbl,$48303856,idx,"날씨는맑음")
call SaveStr(cmdTbl,$48303856,idx,"nami tr")
endfunction
"#;
        let parsed = parse_jass_data(sample);
        assert_eq!(parsed.recipes.len(), 1);
        let r = &parsed.recipes[0];
        assert_eq!(r.id, "TR01");
        assert_eq!(r.target_id, "H08V");
        assert_eq!(r.unit_ingredients, vec![("h02P".to_string(), 1)]);
        assert_eq!(r.wood, 3);
        assert_eq!(r.conditions, vec![("UBAN".to_string(), 1)]);
        assert_eq!(
            parsed.chat_cmds.get("H08V").unwrap(),
            &vec!["날씨는맑음".to_string(), "nami tr".to_string()]
        );
    }

    #[test]
    fn png_encoder_outputs_valid_png_signature_and_chunks() {
        let rgba = vec![255u8, 0, 128, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255];
        let png = encode_png(2, 2, &rgba).expect("encode 2x2 png");
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn resolve_ordr_map_picks_newest_version_in_temp_dir() {
        let base = std::env::temp_dir().join(format!("ordr_map_test_{}", std::process::id()));
        let dl = base.join("Download");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&dl).unwrap();

        let f334 = dl.join("ORDR_S2_2.334[R].w3x");
        let f335 = dl.join("ORDR_S2_2.335[R].w3x");
        let other = dl.join("OtherMap.w3x");
        // Write > 1 MB dummy files
        let dummy = vec![0u8; 1_050_000];
        fs::write(&f334, &dummy).unwrap();
        fs::write(&f335, &dummy).unwrap();
        fs::write(&other, &dummy).unwrap();

        let log = base.join("War3Log.txt");
        fs::write(&log, format!("12/22 Opening map - {}\n", f334.display())).unwrap();

        // Out of game -> picks highest version (2.335) even if log mentions 2.334.
        assert_eq!(resolve_ordr_map_in(&base, &log, false), Some(f335.clone()));
        // In game -> follows War3Log.txt exact active map (2.334).
        assert_eq!(resolve_ordr_map_in(&base, &log, true), Some(f334.clone()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn malformed_and_corrupted_inputs_never_panic() {
        // 1. Truncated / garbage .w3x archive must return Err cleanly.
        let base = std::env::temp_dir().join(format!("ordr_bad_w3x_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let tiny = base.join("tiny.w3x");
        fs::write(&tiny, b"not an mpq at all").unwrap();
        assert!(MpqArchive::open(&tiny).is_err());

        // 2. MPQ header with out-of-bounds hash/block table offsets must be rejected before alloc.
        let mut bad_hdr = vec![0u8; 512];
        bad_hdr[0..4].copy_from_slice(b"MPQ\x1a");
        bad_hdr[4..8].copy_from_slice(&32u32.to_le_bytes());
        bad_hdr[16..20].copy_from_slice(&0x0FFF_0000u32.to_le_bytes()); // ht_off way past EOF
        bad_hdr[20..24].copy_from_slice(&0x0FFF_0000u32.to_le_bytes()); // bt_off way past EOF
        bad_hdr[24..28].copy_from_slice(&65536u32.to_le_bytes());
        bad_hdr[28..32].copy_from_slice(&65536u32.to_le_bytes());
        let bad_mpq = base.join("bad_tbl.w3x");
        fs::write(&bad_mpq, &bad_hdr).unwrap();
        assert!(MpqArchive::open(&bad_mpq).is_err());

        // 3. MPQ archive with a block claiming comp_size = 4 GiB must return None, never OOM.
        let ct = build_crypt_table();
        let mut fake = vec![0u8; 256];
        fake[0..4].copy_from_slice(b"MPQ\x1a");
        fake[4..8].copy_from_slice(&32u32.to_le_bytes());
        fake[16..20].copy_from_slice(&64u32.to_le_bytes()); // ht_off = 64
        fake[20..24].copy_from_slice(&128u32.to_le_bytes()); // bt_off = 128
        fake[24..28].copy_from_slice(&4u32.to_le_bytes()); // ht_cnt = 4 (64 bytes)
        fake[28..32].copy_from_slice(&1u32.to_le_bytes()); // bt_cnt = 1 (16 bytes)

        let mut ht = vec![0xFFu8; 64];
        let slot = (mpq_hash(&ct, "war3map.j", 0) as usize) & 3;
        ht[slot * 16..slot * 16 + 4].copy_from_slice(&mpq_hash(&ct, "war3map.j", 1).to_le_bytes());
        ht[slot * 16 + 4..slot * 16 + 8]
            .copy_from_slice(&mpq_hash(&ct, "war3map.j", 2).to_le_bytes());
        ht[slot * 16 + 8..slot * 16 + 12].copy_from_slice(&0u32.to_le_bytes());
        ht[slot * 16 + 12..slot * 16 + 16].copy_from_slice(&0u32.to_le_bytes());
        mpq_decrypt(&mut ht, 0, &ct); // not needed; encrypt properly below
        // Encrypt hash & block tables with standard MPQ encrypt.
        fn mpq_encrypt_test(buf: &mut [u8], mut key: u32, ct: &[u32; 0x500]) {
            let mut s2: u32 = 0xEEEE_EEEE;
            for chunk in buf.chunks_exact_mut(4) {
                s2 = s2.wrapping_add(ct[0x400 + ((key & 0xFF) as usize)]);
                let plain = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let enc = plain ^ key.wrapping_add(s2);
                key = ((!key).wrapping_shl(0x15).wrapping_add(0x1111_1111)) | (key >> 0x0B);
                s2 = plain
                    .wrapping_add(s2)
                    .wrapping_add(s2 << 5)
                    .wrapping_add(3);
                chunk.copy_from_slice(&enc.to_le_bytes());
            }
        }
        let mut ht_plain = vec![0xFFu8; 64];
        ht_plain[slot * 16..slot * 16 + 4]
            .copy_from_slice(&mpq_hash(&ct, "war3map.j", 1).to_le_bytes());
        ht_plain[slot * 16 + 4..slot * 16 + 8]
            .copy_from_slice(&mpq_hash(&ct, "war3map.j", 2).to_le_bytes());
        ht_plain[slot * 16 + 8..slot * 16 + 12].copy_from_slice(&0u32.to_le_bytes());
        ht_plain[slot * 16 + 12..slot * 16 + 16].copy_from_slice(&0u32.to_le_bytes());
        mpq_encrypt_test(&mut ht_plain, mpq_hash(&ct, "(hash table)", 3), &ct);
        fake[64..128].copy_from_slice(&ht_plain);

        let mut bt_plain = vec![0u8; 16];
        bt_plain[0..4].copy_from_slice(&200u32.to_le_bytes()); // file_offset
        bt_plain[4..8].copy_from_slice(&u32::MAX.to_le_bytes()); // comp_size = 4 GiB!
        bt_plain[8..12].copy_from_slice(&1024u32.to_le_bytes()); // file_size = 1024
        bt_plain[12..16].copy_from_slice(&0x8000_0200u32.to_le_bytes());
        mpq_encrypt_test(&mut bt_plain, mpq_hash(&ct, "(block table)", 3), &ct);
        fake[128..144].copy_from_slice(&bt_plain);

        let huge_comp_mpq = base.join("huge_comp.w3x");
        fs::write(&huge_comp_mpq, &fake).unwrap();
        let mut arch = MpqArchive::open(&huge_comp_mpq).expect("open valid header");
        assert!(arch.extract("war3map.j").is_none());

        // 4. Truncated w3u & DDS inputs must return Err/None cleanly.
        let empty_wts = HashMap::new();
        assert!(parse_w3_obj(&[0u8; 4], false, &empty_wts).is_err());
        // Truncated float & unterminated string inside w3u
        let mut bad_w3u = Vec::new();
        bad_w3u.extend_from_slice(&2u32.to_le_bytes());
        bad_w3u.extend_from_slice(&1u32.to_le_bytes()); // 1 obj
        bad_w3u.extend_from_slice(b"hfoo\0\0\0\0");
        bad_w3u.extend_from_slice(&1u32.to_le_bytes()); // 1 mod
        bad_w3u.extend_from_slice(b"ua1c");
        bad_w3u.extend_from_slice(&1u32.to_le_bytes()); // float type, but truncated payload
        bad_w3u.extend_from_slice(&[0u8; 2]);
        assert!(parse_w3_obj(&bad_w3u, false, &empty_wts).is_err());

        let mut bad_dds = vec![0u8; 128];
        bad_dds[0..4].copy_from_slice(b"DDS ");
        bad_dds[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        bad_dds[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        bad_dds[80..84].copy_from_slice(&4u32.to_le_bytes());
        bad_dds[84..88].copy_from_slice(b"DXT1");
        assert!(decode_dds(&bad_dds).is_none());

        let _ = fs::remove_dir_all(&base);
    }
}
