use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::json::{escape_json, parse_json, JsonVal};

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
        let Some(JsonVal::Obj(root)) = parse_json(input) else {
            return Err("addon_rules.json 최상위가 JSON 객체가 아닙니다".into());
        };
        let mut rules = Self::default();

        if let Some(JsonVal::Obj(map)) = root.get("gorosei") {
            let mut next = BTreeMap::new();
            for (k, v) in map {
                if let JsonVal::Str(label) = v {
                    if k.len() == 4 {
                        next.insert(k.clone(), label.clone());
                    }
                }
            }
            if !next.is_empty() {
                rules.gorosei = next;
            }
        }

        if let Some(JsonVal::Obj(map)) = root.get("tracked_abilities") {
            let mut next = BTreeMap::new();
            for (k, v) in map {
                if k.len() != 4 {
                    continue;
                }
                match v {
                    JsonVal::Arr(arr) if arr.len() >= 2 => {
                        if let (JsonVal::Str(code), JsonVal::Str(label)) = (&arr[0], &arr[1]) {
                            next.insert(k.clone(), (code.clone(), label.clone()));
                        }
                    }
                    JsonVal::Str(code) => {
                        next.insert(k.clone(), (code.clone(), code.clone()));
                    }
                    _ => {}
                }
            }
            if !next.is_empty() {
                rules.tracked_abilities = next;
            }
        }

        if let Some(JsonVal::Obj(map)) = root.get("inventory_items") {
            let mut next = BTreeMap::new();
            for (k, v) in map {
                if let JsonVal::Str(resp) = v {
                    if k.len() == 4 && !resp.is_empty() {
                        next.insert(k.clone(), resp.clone());
                    }
                }
            }
            if !next.is_empty() {
                rules.inventory_items = next;
            }
        }

        if let Some(JsonVal::Arr(arr)) = root.get("record_items") {
            let mut next = BTreeSet::new();
            for item in arr {
                if let JsonVal::Str(s) = item {
                    if s.len() == 4 {
                        next.insert(s.clone());
                    }
                }
            }
            if !next.is_empty() {
                rules.record_items = next;
            }
        }

        if let Some(JsonVal::Str(evo)) = root.get("evolution_ability_code") {
            if evo.len() == 4 {
                rules.evolution_ability_code = evo.clone();
            }
        }

        if let Some(val) = root.get("banned_vertex_rgb") {
            match val {
                JsonVal::Num(n) if *n >= 0 => {
                    rules.banned_vertex_rgb = (*n as u32) & 0x00ff_ffff;
                }
                JsonVal::Str(s) => {
                    let clean = s
                        .trim()
                        .trim_start_matches("0x")
                        .trim_start_matches("0X")
                        .trim_start_matches('#');
                    if let Ok(parsed) = u32::from_str_radix(clean, 16) {
                        rules.banned_vertex_rgb = parsed & 0x00ff_ffff;
                    }
                }
                _ => {}
            }
        }

        rules.loaded_from_file = true;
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
        };
        loader.reload_now();
        loader
    }

    pub fn rules(&self) -> &AddonRules {
        &self.current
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
                if self.last_mtime.is_some() {
                    self.last_mtime = None;
                    self.current = AddonRules::default();
                    return true;
                }
                return false;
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
        self.last_mtime = Some(stamp);
        if let Ok(text) = fs::read_to_string(&self.path) {
            if let Ok(parsed) = AddonRules::from_json(&text) {
                self.current = parsed;
                return true;
            }
        }
        false
    }
}
