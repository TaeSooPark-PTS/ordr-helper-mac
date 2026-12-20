use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::json::{escape_json, parse_json_report, JsonVal};

/// Dynamic ORDR addon rules (gorosei, tracked abilities, inventory items, record-book items,
/// evolution ability, banned vertex color). Built-in defaults match AddOn.ORD.lua, and any user
/// edits in `~/Library/Application Support/ordr_helper_mac/addon_rules.json` are hot-reloaded
/// automatically without rebuilding the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonRules {
    pub gorosei: BTreeMap<String, String>,
    pub tracked_abilities: BTreeMap<String, (String, String)>,
    pub inventory_items: BTreeMap<String, String>,
    pub record_items: BTreeSet<String>,
    pub evolution_ability_code: String,
    pub banned_vertex_rgb: u32,
    pub loaded_from_file: bool,
    /// Number of entries in `addon_rules.json` that were skipped because they were malformed
    /// (wrong key length, wrong value type, ...). Shown in the status line so edits never fail silently.
    pub ignored_entries: usize,
}

impl Default for AddonRules {
    fn default() -> Self {
        let gorosei = [
            ("E20o", "워큐리"),
            ("130o", "새턴"),
            ("230o", "나스쥬로"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

        // Key is little-endian reversed 4CC as read from CAbility::typeId -> (TMO response code, label)
        let tracked_abilities = [
            ("VK0A", ("A0KV", "원피스")),
            ("A31A", ("A13A", "그린블러드 부여")),
            ("431A", ("A134", "그린블러드 강화")),
            ("WK0A", ("A0KW", "강렬함")),
            ("YK0A", ("A0KY", "냉철함")),
            ("XK0A", ("A0KX", "신속함")),
            ("9P0A", ("A0P9", "기후 변화")),
            ("8P0A", ("A0P8", "카리스마")),
            ("BP0A", ("A0PB", "식량 보급")),
            ("AP0A", ("A0PA", "해상 디너")),
        ]
        .into_iter()
        .map(|(k, (c, l))| (k.to_string(), (c.to_string(), l.to_string())))
        .collect();

        let inventory_items = [
            ("100I", "AI00"),
            ("000I", "AI01"),
            ("200I", "AI02"),
            ("300I", "AI03"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

        let record_items = (0..=21).map(|i| format!("AI{:02}", i)).collect();

        Self {
            gorosei,
            tracked_abilities,
            inventory_items,
            record_items,
            evolution_ability_code: "2enA".into(),
            banned_vertex_rgb: 0x0026_2626,
            loaded_from_file: false,
            ignored_entries: 0,
        }
    }
}

impl AddonRules {
    pub fn to_pretty_json(&self) -> String {
        let mut out = String::from("{\n");

        out.push_str("  \"gorosei\": {\n");
        for (i, (k, v)) in self.gorosei.iter().enumerate() {
            let comma = if i + 1 < self.gorosei.len() { "," } else { "" };
            out.push_str(&format!("    \"{}\": \"{}\"{}\n", escape_json(k), escape_json(v), comma));
        }
        out.push_str("  },\n");

        out.push_str("  \"tracked_abilities\": {\n");
        for (i, (k, (code, label))) in self.tracked_abilities.iter().enumerate() {
            let comma = if i + 1 < self.tracked_abilities.len() { "," } else { "" };
            out.push_str(&format!(
                "    \"{}\": [\"{}\", \"{}\"]{}\n",
                escape_json(k),
                escape_json(code),
                escape_json(label),
                comma
            ));
        }
        out.push_str("  },\n");

        out.push_str("  \"inventory_items\": {\n");
        for (i, (k, v)) in self.inventory_items.iter().enumerate() {
            let comma = if i + 1 < self.inventory_items.len() { "," } else { "" };
            out.push_str(&format!("    \"{}\": \"{}\"{}\n", escape_json(k), escape_json(v), comma));
        }
        out.push_str("  },\n");

        out.push_str("  \"record_items\": [");
        for (i, item) in self.record_items.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push('"');
            out.push_str(&escape_json(item));
            out.push('"');
        }
        out.push_str("],\n");

        out.push_str(&format!(
            "  \"evolution_ability_code\": \"{}\",\n",
            escape_json(&self.evolution_ability_code)
        ));
        out.push_str(&format!(
            "  \"banned_vertex_rgb\": \"0x{:06X}\"\n",
            self.banned_vertex_rgb & 0x00ff_ffff
        ));
        out.push_str("}\n");
        out
    }

    pub fn from_json(input: &str) -> Result<Self, String> {
        let root = match parse_json_report(input)? {
            JsonVal::Obj(root) => root,
            _ => return Err("최상위가 JSON 객체({ ... })가 아닙니다".into()),
        };
        let mut rules = Self::default();
        let mut ignored = 0usize;

        if let Some(val) = root.get("gorosei") {
            if let JsonVal::Obj(map) = val {
                let mut next = BTreeMap::new();
                for (k, v) in map {
                    match v {
                        JsonVal::Str(label) if k.len() == 4 => {
                            next.insert(k.clone(), label.clone());
                        }
                        _ => ignored += 1,
                    }
                }
                if !next.is_empty() {
                    rules.gorosei = next;
                }
            } else {
                ignored += 1;
            }
        }

        if let Some(val) = root.get("tracked_abilities") {
            if let JsonVal::Obj(map) = val {
                let mut next = BTreeMap::new();
                for (k, v) in map {
                    if k.len() != 4 {
                        ignored += 1;
                        continue;
                    }
                    match v {
                        JsonVal::Arr(arr) if arr.len() >= 2 => {
                            if let (JsonVal::Str(code), JsonVal::Str(label)) = (&arr[0], &arr[1]) {
                                next.insert(k.clone(), (code.clone(), label.clone()));
                            } else {
                                ignored += 1;
                            }
                        }
                        JsonVal::Str(code) => {
                            next.insert(k.clone(), (code.clone(), code.clone()));
                        }
                        _ => ignored += 1,
                    }
                }
                if !next.is_empty() {
                    rules.tracked_abilities = next;
                }
            } else {
                ignored += 1;
            }
        }

        if let Some(val) = root.get("inventory_items") {
            if let JsonVal::Obj(map) = val {
                let mut next = BTreeMap::new();
                for (k, v) in map {
                    match v {
                        JsonVal::Str(resp) if k.len() == 4 && !resp.is_empty() => {
                            next.insert(k.clone(), resp.clone());
                        }
                        _ => ignored += 1,
                    }
                }
                if !next.is_empty() {
                    rules.inventory_items = next;
                }
            } else {
                ignored += 1;
            }
        }

        if let Some(val) = root.get("record_items") {
            if let JsonVal::Arr(arr) = val {
                let mut next = BTreeSet::new();
                for item in arr {
                    match item {
                        JsonVal::Str(s) if s.len() == 4 => {
                            next.insert(s.clone());
                        }
                        _ => ignored += 1,
                    }
                }
                if !next.is_empty() {
                    rules.record_items = next;
                }
            } else {
                ignored += 1;
            }
        }

        if let Some(val) = root.get("evolution_ability_code") {
            match val {
                JsonVal::Str(evo) if evo.len() == 4 => rules.evolution_ability_code = evo.clone(),
                _ => ignored += 1,
            }
        }

        if let Some(val) = root.get("banned_vertex_rgb") {
            match val {
                JsonVal::Num(n) if *n >= 0 => {
                    rules.banned_vertex_rgb = (*n as u32) & 0x00ff_ffff;
                }
                JsonVal::Float(f) if *f >= 0.0 && f.fract() == 0.0 && *f <= u32::MAX as f64 => {
                    rules.banned_vertex_rgb = (*f as u32) & 0x00ff_ffff;
                }
                JsonVal::Str(s) => {
                    let t = s.trim();
                    let clean = t
                        .strip_prefix("0x")
                        .or_else(|| t.strip_prefix("0X"))
                        .or_else(|| t.strip_prefix('#'))
                        .unwrap_or(t);
                    match u32::from_str_radix(clean, 16) {
                        Ok(parsed) => rules.banned_vertex_rgb = parsed & 0x00ff_ffff,
                        Err(_) => ignored += 1,
                    }
                }
                _ => ignored += 1,
            }
        }

        rules.loaded_from_file = true;
        rules.ignored_entries = ignored;
        Ok(rules)
    }
}

pub fn default_rules_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("Library/Application Support/ordr_helper_mac/addon_rules.json")
}

/// Ensures `addon_rules.json` exists with clean defaults so users can edit it anytime.
pub fn ensure_rules_template(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {}", e))?;
    }
    let json = AddonRules::default().to_pretty_json();
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json.as_bytes()).map_err(|e| format!("write tmp failed: {}", e))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename failed: {}", e))?;
    Ok(())
}

pub struct RuleLoader {
    path: PathBuf,
    current: AddonRules,
    last_mtime: Option<(u64, u128)>,
    last_check: Option<Instant>,
    last_error: Option<String>,
}

impl RuleLoader {
    pub fn new_default() -> Self {
        Self::new(default_rules_path())
    }

    pub fn new(path: PathBuf) -> Self {
        let mut loader = Self {
            path,
            current: AddonRules::default(),
            last_mtime: None,
            last_check: None,
            last_error: None,
        };
        loader.reload_now();
        loader
    }

    pub fn rules(&self) -> &AddonRules {
        &self.current
    }

    /// Error from the most recent attempt to load `addon_rules.json`, if it failed.
    /// While this is set, the previously loaded (or built-in) rules stay in effect.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Checks file mtime at most once every 2 seconds and hot-reloads if modified.
    /// Returns `true` if rules changed on this call.
    pub fn poll_hot_reload(&mut self) -> bool {
        let now = Instant::now();
        if let Some(prev) = self.last_check {
            if now.duration_since(prev) < Duration::from_secs(2) {
                return false;
            }
        }
        self.last_check = Some(now);
        self.reload_if_changed()
    }

    pub fn reload_now(&mut self) -> bool {
        self.last_check = Some(Instant::now());
        self.reload_if_changed()
    }

    fn reload_if_changed(&mut self) -> bool {
        let meta = match fs::metadata(&self.path) {
            Ok(m) if m.is_file() => m,
            _ => {
                let had_error = self.last_error.take().is_some();
                if self.last_mtime.is_some() {
                    self.last_mtime = None;
                    self.current = AddonRules::default();
                    return true;
                }
                return had_error;
            }
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let stamp = (meta.len(), mtime);
        if self.last_mtime == Some(stamp) {
            return false;
        }
        // Remember the stamp even on failure: a broken file is not re-parsed every 2 seconds,
        // only after the user saves it again.
        self.last_mtime = Some(stamp);
        let text = match fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) => {
                self.last_error = Some(format!("읽기 실패: {}", e));
                return true;
            }
        };
        match AddonRules::from_json(&text) {
            Ok(parsed) => {
                self.current = parsed;
                self.last_error = None;
                true
            }
            Err(e) => {
                self.last_error = Some(e);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn temp_rules_path(tag: &str) -> (PathBuf, PathBuf) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ordr_rules_{}_{}", tag, nonce));
        let path = root.join("addon_rules.json");
        (root, path)
    }

    #[test]
    fn addon_rules_json_override_and_hot_reload() {
        let (root, path) = temp_rules_path("reload");

        // Starts with defaults when file does not exist
        let mut loader = RuleLoader::new(path.clone());
        assert!(!loader.rules().loaded_from_file);
        assert_eq!(loader.rules().record_items.len(), 22);
        assert_eq!(loader.rules().gorosei.len(), 3);

        // Create default template and verify lossless round-trip
        ensure_rules_template(&path).expect("template write failed");
        assert!(loader.reload_now());
        assert!(loader.rules().loaded_from_file);
        assert_eq!(loader.rules().record_items.len(), 22);
        assert_eq!(loader.rules().banned_vertex_rgb, 0x0026_2626);
        assert_eq!(loader.rules().ignored_entries, 0);
        assert!(loader.last_error().is_none());

        // User edits addon_rules.json to add AI22, new gorosei, and new ability -> hot reloads!
        let mut custom = AddonRules::default();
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
    fn broken_rules_file_reports_error_and_keeps_previous_rules() {
        let (root, path) = temp_rules_path("broken");
        fs::create_dir_all(&root).unwrap();
        let mut custom = AddonRules::default();
        custom.record_items.insert("AI22".into());
        fs::write(&path, custom.to_pretty_json()).unwrap();
        let mut loader = RuleLoader::new(path.clone());
        assert!(loader.rules().record_items.contains("AI22"));

        // Trailing comma -> syntax error with a location, previous rules stay active.
        fs::write(&path, "{\n  \"record_items\": [\"AI00\",]\n}\n").unwrap();
        assert!(loader.reload_now());
        let err = loader.last_error().expect("error expected").to_string();
        assert!(err.contains("2행"), "{}", err);
        assert!(loader.rules().record_items.contains("AI22"));

        // Fixing the file clears the error.
        fs::write(&path, "{ \"banned_vertex_rgb\": 2500134.0 }").unwrap();
        assert!(loader.reload_now());
        assert!(loader.last_error().is_none());
        assert_eq!(loader.rules().banned_vertex_rgb, 2_500_134);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_entries_are_counted() {
        let rules = AddonRules::from_json(
            r#"{"gorosei": {"E20o": "워큐리", "TOOLONG": "x"}, "record_items": ["AI00", 5], "evolution_ability_code": 3}"#,
        )
        .unwrap();
        assert_eq!(rules.ignored_entries, 3);
        assert_eq!(rules.gorosei.len(), 1);
        assert_eq!(rules.record_items.len(), 1);
        assert_eq!(rules.evolution_ability_code, "2enA");
    }
}
