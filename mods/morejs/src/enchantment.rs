//! Enchantment table state, events, and rule registry.
//!
//! Mirrors `com.almostreliable.morejs.features.enchantment.*`.

use crate::util::normalize_id;
use std::sync::{LazyLock, RwLock};

/// Single enchantment + level entry (`EnchantmentData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantmentData {
    pub enchantment_id: String,
    pub level: i32,
}

impl EnchantmentData {
    pub fn new(enchantment_id: &str, level: i32) -> Self {
        Self {
            enchantment_id: normalize_id(enchantment_id),
            level: level.max(1),
        }
    }
}

/// Per-slot state in an enchantment table (`EnchantmentState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantmentState {
    pub slot_index: usize,
    pub required_level: i32,
    pub clue: Option<EnchantmentData>,
    pub enchantments: Vec<EnchantmentData>,
    pub max_enchantments: Option<usize>,
}

impl EnchantmentState {
    pub fn new(slot_index: usize, required_level: i32) -> Self {
        Self {
            slot_index,
            required_level: required_level.max(0),
            clue: None,
            enchantments: Vec::new(),
            max_enchantments: None,
        }
    }

    pub fn add_enchantment(&mut self, enchantment_id: &str, level: i32) {
        if let Some(cap) = self.max_enchantments
            && self.enchantments.len() >= cap
        {
            return;
        }
        let data = EnchantmentData::new(enchantment_id, level);
        if self.clue.is_none() {
            self.clue = Some(data.clone());
        }
        self.enchantments.push(data);
    }

    pub fn remove_enchantment(&mut self, enchantment_id: &str) {
        let norm = normalize_id(enchantment_id);
        self.enchantments.retain(|e| e.enchantment_id != norm);
        if self
            .clue
            .as_ref()
            .is_some_and(|c| c.enchantment_id == norm)
        {
            self.clue = self.enchantments.first().cloned();
        }
    }

    pub fn clear_enchantments(&mut self) {
        self.enchantments.clear();
        self.clue = None;
    }

    pub fn has_enchantment(&self, enchantment_id: &str) -> bool {
        let norm = normalize_id(enchantment_id);
        self.enchantments.iter().any(|e| e.enchantment_id == norm)
    }
}

/// Full 3-slot enchantment table menu state (`EnchantmentMenuState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantmentMenuState {
    pub item_id: String,
    pub enchantability: i32,
    pub power: i32,
    pub slots: [EnchantmentState; 3],
}

impl EnchantmentMenuState {
    pub fn new(item_id: &str, enchantability: i32, power: i32) -> Self {
        Self {
            item_id: normalize_id(item_id),
            enchantability,
            power: power.max(0),
            slots: [
                EnchantmentState::new(0, 1),
                EnchantmentState::new(1, 10),
                EnchantmentState::new(2, 30),
            ],
        }
    }

    pub fn slot(&self, index: usize) -> Option<&EnchantmentState> {
        self.slots.get(index)
    }

    pub fn slot_mut(&mut self, index: usize) -> Option<&mut EnchantmentState> {
        self.slots.get_mut(index)
    }
}

/// Event checking whether an item is enchantable (`IsEnchantableEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsEnchantableEvent {
    pub item_id: String,
    pub default_enchantable: bool,
    pub override_result: Option<bool>,
}

impl IsEnchantableEvent {
    pub fn new(item_id: &str, default_enchantable: bool) -> Self {
        Self {
            item_id: normalize_id(item_id),
            default_enchantable,
            override_result: None,
        }
    }

    pub fn is_enchantable(&self) -> bool {
        self.override_result.unwrap_or(self.default_enchantable)
    }
}

/// Event fired when an enchantment table computes offers (`EnchantmentTableServerEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantmentTableServerEvent {
    pub player_id: String,
    pub menu: EnchantmentMenuState,
}

/// Event fired when building client tooltips for a slot (`EnchantmentTableTooltipEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnchantmentTableTooltipEvent {
    pub item_id: String,
    pub slot_index: usize,
    pub lines: Vec<String>,
}

/// Event fired when a player confirms an enchantment (`PlayerEnchantEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerEnchantEvent {
    pub player_id: String,
    pub item_id: String,
    pub slot_index: usize,
    pub cost_levels: i32,
    pub enchantments: Vec<EnchantmentData>,
    pub cancelled: bool,
}

type IsEnchantableHook = Box<dyn Fn(&mut IsEnchantableEvent) + Send + Sync>;
type TableServerHook = Box<dyn Fn(&mut EnchantmentTableServerEvent) + Send + Sync>;
type TooltipHook = Box<dyn Fn(&mut EnchantmentTableTooltipEvent) + Send + Sync>;
type PlayerEnchantHook = Box<dyn Fn(&mut PlayerEnchantEvent) + Send + Sync>;

/// Runtime registry for MoreJS enchantment table callbacks.
#[derive(Default)]
pub struct EnchantmentRegistry {
    is_enchantable_hooks: Vec<IsEnchantableHook>,
    table_server_hooks: Vec<TableServerHook>,
    tooltip_hooks: Vec<TooltipHook>,
    player_enchant_hooks: Vec<PlayerEnchantHook>,
}

impl EnchantmentRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_is_enchantable<F>(&mut self, hook: F)
    where
        F: Fn(&mut IsEnchantableEvent) + Send + Sync + 'static,
    {
        self.is_enchantable_hooks.push(Box::new(hook));
    }

    pub fn on_table_changed<F>(&mut self, hook: F)
    where
        F: Fn(&mut EnchantmentTableServerEvent) + Send + Sync + 'static,
    {
        self.table_server_hooks.push(Box::new(hook));
    }

    pub fn on_tooltip<F>(&mut self, hook: F)
    where
        F: Fn(&mut EnchantmentTableTooltipEvent) + Send + Sync + 'static,
    {
        self.tooltip_hooks.push(Box::new(hook));
    }

    pub fn on_player_enchant<F>(&mut self, hook: F)
    where
        F: Fn(&mut PlayerEnchantEvent) + Send + Sync + 'static,
    {
        self.player_enchant_hooks.push(Box::new(hook));
    }

    pub fn dispatch_is_enchantable(&self, event: &mut IsEnchantableEvent) -> bool {
        for hook in &self.is_enchantable_hooks {
            hook(event);
        }
        event.is_enchantable()
    }

    pub fn dispatch_table_changed(&self, event: &mut EnchantmentTableServerEvent) {
        for hook in &self.table_server_hooks {
            hook(event);
        }
    }

    pub fn dispatch_tooltip(&self, event: &mut EnchantmentTableTooltipEvent) {
        for hook in &self.tooltip_hooks {
            hook(event);
        }
    }

    pub fn dispatch_player_enchant(&self, event: &mut PlayerEnchantEvent) -> bool {
        for hook in &self.player_enchant_hooks {
            hook(event);
            if event.cancelled {
                return false;
            }
        }
        !event.cancelled
    }

    pub fn clear(&mut self) {
        self.is_enchantable_hooks.clear();
        self.table_server_hooks.clear();
        self.tooltip_hooks.clear();
        self.player_enchant_hooks.clear();
    }
}

static ENCHANTMENT_REGISTRY: LazyLock<RwLock<EnchantmentRegistry>> =
    LazyLock::new(|| RwLock::new(EnchantmentRegistry::new()));

pub fn with_enchantment_registry<R>(f: impl FnOnce(&EnchantmentRegistry) -> R) -> R {
    let guard = ENCHANTMENT_REGISTRY
        .read()
        .unwrap_or_else(|p| p.into_inner());
    f(&guard)
}

pub fn with_enchantment_registry_mut<R>(f: impl FnOnce(&mut EnchantmentRegistry) -> R) -> R {
    let mut guard = ENCHANTMENT_REGISTRY
        .write()
        .unwrap_or_else(|p| p.into_inner());
    f(&mut guard)
}

pub fn reset_enchantment_registry() {
    with_enchantment_registry_mut(EnchantmentRegistry::clear);
}
