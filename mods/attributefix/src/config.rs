//! Configuration, default attribute range overrides, and JSON loader for `attributefix`.

use mod_api::serde_json::{self, Value};
use mod_api::{ConfigEntryKind, ConfigFileError, ConfigFiles, ConfigPath};
use std::collections::BTreeMap;
use std::fmt;

/// Upstream AttributeFix default raised maximum (`1_000_000.0`).
pub const DEFAULT_MAX: f64 = 1_000_000.0;

/// One attribute's range override entry (`RangeConfig` in upstream AttributeFix).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeConfig {
    /// Whether this attribute's range should be modified.
    pub modify_range: bool,
    /// Lower bound (must be finite and strictly less than `max`).
    pub min: f64,
    /// Upper bound (must be finite and strictly greater than `min`).
    pub max: f64,
}

impl RangeConfig {
    /// Constructs a new `RangeConfig`.
    pub const fn new(modify_range: bool, min: f64, max: f64) -> Self {
        Self {
            modify_range,
            min,
            max,
        }
    }

    /// Returns `true` when `min` and `max` are finite and `min < max`.
    pub fn is_valid(&self) -> bool {
        self.min.is_finite() && self.max.is_finite() && self.min < self.max
    }

    /// Clamps `value` into `[self.min, self.max]`, matching `RangedAttribute.sanitizeValue`
    /// (`NaN` maps to `self.min`).
    pub fn clamp(&self, value: f64) -> f64 {
        if value.is_nan() {
            return self.min;
        }
        value.clamp(self.min, self.max)
    }

    /// Parses either upstream Prickle nested JSON (`{"min": {"value": 1.0}, ...}`)
    /// or flat JSON (`{"modify_range": true, "min": 1.0, "max": 1000000.0}`).
    pub fn from_json_str(text: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| "root JSON value must be an object".to_owned())?;

        let modify_range = read_bool_field(obj, "modify_range")?;
        let min = read_f64_field(obj, "min")?;
        let max = read_f64_field(obj, "max")?;
        Ok(Self {
            modify_range,
            min,
            max,
        })
    }

    /// Serializes this entry in upstream Prickle JSON format for default config files.
    pub fn to_prickle_json(&self) -> String {
        format!(
            concat!(
                "{{\n",
                "  \"modify_range\": {{\n",
                "    \"//\": \"Determines if the range for the attribute should be modified or not.\",\n",
                "    \"//default\": {},\n",
                "    \"value\": {}\n",
                "  }},\n",
                "  \"min\": {{\n",
                "    \"//\": \"The lowest possible value for the attribute.\",\n",
                "    \"//default\": {:?},\n",
                "    \"value\": {:?}\n",
                "  }},\n",
                "  \"max\": {{\n",
                "    \"//\": \"The highest possible value for the attribute.\",\n",
                "    \"//default\": {:?},\n",
                "    \"value\": {:?}\n",
                "  }}\n",
                "}}\n"
            ),
            self.modify_range, self.modify_range, self.min, self.min, self.max, self.max
        )
    }
}

fn read_bool_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<bool, String> {
    let field = obj
        .get(key)
        .ok_or_else(|| format!("missing field `{key}`"))?;
    if let Some(v) = field.as_bool() {
        return Ok(v);
    }
    if let Some(v) = field.as_object().and_then(|m| m.get("value")).and_then(Value::as_bool) {
        return Ok(v);
    }
    Err(format!("field `{key}` must be a boolean or an object with boolean `value`"))
}

fn read_f64_field(obj: &serde_json::Map<String, Value>, key: &str) -> Result<f64, String> {
    let field = obj
        .get(key)
        .ok_or_else(|| format!("missing field `{key}`"))?;
    if let Some(v) = field.as_f64() {
        return Ok(v);
    }
    if let Some(v) = field.as_object().and_then(|m| m.get("value")).and_then(Value::as_f64) {
        return Ok(v);
    }
    Err(format!("field `{key}` must be a number or an object with numeric `value`"))
}

/// Validation or parse failure when registering or loading a [`RangeConfig`].
#[derive(Clone, Debug, PartialEq)]
pub enum RangeError {
    /// Upstream check: `min >= max` or a non-finite bound.
    InvalidBounds {
        attribute: String,
        min: f64,
        max: f64,
    },
    /// Failed to parse a JSON config file.
    ParseError {
        attribute: String,
        message: String,
    },
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBounds {
                attribute,
                min,
                max,
            } => write!(
                f,
                "User Error: A minimum can not exceed or equal a maximum value for {attribute} (min={min}, max={max})."
            ),
            Self::ParseError { attribute, message } => {
                write!(f, "Failed to parse range config for {attribute}: {message}")
            }
        }
    }
}

impl std::error::Error for RangeError {}

/// Upstream `RangeConfig.NEW_DEFAULT_VALUES` mapped to Horizon 26.3 canonical attribute IDs.
///
/// Legacy 1.21.1 IDs (`minecraft:generic.*`) are normalized to these IDs by
/// [`normalize_attribute_id`].
pub const NEW_DEFAULT_VALUES: &[(&str, RangeConfig)] = &[
    ("minecraft:max_health", RangeConfig::new(true, 1.0, DEFAULT_MAX)),
    ("minecraft:armor", RangeConfig::new(true, 0.0, DEFAULT_MAX)),
    ("minecraft:armor_toughness", RangeConfig::new(true, 0.0, DEFAULT_MAX)),
    ("minecraft:attack_damage", RangeConfig::new(true, 0.0, DEFAULT_MAX)),
    ("minecraft:attack_knockback", RangeConfig::new(true, 0.0, DEFAULT_MAX)),
];

/// Normalizes an attribute identifier to Horizon 26.3 canonical form.
///
/// - Trims surrounding whitespace.
/// - Defaults bare paths without a namespace to `minecraft:<path>`.
/// - Strips Minecraft 1.21.1 legacy prefixes (`generic.`, `player.`, `zombie.`)
///   inside the `minecraft` namespace so both `minecraft:generic.max_health` and
///   `minecraft:max_health` resolve to the same entry.
pub fn normalize_attribute_id(attribute_id: &str) -> String {
    let trimmed = attribute_id.trim();
    let (ns, path) = match trimmed.split_once(':') {
        Some((ns, path)) => (ns, path),
        None => ("minecraft", trimmed),
    };
    if ns == "minecraft" {
        let stripped = path
            .strip_prefix("generic.")
            .or_else(|| path.strip_prefix("player."))
            .or_else(|| path.strip_prefix("zombie."))
            .unwrap_or(path);
        format!("minecraft:{stripped}")
    } else {
        format!("{ns}:{path}")
    }
}

/// Derives an attribute ID from a relative config file path such as
/// `attributefix/minecraft/generic.max_health.json` or `attributefix/apothic_attributes/armor_pierce.json`.
pub fn attribute_id_from_config_file(file: &str) -> Option<String> {
    let rest = file.strip_prefix("attributefix/")?;
    let (ns, filename) = rest.split_once('/')?;
    if ns.is_empty() || filename.contains('/') {
        return None;
    }
    let path = filename.strip_suffix(".json")?;
    if path.is_empty() {
        return None;
    }
    Some(normalize_attribute_id(&format!("{ns}:{path}")))
}

/// Summary of loading `config/attributefix/<namespace>/<path>.json` files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// Number of valid active range overrides loaded.
    pub applied: usize,
    /// Number of config files with `modify_range = false`.
    pub disabled: usize,
    /// Errors encountered (invalid `min >= max` or malformed JSON), skipped safely.
    pub errors: Vec<String>,
}

/// In-memory registry of active attribute range overrides.
#[derive(Clone, Debug)]
pub struct RangeRegistry {
    overrides: BTreeMap<String, RangeConfig>,
}

impl Default for RangeRegistry {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl RangeRegistry {
    /// Creates a registry populated with upstream `NEW_DEFAULT_VALUES`.
    pub fn with_defaults() -> Self {
        let mut overrides = BTreeMap::new();
        for &(id, cfg) in NEW_DEFAULT_VALUES {
            overrides.insert(id.to_owned(), cfg);
        }
        Self { overrides }
    }

    /// Returns the active [`RangeConfig`] for `attribute_id`, if any.
    pub fn get(&self, attribute_id: &str) -> Option<RangeConfig> {
        let key = normalize_attribute_id(attribute_id);
        self.overrides.get(&key).copied()
    }

    /// Returns `(min, max)` for `attribute_id` when an active override exists.
    pub fn effective_bounds(&self, attribute_id: &str) -> Option<(f64, f64)> {
        self.get(attribute_id).map(|cfg| (cfg.min, cfg.max))
    }

    /// Clamps `value` to the active override's `[min, max]` if one exists;
    /// otherwise returns `value` unchanged.
    pub fn clamp_value(&self, attribute_id: &str, value: f64) -> f64 {
        match self.get(attribute_id) {
            Some(cfg) => cfg.clamp(value),
            None => value,
        }
    }

    /// Returns a snapshot of all active range overrides keyed by canonical attribute ID.
    pub fn all_overrides(&self) -> BTreeMap<String, RangeConfig> {
        self.overrides.clone()
    }

    /// Applies one override entry.
    ///
    /// - If `cfg.modify_range` is `false`, disables any active override for `attribute_id`.
    /// - If `min >= max` or either bound is non-finite, returns [`RangeError::InvalidBounds`]
    ///   without modifying the registry (matching upstream validation).
    pub fn apply_override(
        &mut self,
        attribute_id: &str,
        cfg: RangeConfig,
    ) -> Result<(), RangeError> {
        let key = normalize_attribute_id(attribute_id);
        if !cfg.modify_range {
            self.overrides.remove(&key);
            return Ok(());
        }
        if !cfg.is_valid() {
            return Err(RangeError::InvalidBounds {
                attribute: key,
                min: cfg.min,
                max: cfg.max,
            });
        }
        self.overrides.insert(key, cfg);
        Ok(())
    }

    /// Parses and applies a JSON config text for `attribute_id`.
    pub fn apply_json_str(&mut self, attribute_id: &str, text: &str) -> Result<bool, RangeError> {
        let key = normalize_attribute_id(attribute_id);
        let cfg = RangeConfig::from_json_str(text).map_err(|message| RangeError::ParseError {
            attribute: key.clone(),
            message,
        })?;
        let active = cfg.modify_range;
        self.apply_override(&key, cfg)?;
        Ok(active)
    }

    /// Scans `config/attributefix/<namespace>/<path>.json` via Horizon's [`ConfigFiles`] service
    /// and applies every valid override on top of `NEW_DEFAULT_VALUES`.
    pub fn reload_from_config_files(&mut self, files: &dyn ConfigFiles) -> LoadReport {
        let mut next = Self::with_defaults();
        let mut report = LoadReport::default();

        let Ok(root) = ConfigPath::new("attributefix") else {
            return report;
        };
        let namespaces = match list_all_entries(files, &root) {
            Ok(entries) => entries,
            Err(ConfigFileError::NotFound | ConfigFileError::NotAFolder) => {
                *self = next;
                return report;
            }
            Err(err) => {
                report.errors.push(format!("failed to list config/attributefix: {err}"));
                return report;
            }
        };

        for ns_entry in namespaces {
            if ns_entry.stat.kind != ConfigEntryKind::Folder {
                continue;
            }
            let ns_dir_str = format!("attributefix/{}", ns_entry.name);
            let Ok(ns_dir) = ConfigPath::new(&ns_dir_str) else {
                continue;
            };
            let entries = match list_all_entries(files, &ns_dir) {
                Ok(entries) => entries,
                Err(err) => {
                    report
                        .errors
                        .push(format!("failed to list {ns_dir_str}: {err}"));
                    continue;
                }
            };

            for file_entry in entries {
                if file_entry.stat.kind != ConfigEntryKind::File {
                    continue;
                }
                let Some(attr_path) = file_entry.name.strip_suffix(".json") else {
                    continue;
                };
                if attr_path.is_empty() {
                    continue;
                }
                let rel_path_str = format!("{ns_dir_str}/{}", file_entry.name);
                let Ok(rel_path) = ConfigPath::new(&rel_path_str) else {
                    continue;
                };
                let bytes = match files.read(&rel_path) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        report
                            .errors
                            .push(format!("failed to read {rel_path_str}: {err}"));
                        continue;
                    }
                };
                let text = match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(err) => {
                        report
                            .errors
                            .push(format!("non-UTF-8 config {rel_path_str}: {err}"));
                        continue;
                    }
                };
                let attr_id = format!("{}:{attr_path}", ns_entry.name);
                match next.apply_json_str(&attr_id, &text) {
                    Ok(true) => report.applied += 1,
                    Ok(false) => report.disabled += 1,
                    Err(err) => report.errors.push(err.to_string()),
                }
            }
        }

        *self = next;
        report
    }
}

fn list_all_entries(
    files: &dyn ConfigFiles,
    folder: &ConfigPath,
) -> Result<Vec<mod_api::ConfigEntry>, ConfigFileError> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = files.list(folder, cursor.as_deref(), 256)?;
        if page.is_empty() {
            break;
        }
        cursor = page.last().map(|e| e.name.clone());
        all.extend(page);
    }
    Ok(all)
}
