//! Curios 9.6.1 Common, Server and Client TOML configuration.
use crate::{common, slots::ConfigSlot};
use mod_api::{Config, ConfigFile, ConfigKind};
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeepCurios {
    #[default]
    Default,
    On,
    Off,
}

impl KeepCurios {
    pub fn as_override(self) -> Option<bool> {
        match self {
            Self::Default => None,
            Self::On => Some(true),
            Self::Off => Some(false),
        }
    }

    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "ON" => Self::On,
            "OFF" => Self::Off,
            _ => Self::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonCorner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ButtonCorner {
    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "TOP_RIGHT" => Self::TopRight,
            "BOTTOM_LEFT" => Self::BottomLeft,
            "BOTTOM_RIGHT" => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommonConfig {
    pub slots: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    pub keep_curios: KeepCurios,
    pub minimum_columns: usize,
    pub max_slots_per_page: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            keep_curios: KeepCurios::Default,
            minimum_columns: 1,
            max_slots_per_page: 48,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientConfig {
    pub render_curios: bool,
    pub enable_button: bool,
    pub button_x_offset: i32,
    pub button_y_offset: i32,
    pub creative_button_x_offset: i32,
    pub creative_button_y_offset: i32,
    pub button_corner: ButtonCorner,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            render_curios: true,
            enable_button: true,
            button_x_offset: 0,
            button_y_offset: 0,
            creative_button_x_offset: 0,
            creative_button_y_offset: 0,
            button_corner: ButtonCorner::TopLeft,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigUpdate {
    None,
    Common,
    Server,
    Client,
}

static COMMON: RwLock<CommonConfig> = RwLock::new(CommonConfig { slots: Vec::new() });
static SERVER: RwLock<ServerConfig> = RwLock::new(ServerConfig {
    keep_curios: KeepCurios::Default,
    minimum_columns: 1,
    max_slots_per_page: 48,
});
static CLIENT: RwLock<ClientConfig> = RwLock::new(ClientConfig {
    render_curios: true,
    enable_button: true,
    button_x_offset: 0,
    button_y_offset: 0,
    creative_button_x_offset: 0,
    creative_button_y_offset: 0,
    button_corner: ButtonCorner::TopLeft,
});

pub fn registrations() -> [Config; 3] {
    [
        Config::new("curios", ConfigKind::Common, "slots = []\n"),
        Config::new(
            "curios",
            ConfigKind::Server,
            "keepCurios = \"DEFAULT\"\n\n[menu]\nminimumColumns = 1\nmaxSlotsPerPage = 48\n",
        ),
        Config::new(
            "curios",
            ConfigKind::Client,
            "[client]\nrenderCurios = true\nenableButton = true\nbuttonXOffset = 0\nbuttonYOffset = 0\ncreativeButtonXOffset = 0\ncreativeButtonYOffset = 0\nbuttonCorner = \"TOP_LEFT\"\n",
        ),
    ]
}

pub fn parse_common(text: &str) -> Result<CommonConfig, toml::de::Error> {
    let table = text.parse::<toml::Table>()?;
    let slots = table
        .get("slots")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok(CommonConfig { slots })
}

pub fn parse_server(text: &str) -> Result<ServerConfig, toml::de::Error> {
    let table = text.parse::<toml::Table>()?;
    let mut cfg = ServerConfig::default();
    if let Some(s) = table.get("keepCurios").and_then(|v| v.as_str()) {
        cfg.keep_curios = KeepCurios::parse(s);
    }
    if let Some(menu) = table.get("menu").and_then(|v| v.as_table()) {
        if let Some(n) = menu.get("minimumColumns").and_then(|v| v.as_integer()) {
            cfg.minimum_columns = n.clamp(1, 8) as usize;
        }
        if let Some(n) = menu.get("maxSlotsPerPage").and_then(|v| v.as_integer()) {
            cfg.max_slots_per_page = n.clamp(1, 48) as usize;
        }
    }
    Ok(cfg)
}

pub fn parse_client(text: &str) -> Result<ClientConfig, toml::de::Error> {
    let table = text.parse::<toml::Table>()?;
    let mut cfg = ClientConfig::default();
    if let Some(client) = table.get("client").and_then(|v| v.as_table()) {
        if let Some(b) = client.get("renderCurios").and_then(|v| v.as_bool()) {
            cfg.render_curios = b;
        }
        if let Some(b) = client.get("enableButton").and_then(|v| v.as_bool()) {
            cfg.enable_button = b;
        }
        if let Some(n) = client.get("buttonXOffset").and_then(|v| v.as_integer()) {
            cfg.button_x_offset = n.clamp(-100, 100) as i32;
        }
        if let Some(n) = client.get("buttonYOffset").and_then(|v| v.as_integer()) {
            cfg.button_y_offset = n.clamp(-100, 100) as i32;
        }
        if let Some(n) = client.get("creativeButtonXOffset").and_then(|v| v.as_integer()) {
            cfg.creative_button_x_offset = n.clamp(-100, 100) as i32;
        }
        if let Some(n) = client.get("creativeButtonYOffset").and_then(|v| v.as_integer()) {
            cfg.creative_button_y_offset = n.clamp(-100, 100) as i32;
        }
        if let Some(s) = client.get("buttonCorner").and_then(|v| v.as_str()) {
            cfg.button_corner = ButtonCorner::parse(s);
        }
    }
    Ok(cfg)
}

pub fn load(file: &ConfigFile) -> ConfigUpdate {
    if file.mod_id != "curios" {
        return ConfigUpdate::None;
    }
    match (&file.kind, file.file.as_str()) {
        (ConfigKind::Common, "curios-common.toml") => match parse_common(&file.text) {
            Ok(parsed) => {
                *COMMON.write().unwrap() = parsed;
                ConfigUpdate::Common
            }
            Err(err) => {
                eprintln!("[curios] {}: {err}", file.file);
                ConfigUpdate::None
            }
        },
        (ConfigKind::Server, "curios-server.toml") => match parse_server(&file.text) {
            Ok(parsed) => {
                *SERVER.write().unwrap() = parsed;
                ConfigUpdate::Server
            }
            Err(err) => {
                eprintln!("[curios] {}: {err}", file.file);
                ConfigUpdate::None
            }
        },
        (ConfigKind::Client, "curios-client.toml") => match parse_client(&file.text) {
            Ok(parsed) => {
                *CLIENT.write().unwrap() = parsed;
                ConfigUpdate::Client
            }
            Err(err) => {
                eprintln!("[curios] {}: {err}", file.file);
                ConfigUpdate::None
            }
        },
        _ => ConfigUpdate::None,
    }
}

pub fn unload(file: &ConfigFile) -> ConfigUpdate {
    if file.mod_id != "curios" {
        return ConfigUpdate::None;
    }
    match (&file.kind, file.file.as_str()) {
        (ConfigKind::Common, "curios-common.toml") => {
            *COMMON.write().unwrap() = CommonConfig::default();
            ConfigUpdate::Common
        }
        (ConfigKind::Server, "curios-server.toml") => {
            *SERVER.write().unwrap() = ServerConfig::default();
            ConfigUpdate::Server
        }
        (ConfigKind::Client, "curios-client.toml") => {
            *CLIENT.write().unwrap() = ClientConfig::default();
            ConfigUpdate::Client
        }
        _ => ConfigUpdate::None,
    }
}

pub fn common() -> CommonConfig {
    COMMON.read().unwrap().clone()
}

pub fn common_slots() -> Result<Vec<ConfigSlot>, String> {
    let raw = COMMON.read().unwrap();
    let mut out = Vec::with_capacity(raw.slots.len());
    for line in &raw.slots {
        out.push(common::entry(line)?);
    }
    Ok(out)
}

pub fn server() -> ServerConfig {
    *SERVER.read().unwrap()
}

pub fn client() -> ClientConfig {
    *CLIENT.read().unwrap()
}
