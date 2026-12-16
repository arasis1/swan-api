//! Configuration model and phase-safe loader for `morejs`.

use mod_api::{ConfigPath, Host};
use std::sync::{LazyLock, RwLock};

/// Runtime configuration for MoreJS features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoreJSConfig {
    pub debug_logging: bool,
    pub disable_vanilla_villager_trades: bool,
    pub disable_modded_villager_trades: bool,
    pub disable_vanilla_wanderer_trades: bool,
    pub disable_modded_wanderer_trades: bool,
    pub enable_potion_brewing_events: bool,
    pub enable_enchantment_table_events: bool,
    pub enable_structure_events: bool,
    pub enable_teleport_events: bool,
    pub enable_experience_events: bool,
    pub enable_piglin_events: bool,
}

impl Default for MoreJSConfig {
    fn default() -> Self {
        Self {
            debug_logging: false,
            disable_vanilla_villager_trades: false,
            disable_modded_villager_trades: false,
            disable_vanilla_wanderer_trades: false,
            disable_modded_wanderer_trades: false,
            enable_potion_brewing_events: true,
            enable_enchantment_table_events: true,
            enable_structure_events: true,
            enable_teleport_events: true,
            enable_experience_events: true,
            enable_piglin_events: true,
        }
    }
}

impl MoreJSConfig {
    /// Parses a simple TOML / key=value config string into `MoreJSConfig`.
    pub fn parse_toml(input: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in input.lines() {
            let line = raw_line
                .split('#')
                .next()
                .unwrap_or("")
                .trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim().trim_matches('"').to_ascii_lowercase();
            let Some(flag) = parse_bool(&val) else {
                continue;
            };
            match key.as_str() {
                "debug" | "debug_logging" | "debuglogging" => cfg.debug_logging = flag,
                "disable_vanilla_villager_trades" => cfg.disable_vanilla_villager_trades = flag,
                "disable_modded_villager_trades" => cfg.disable_modded_villager_trades = flag,
                "disable_vanilla_wanderer_trades" => cfg.disable_vanilla_wanderer_trades = flag,
                "disable_modded_wanderer_trades" => cfg.disable_modded_wanderer_trades = flag,
                "enable_potion_brewing_events" => cfg.enable_potion_brewing_events = flag,
                "enable_enchantment_table_events" => cfg.enable_enchantment_table_events = flag,
                "enable_structure_events" => cfg.enable_structure_events = flag,
                "enable_teleport_events" => cfg.enable_teleport_events = flag,
                "enable_experience_events" => cfg.enable_experience_events = flag,
                "enable_piglin_events" => cfg.enable_piglin_events = flag,
                _ => {}
            }
        }
        cfg
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

static CONFIG: LazyLock<RwLock<MoreJSConfig>> = LazyLock::new(|| RwLock::new(MoreJSConfig::default()));

/// Returns a snapshot of the active MoreJS configuration.
pub fn current_config() -> MoreJSConfig {
    CONFIG.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Replaces the active MoreJS configuration.
pub fn set_config(cfg: MoreJSConfig) {
    *CONFIG.write().unwrap_or_else(|p| p.into_inner()) = cfg;
}

/// Resets the active MoreJS configuration to defaults.
pub fn reset_config() {
    set_config(MoreJSConfig::default());
}

/// Loads `config/morejs-common.toml` or `config/morejs.toml` from the host.
///
/// Phase safety: MUST only be called in `ModPhase::World` (e.g. `server_started`),
/// never in `tags_updated` or `config_loading`.
pub fn load_from_host(host: &dyn Host) {
    let files = host.config_files();
    for candidate in ["morejs-common.toml", "morejs.toml", "morejs/config.toml"] {
        let Ok(path) = ConfigPath::new(candidate) else {
            continue;
        };
        let Ok(bytes) = files.read(&path) else {
            continue;
        };
        if let Ok(text) = std::str::from_utf8(&bytes) {
            set_config(MoreJSConfig::parse_toml(text));
            return;
        }
    }
    reset_config();
}
