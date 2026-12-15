//! Zero-dependency NeoForge-style TOML configuration reader and Horizon `Hooks` glue.
//!
//! Supports flat and nested `[a.b]` tables, dotted keys (`a.b = 1`), inline `#` comments
//! outside strings, escaped/literal strings, underscores in numeric literals, and
//! single- or multi-line string arrays (`["a", "b"]`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mod_api::{Config, ConfigFile, ConfigKind, RegisterConfigsEvent};

/// Parsed key-value map from a NeoForge-style TOML config document.
///
/// Keys are stored in canonical dotted form (e.g. section `"a.b"` + key `"c"` -> `"a.b.c"`),
/// so `[a.b]\nc = 1`, `[a]\nb.c = 1`, and `a.b.c = 1` all resolve identically.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TomlDoc {
    entries: BTreeMap<String, String>,
}

impl TomlDoc {
    /// Parse a TOML config string into a [`TomlDoc`]. Malformed lines are skipped
    /// so partial or hand-edited configs fall back cleanly to caller defaults.
    pub fn parse(text: &str) -> Self {
        let mut entries = BTreeMap::new();
        let mut section = String::new();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);

        let mut lines = text.lines();
        while let Some(raw_line) = lines.next() {
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with("[[") && line.ends_with("]]") {
                // Array-of-tables headers are not flat config sections; reset section.
                section.clear();
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let inner = line[1..line.len() - 1].trim();
                section = normalize_key_path(inner);
                continue;
            }
            let Some((key_raw, val_raw)) = split_key_value(line) else {
                continue;
            };
            let key_path = normalize_key_path(key_raw);
            if key_path.is_empty() {
                continue;
            }

            let mut val = val_raw.trim().to_string();
            // Accumulate multi-line array values `[ ... ]`.
            if val.starts_with('[') && bracket_balance(&val) > 0 {
                for next_raw in lines.by_ref() {
                    let next = strip_comment(next_raw).trim();
                    if next.is_empty() {
                        continue;
                    }
                    val.push(' ');
                    val.push_str(next);
                    if bracket_balance(&val) <= 0 {
                        break;
                    }
                }
            }

            let full_key = join_path(&section, &key_path);
            entries.insert(full_key, val);
        }

        Self { entries }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether `section` + `key` is present in the parsed document.
    pub fn contains(&self, section: &str, key: &str) -> bool {
        self.get_raw(section, key).is_some()
    }

    /// Return the raw (comment-stripped, trimmed) TOML value literal for `(section, key)`.
    pub fn get_raw(&self, section: &str, key: &str) -> Option<&str> {
        let full = join_path(&normalize_key_path(section), &normalize_key_path(key));
        self.entries.get(&full).map(String::as_str)
    }

    /// Read a `bool` value (`true` / `false`), returning `default` if absent or invalid.
    pub fn get_bool(&self, section: &str, key: &str, default: bool) -> bool {
        match self.get_raw(section, key) {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        }
    }

    /// Read an `i64` value (supporting TOML `_` digit separators), returning `default` if absent or invalid.
    pub fn get_i64(&self, section: &str, key: &str, default: i64) -> i64 {
        let Some(raw) = self.get_raw(section, key) else {
            return default;
        };
        parse_int_i64(raw).unwrap_or(default)
    }

    /// Read an `i32` value (clamped from `i64`), returning `default` if absent or invalid.
    pub fn get_i32(&self, section: &str, key: &str, default: i32) -> i32 {
        let Some(raw) = self.get_raw(section, key) else {
            return default;
        };
        parse_int_i64(raw)
            .map(|v| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
            .unwrap_or(default)
    }

    /// Read a `u64` value (supporting TOML `_` digit separators), returning `default` if absent or invalid.
    pub fn get_u64(&self, section: &str, key: &str, default: u64) -> u64 {
        let Some(raw) = self.get_raw(section, key) else {
            return default;
        };
        parse_uint_u64(raw).unwrap_or(default)
    }

    /// Read a `u32` value (clamped from `u64`), returning `default` if absent or invalid.
    pub fn get_u32(&self, section: &str, key: &str, default: u32) -> u32 {
        let Some(raw) = self.get_raw(section, key) else {
            return default;
        };
        parse_uint_u64(raw)
            .map(|v| v.min(u64::from(u32::MAX)) as u32)
            .unwrap_or(default)
    }

    /// Read an `f64` value (supporting TOML `_` digit separators), returning `default` if absent or invalid.
    pub fn get_f64(&self, section: &str, key: &str, default: f64) -> f64 {
        let Some(raw) = self.get_raw(section, key) else {
            return default;
        };
        let cleaned = raw.replace('_', "");
        cleaned
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    /// Read a string value (`"..."` with basic escapes, `'...'` literal, or bare token),
    /// returning `default` if absent.
    pub fn get_str(&self, section: &str, key: &str, default: &str) -> String {
        let Some(raw) = self.get_raw(section, key) else {
            return default.to_owned();
        };
        parse_toml_string(raw).unwrap_or_else(|| default.to_owned())
    }

    /// Read a string array (`["a", "b"]`, single- or multi-line), returning `default`
    /// if absent or not a valid bracketed list.
    pub fn get_str_list(&self, section: &str, key: &str, default: &[&str]) -> Vec<String> {
        let Some(raw) = self.get_raw(section, key) else {
            return default.iter().map(|s| (*s).to_owned()).collect();
        };
        parse_str_list(raw).unwrap_or_else(|| default.iter().map(|s| (*s).to_owned()).collect())
    }
}

/// Read a TOML config file by `filename` (e.g. `"mymod-common.toml"`), searching:
/// 1. `$HORIZON_CONFIG_DIR/<filename>` (when set)
/// 2. `config/<filename>`
/// 3. `defaultconfigs/<filename>`
/// 4. `<dir>/<filename>` and `<dir>/config/<filename>` for each dir in `fallback_dirs`
pub fn load_toml_text(filename: &str, fallback_dirs: &[&Path]) -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3 + fallback_dirs.len() * 2);
    if let Some(env_dir) = std::env::var_os("HORIZON_CONFIG_DIR") {
        candidates.push(PathBuf::from(env_dir).join(filename));
    }
    candidates.push(PathBuf::from("config").join(filename));
    candidates.push(PathBuf::from("defaultconfigs").join(filename));
    for dir in fallback_dirs {
        candidates.push(dir.join(filename));
        candidates.push(dir.join("config").join(filename));
    }
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some(text);
        }
    }
    None
}

/// Load and parse a TOML config file from disk, falling back to `default_text` if not found.
pub fn load_toml(filename: &str, fallback_dirs: &[&Path], default_text: &str) -> TomlDoc {
    match load_toml_text(filename, fallback_dirs) {
        Some(text) => TomlDoc::parse(&text),
        None => TomlDoc::parse(default_text),
    }
}

/// Register a NeoForge-style TOML config in `Hooks::register_configs`.
/// When `file` is `None`, uses Horizon's default `<mod_id>-<kind>.toml`.
pub fn register_toml_config(
    event: &mut RegisterConfigsEvent<'_>,
    mod_id: &str,
    kind: ConfigKind,
    file: Option<&str>,
    default_toml: &str,
) {
    let cfg = match file {
        Some(path) => Config::new(mod_id, kind, default_toml).file(path),
        None => Config::new(mod_id, kind, default_toml),
    };
    event.configs.push(cfg);
}

/// Check whether a `ConfigFile` event matches `(mod_id, kind, file)`.
/// When `file` is `None`, matches `<mod_id>-<kind>.toml`.
pub fn matches_config(
    config: &ConfigFile,
    mod_id: &str,
    kind: ConfigKind,
    file: Option<&str>,
) -> bool {
    if config.mod_id != mod_id || config.kind != kind {
        return false;
    }
    match file {
        Some(expected) => config.file == expected,
        None => config.file == default_config_filename(mod_id, kind),
    }
}

/// Parse a `ConfigFile` into a [`TomlDoc`] if it matches `(mod_id, kind, file)`.
pub fn parse_config_event(
    config: &ConfigFile,
    mod_id: &str,
    kind: ConfigKind,
    file: Option<&str>,
) -> Option<TomlDoc> {
    if matches_config(config, mod_id, kind, file) {
        Some(TomlDoc::parse(&config.text))
    } else {
        None
    }
}

/// Default NeoForge/Horizon filename `<mod_id>-<kind>.toml` for a `ConfigKind`.
pub fn default_config_filename(mod_id: &str, kind: ConfigKind) -> String {
    let suffix = match kind {
        ConfigKind::Client => "client",
        ConfigKind::Common => "common",
        ConfigKind::Server => "server",
        _ => "common",
    };
    format!("{mod_id}-{suffix}.toml")
}

// --- Internal TOML helpers ---

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => return &line[..i],
                _ => {}
            }
        }
    }
    line
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'=' => return Some((&line[..i], &line[i + 1..])),
                _ => {}
            }
        }
    }
    None
}

fn bracket_balance(text: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for b in text.bytes() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'[' => depth += 1,
                b']' => depth -= 1,
                _ => {}
            }
        }
    }
    depth
}

fn normalize_key_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in trimmed.chars() {
        if in_double {
            if escaped {
                cur.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                cur.push(ch);
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                cur.push(ch);
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '.' => {
                    let seg = cur.trim();
                    if !seg.is_empty() {
                        parts.push(seg.to_owned());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
    }
    let seg = cur.trim();
    if !seg.is_empty() {
        parts.push(seg.to_owned());
    }
    parts.join(".")
}

fn join_path(section: &str, key: &str) -> String {
    if section.is_empty() {
        key.to_owned()
    } else if key.is_empty() {
        section.to_owned()
    } else {
        format!("{section}.{key}")
    }
}

fn parse_int_i64(raw: &str) -> Option<i64> {
    let cleaned = raw.trim().replace('_', "");
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16).ok()
    } else {
        cleaned.parse::<i64>().ok()
    }
}

fn parse_uint_u64(raw: &str) -> Option<u64> {
    let cleaned = raw.trim().replace('_', "");
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).ok()
    } else {
        cleaned.parse::<u64>().ok()
    }
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        Some(out)
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        Some(s[1..s.len() - 1].to_owned())
    } else if !s.is_empty() {
        Some(s.to_owned())
    } else {
        None
    }
}

fn parse_str_list(raw: &str) -> Option<Vec<String>> {
    let s = raw.trim();
    if !(s.starts_with('[') && s.ends_with(']')) {
        return None;
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, b) in inner.bytes().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b',' => {
                    let elem = inner[start..i].trim();
                    if !elem.is_empty() {
                        items.push(parse_toml_string(elem)?);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(parse_toml_string(tail)?);
    }
    Some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_tables_dotted_keys_and_types() {
        let toml = r##"
# Top-level comment
enabled = true
color = "#FF00AA" # inline comment after quoted hash

[machine]
    capacity = 64_000
    rate = -250
    multiplier = 1.75
    mode = "ALL"

[machine.upgrades]
    maxSlots = 4
    literal = 'C:\path\stay'
    escaped = "line1\n\"quoted\""

[other]
    sub.flag = false
    hexVal = 0x10
"##;
        let doc = TomlDoc::parse(toml);
        assert!(doc.get_bool("", "enabled", false));
        assert_eq!(doc.get_str("", "color", ""), "#FF00AA");
        assert_eq!(doc.get_u64("machine", "capacity", 0), 64_000);
        assert_eq!(doc.get_i64("machine", "rate", 0), -250);
        assert_eq!(doc.get_i32("machine", "rate", 0), -250);
        assert!((doc.get_f64("machine", "multiplier", 0.0) - 1.75).abs() < 1e-9);
        assert_eq!(doc.get_str("machine", "mode", "NONE"), "ALL");
        assert_eq!(doc.get_u32("machine.upgrades", "maxSlots", 0), 4);
        assert_eq!(
            doc.get_str("machine.upgrades", "literal", ""),
            r"C:\path\stay"
        );
        assert_eq!(
            doc.get_str("machine.upgrades", "escaped", ""),
            "line1\n\"quoted\""
        );
        assert!(!doc.get_bool("other.sub", "flag", true));
        assert_eq!(doc.get_i64("other", "hexVal", 0), 16);
        // Missing keys fall back to defaults.
        assert_eq!(doc.get_i64("machine", "missing", 99), 99);
        assert_eq!(doc.get_bool("machine", "missing", true), true);
    }

    #[test]
    fn parses_single_and_multiline_string_lists() {
        let toml = r#"
[filters]
    empty = []
    inline = ["minecraft:stone", 'minecraft:dirt',]
    multi = [
        # comment inside list
        "minecraft:bedrock",
        "mod:item,with,comma",
        "mod:item#tag",
    ]
"#;
        let doc = TomlDoc::parse(toml);
        assert_eq!(doc.get_str_list("filters", "empty", &["x"]), Vec::<String>::new());
        assert_eq!(
            doc.get_str_list("filters", "inline", &[]),
            vec!["minecraft:stone", "minecraft:dirt"]
        );
        assert_eq!(
            doc.get_str_list("filters", "multi", &[]),
            vec!["minecraft:bedrock", "mod:item,with,comma", "mod:item#tag"]
        );
        assert_eq!(
            doc.get_str_list("filters", "missing", &["fallback"]),
            vec!["fallback"]
        );
    }

    #[test]
    fn loads_toml_text_from_fallback_dir() {
        let dir = std::env::temp_dir().join(format!(
            "swan_api_toml_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("testmod-common.toml");
        std::fs::write(&file_path, "[general]\nvalue = 42\n").expect("write temp toml");

        let doc = load_toml("testmod-common.toml", &[dir.as_path()], "[general]\nvalue = 1\n");
        assert_eq!(doc.get_i64("general", "value", 0), 42);

        let fallback = load_toml("nonexistent-xyz.toml", &[dir.as_path()], "[general]\nvalue = 7\n");
        assert_eq!(fallback.get_i64("general", "value", 0), 7);

        let _ = std::fs::remove_file(&file_path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn default_config_filename_matches_neoforge_convention() {
        assert_eq!(
            default_config_filename("stepcrafter", ConfigKind::Common),
            "stepcrafter-common.toml"
        );
        assert_eq!(
            default_config_filename("mymod", ConfigKind::Server),
            "mymod-server.toml"
        );
        assert_eq!(
            default_config_filename("mymod", ConfigKind::Client),
            "mymod-client.toml"
        );
    }
}
