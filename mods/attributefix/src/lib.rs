//! Horizon 26.3 port of `attributefix` (21.1.3).
//!
//! Extends maximum attribute ranges via Horizon's `Registrar::widen_attribute_bounds`
//! and loads per-attribute JSON range overrides from `config/attributefix/<namespace>/<path>.json`.

pub mod config;
pub mod ids;

pub use config::{
    DEFAULT_MAX, LoadReport, NEW_DEFAULT_VALUES, RangeConfig, RangeError, RangeRegistry,
    attribute_id_from_config_file, normalize_attribute_id,
};

use mod_api::{
    Config as ModConfig, ConfigFiles, ConfigKind, ConfigLoadingEvent, ConfigReloadingEvent, Hooks,
    HostSide, RegisterConfigsEvent, Registrar, RegistrationContext, ServerHost, ServerStartedEvent,
};
use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

static REGISTRY: OnceLock<RwLock<RangeRegistry>> = OnceLock::new();

fn registry_lock() -> &'static RwLock<RangeRegistry> {
    REGISTRY.get_or_init(|| RwLock::new(RangeRegistry::with_defaults()))
}

/// Returns the active [`RangeConfig`] for `attribute_id` (accepting both 26.3
/// `minecraft:max_health` and legacy 1.21.1 `minecraft:generic.max_health`).
pub fn get_range(attribute_id: &str) -> Option<RangeConfig> {
    registry_lock()
        .read()
        .ok()
        .and_then(|reg| reg.get(attribute_id))
}

/// Returns the effective `(min, max)` bounds for `attribute_id`, if overridden.
pub fn effective_bounds(attribute_id: &str) -> Option<(f64, f64)> {
    registry_lock()
        .read()
        .ok()
        .and_then(|reg| reg.effective_bounds(attribute_id))
}

/// Clamps `value` to the active override's `[min, max]` if `attribute_id` is overridden;
/// otherwise returns `value` unchanged.
pub fn clamp_value(attribute_id: &str, value: f64) -> f64 {
    registry_lock()
        .read()
        .map(|reg| reg.clamp_value(attribute_id, value))
        .unwrap_or(value)
}

/// Returns a snapshot of all currently active attribute range overrides.
pub fn all_overrides() -> BTreeMap<String, RangeConfig> {
    registry_lock()
        .read()
        .map(|reg| reg.all_overrides())
        .unwrap_or_default()
}

/// Programmatically registers or updates a range override for `attribute_id`.
pub fn register_override(attribute_id: &str, cfg: RangeConfig) -> Result<(), RangeError> {
    if let Ok(mut reg) = registry_lock().write() {
        reg.apply_override(attribute_id, cfg)
    } else {
        Ok(())
    }
}

/// Resets the global range registry back to upstream `NEW_DEFAULT_VALUES`.
pub fn reset_to_defaults() {
    if let Ok(mut reg) = registry_lock().write() {
        *reg = RangeRegistry::with_defaults();
    }
}

/// Reloads all `config/attributefix/<namespace>/<path>.json` files from `files`.
pub fn reload_from_config_files(files: &dyn ConfigFiles) -> LoadReport {
    match registry_lock().write() {
        Ok(mut reg) => reg.reload_from_config_files(files),
        Err(_) => LoadReport::default(),
    }
}

fn apply_single_config_event(file: &str, text: &str) {
    let Some(attr_id) = attribute_id_from_config_file(file) else {
        return;
    };
    if let Ok(mut reg) = registry_lock().write() {
        if let Err(err) = reg.apply_json_str(&attr_id, text) {
            eprintln!("[attributefix] {err}");
        }
    }
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        // Widen the five upstream NEW_DEFAULT_VALUES in Horizon's attribute catalog on both sides.
        for &(id, cfg) in NEW_DEFAULT_VALUES {
            if cfg.modify_range && cfg.is_valid() {
                let _ = registrar.widen_attribute_bounds(id, cfg.min, cfg.max);
            }
        }
    }

    fn register_configs(&self, _host: HostSide<'_>, event: &mut RegisterConfigsEvent<'_>) {
        for &(id, cfg) in NEW_DEFAULT_VALUES {
            let Some((ns, path)) = id.split_once(':') else {
                continue;
            };
            let rel_path = format!("{}/{ns}/{path}.json", ids::MOD_ID);
            let default_json = cfg.to_prickle_json();
            event.configs.push(
                ModConfig::new(ids::MOD_ID, ConfigKind::Common, &default_json).file(&rel_path),
            );
        }
    }

    fn config_loading(&self, _host: HostSide<'_>, event: &mut ConfigLoadingEvent<'_>) {
        if event.config.mod_id != ids::MOD_ID {
            return;
        }
        // Phase-safe: apply only the delivered config payload during ModPhase::Config;
        // disk-wide `host.config_files()` scanning happens in `server_started` (ModPhase::World).
        apply_single_config_event(&event.config.file, &event.config.text);
    }

    fn config_reloading(&self, _host: HostSide<'_>, event: &mut ConfigReloadingEvent<'_>) {
        if event.config.mod_id != ids::MOD_ID {
            return;
        }
        apply_single_config_event(&event.config.file, &event.config.text);
    }

    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut ServerStartedEvent) {
        // Refresh from disk in ModPhase::World to pick up any extra serverpack attribute JSONs.
        let report = reload_from_config_files(host.config_files());
        for err in report.errors {
            eprintln!("[attributefix] {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{ConfigEntry, ConfigEntryKind, ConfigFileError, ConfigPath, ConfigStat};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Serializes tests that touch the global `REGISTRY`.
    static TEST_GUARD: Mutex<()> = Mutex::new(());

    #[derive(Default)]
    struct MemConfigFiles {
        files: BTreeMap<String, Vec<u8>>,
    }

    impl MemConfigFiles {
        fn insert(&mut self, path: &str, content: &str) {
            self.files
                .insert(path.to_owned(), content.as_bytes().to_vec());
        }
    }

    impl ConfigFiles for MemConfigFiles {
        fn read(&self, file: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> {
            self.files
                .get(file.as_str())
                .cloned()
                .ok_or(ConfigFileError::NotFound)
        }

        fn write(&self, _file: &ConfigPath, _bytes: &[u8]) -> Result<(), ConfigFileError> {
            Ok(())
        }

        fn list(
            &self,
            folder: &ConfigPath,
            after: Option<&str>,
            limit: u32,
        ) -> Result<Vec<ConfigEntry>, ConfigFileError> {
            let prefix = format!("{}/", folder.as_str());
            let mut entries: BTreeMap<String, ConfigEntryKind> = BTreeMap::new();
            for path in self.files.keys() {
                let Some(rest) = path.strip_prefix(&prefix) else {
                    continue;
                };
                if let Some((dir, _)) = rest.split_once('/') {
                    entries.entry(dir.to_owned()).or_insert(ConfigEntryKind::Folder);
                } else {
                    entries.insert(rest.to_owned(), ConfigEntryKind::File);
                }
            }
            if entries.is_empty() {
                return Err(ConfigFileError::NotFound);
            }
            let mut out = Vec::new();
            for (name, kind) in entries {
                if let Some(cursor) = after {
                    if name.as_str() <= cursor {
                        continue;
                    }
                }
                let len = if kind == ConfigEntryKind::File {
                    self.files
                        .get(&format!("{prefix}{name}"))
                        .map_or(0, |b| b.len() as u64)
                } else {
                    0
                };
                let stat = mod_api::__private::built::ConfigStat {
                    kind,
                    len,
                    modified_millis: 0,
                };
                let entry = mod_api::__private::built::ConfigEntry {
                    name,
                    stat: ConfigStat::from(stat),
                };
                out.push(ConfigEntry::from(entry));
                if out.len() >= limit as usize {
                    break;
                }
            }
            Ok(out)
        }

        fn stat(&self, path: &ConfigPath) -> Result<Option<ConfigStat>, ConfigFileError> {
            Ok(self.files.get(path.as_str()).map(|b| {
                ConfigStat::from(mod_api::__private::built::ConfigStat {
                    kind: ConfigEntryKind::File,
                    len: b.len() as u64,
                    modified_millis: 0,
                })
            }))
        }

        fn delete(&self, _file: &ConfigPath) -> Result<(), ConfigFileError> {
            Ok(())
        }
    }

    #[test]
    fn default_caps_match_upstream_and_accept_legacy_ids() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_to_defaults();

        let expected = [
            ("minecraft:max_health", "minecraft:generic.max_health", 1.0, 1_000_000.0),
            ("minecraft:armor", "minecraft:generic.armor", 0.0, 1_000_000.0),
            ("minecraft:armor_toughness", "minecraft:generic.armor_toughness", 0.0, 1_000_000.0),
            ("minecraft:attack_damage", "minecraft:generic.attack_damage", 0.0, 1_000_000.0),
            ("minecraft:attack_knockback", "minecraft:generic.attack_knockback", 0.0, 1_000_000.0),
        ];

        for (canonical, legacy, min, max) in expected {
            assert_eq!(effective_bounds(canonical), Some((min, max)), "{canonical}");
            assert_eq!(effective_bounds(legacy), Some((min, max)), "{legacy}");
            assert_eq!(
                get_range(legacy),
                Some(RangeConfig::new(true, min, max)),
                "{legacy}"
            );
        }
        assert_eq!(all_overrides().len(), 5);
        assert_eq!(effective_bounds("minecraft:movement_speed"), None);
    }

    #[test]
    fn clamping_respects_bounds_and_handles_nan_and_unmodified() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_to_defaults();

        assert_eq!(clamp_value("minecraft:max_health", 50_000.0), 50_000.0);
        assert_eq!(clamp_value("minecraft:generic.max_health", 2_000_000.0), 1_000_000.0);
        assert_eq!(clamp_value("minecraft:max_health", -5.0), 1.0);
        assert_eq!(clamp_value("minecraft:max_health", f64::NAN), 1.0);
        // Unmodified attribute passes through unchanged.
        assert_eq!(clamp_value("minecraft:movement_speed", 42.5), 42.5);
    }

    #[test]
    fn custom_prickle_and_flat_json_overrides() {
        let mut reg = RangeRegistry::with_defaults();

        let prickle_json = r#"{
            "modify_range": { "//": "comment", "//default": true, "value": true },
            "min": { "//default": 0.0, "value": 2.5 },
            "max": { "//default": 1024.0, "value": 50000.0 }
        }"#;
        assert_eq!(
            reg.apply_json_str("apothic_attributes:armor_pierce", prickle_json),
            Ok(true)
        );
        assert_eq!(
            reg.effective_bounds("apothic_attributes:armor_pierce"),
            Some((2.5, 50_000.0))
        );

        let flat_json = r#"{ "modify_range": true, "min": -10.0, "max": 250.0 }"#;
        assert_eq!(reg.apply_json_str("minecraft:luck", flat_json), Ok(true));
        assert_eq!(reg.effective_bounds("minecraft:generic.luck"), Some((-10.0, 250.0)));

        // Disabling an existing default override removes it.
        let disable_json = r#"{ "modify_range": { "value": false }, "min": { "value": 0.0 }, "max": { "value": 30.0 } }"#;
        assert_eq!(
            reg.apply_json_str("minecraft:generic.armor", disable_json),
            Ok(false)
        );
        assert_eq!(reg.effective_bounds("minecraft:armor"), None);
    }

    #[test]
    fn invalid_min_ge_max_and_non_finite_rejected() {
        let mut reg = RangeRegistry::with_defaults();

        // Equal min and max must be rejected and preserve existing value.
        let err_eq = reg.apply_override("minecraft:max_health", RangeConfig::new(true, 10.0, 10.0));
        assert!(matches!(err_eq, Err(RangeError::InvalidBounds { .. })));
        assert_eq!(reg.effective_bounds("minecraft:max_health"), Some((1.0, 1_000_000.0)));

        // min > max must be rejected.
        let err_gt = reg.apply_override("minecraft:armor", RangeConfig::new(true, 50.0, 5.0));
        assert!(matches!(err_gt, Err(RangeError::InvalidBounds { .. })));
        assert_eq!(reg.effective_bounds("minecraft:armor"), Some((0.0, 1_000_000.0)));

        // Non-finite bounds must be rejected.
        let err_inf = reg.apply_override("minecraft:luck", RangeConfig::new(true, 0.0, f64::INFINITY));
        assert!(matches!(err_inf, Err(RangeError::InvalidBounds { .. })));
        assert_eq!(reg.effective_bounds("minecraft:luck"), None);
    }

    #[test]
    fn reload_from_config_files_walks_namespaces_and_skips_invalid() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_to_defaults();

        let mut fs = MemConfigFiles::default();
        fs.insert(
            "attributefix/minecraft/generic.max_health.json",
            r#"{"modify_range":{"value":true},"min":{"value":1.0},"max":{"value":2500000.0}}"#,
        );
        fs.insert(
            "attributefix/minecraft/generic.movement_speed.json",
            r#"{"modify_range":{"value":false},"min":{"value":0.0},"max":{"value":1024.0}}"#,
        );
        fs.insert(
            "attributefix/apothic_attributes/crit_damage.json",
            r#"{"modify_range":{"value":true},"min":{"value":1.0},"max":{"value":500.0}}"#,
        );
        fs.insert(
            "attributefix/minecraft/generic.armor.json",
            r#"{"modify_range":{"value":true},"min":{"value":100.0},"max":{"value":50.0}}"#,
        );

        let report = reload_from_config_files(&fs);
        assert_eq!(report.applied, 2);
        assert_eq!(report.disabled, 1);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("minimum can not exceed or equal"));

        assert_eq!(effective_bounds("minecraft:max_health"), Some((1.0, 2_500_000.0)));
        assert_eq!(effective_bounds("apothic_attributes:crit_damage"), Some((1.0, 500.0)));
        // Invalid armor config was skipped, keeping upstream default.
        assert_eq!(effective_bounds("minecraft:armor"), Some((0.0, 1_000_000.0)));
        assert_eq!(effective_bounds("minecraft:movement_speed"), None);
    }

    #[test]
    fn config_path_mapping_and_prickle_roundtrip() {
        assert_eq!(
            attribute_id_from_config_file("attributefix/minecraft/generic.max_health.json").as_deref(),
            Some("minecraft:max_health")
        );
        assert_eq!(
            attribute_id_from_config_file("attributefix/apothic_attributes/armor_pierce.json").as_deref(),
            Some("apothic_attributes:armor_pierce")
        );
        assert_eq!(attribute_id_from_config_file("other/minecraft/max_health.json"), None);

        let original = RangeConfig::new(true, 1.0, DEFAULT_MAX);
        let parsed = RangeConfig::from_json_str(&original.to_prickle_json()).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn hooks_config_event_and_programmatic_override_lifecycle() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_to_defaults();

        // Simulate a config_reloading / config_loading single-file update.
        apply_single_config_event(
            "attributefix/minecraft/generic.attack_damage.json",
            r#"{"modify_range":{"value":true},"min":{"value":0.0},"max":{"value":500000.0}}"#,
        );
        assert_eq!(
            effective_bounds("minecraft:attack_damage"),
            Some((0.0, 500_000.0))
        );

        // Programmatic override update and invalid rejection.
        assert!(register_override("minecraft:attack_damage", RangeConfig::new(true, 0.5, 999.0)).is_ok());
        assert_eq!(effective_bounds("minecraft:attack_damage"), Some((0.5, 999.0)));
        assert!(register_override("minecraft:attack_damage", RangeConfig::new(true, 100.0, 100.0)).is_err());
        assert_eq!(effective_bounds("minecraft:attack_damage"), Some((0.5, 999.0)));

        // Non-attributefix config file paths are ignored cleanly.
        apply_single_config_event(
            "other_mod/minecraft/max_health.json",
            r#"{"modify_range":false,"min":0.0,"max":10.0}"#,
        );
        assert_eq!(
            effective_bounds("minecraft:max_health"),
            Some((1.0, DEFAULT_MAX))
        );
    }
}

