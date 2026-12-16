//! Structure, teleport, experience, piglin behavior, and live trading event hooks.
//!
//! Mirrors `com.almostreliable.morejs.features.{structure,teleport,misc}.*`.

use crate::util::normalize_id;
use crate::villager::{SingleUpdateOfferEvent, StartTradingEvent, UpdateOfferEvent};
use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

// ---------------------------------------------------------------------------
// Structure events (`features.structure.*`)
// ---------------------------------------------------------------------------

/// Single block entry inside a structure template palette (`StructureBlockInfoModification`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureBlockInfo {
    pub pos: [i32; 3],
    pub block_id: String,
    pub properties: BTreeMap<String, String>,
}

impl StructureBlockInfo {
    pub fn new(pos: [i32; 3], block_id: &str) -> Self {
        Self {
            pos,
            block_id: normalize_id(block_id),
            properties: BTreeMap::new(),
        }
    }
}

/// Wrapper over a structure palette (`PaletteWrapper`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaletteWrapper {
    pub blocks: Vec<StructureBlockInfo>,
}

impl PaletteWrapper {
    pub fn replace_block(&mut self, from: &str, to: &str) -> usize {
        let from_norm = normalize_id(from);
        let to_norm = normalize_id(to);
        let mut changed = 0;
        for block in &mut self.blocks {
            if block.block_id == from_norm {
                block.block_id = to_norm.clone();
                changed += 1;
            }
        }
        changed
    }

    pub fn remove_block(&mut self, target: &str) -> usize {
        let target_norm = normalize_id(target);
        let before = self.blocks.len();
        self.blocks.retain(|b| b.block_id != target_norm);
        before - self.blocks.len()
    }
}

/// Entity entry inside a structure template (`EntityInfoWrapper`).
#[derive(Debug, Clone, PartialEq)]
pub struct EntityInfoWrapper {
    pub pos: [f64; 3],
    pub block_pos: [i32; 3],
    pub entity_id: String,
}

impl EntityInfoWrapper {
    pub fn new(pos: [f64; 3], block_pos: [i32; 3], entity_id: &str) -> Self {
        Self {
            pos,
            block_pos,
            entity_id: normalize_id(entity_id),
        }
    }
}

/// Fired when a structure template is loaded (`StructureLoadEventJS`).
#[derive(Debug, Clone, PartialEq)]
pub struct StructureLoadEvent {
    pub structure_id: String,
    pub palette: PaletteWrapper,
    pub entities: Vec<EntityInfoWrapper>,
}

impl StructureLoadEvent {
    pub fn new(structure_id: &str) -> Self {
        Self {
            structure_id: normalize_id(structure_id),
            palette: PaletteWrapper::default(),
            entities: Vec::new(),
        }
    }

    pub fn remove_entities(&mut self, entity_id: &str) -> usize {
        let norm = normalize_id(entity_id);
        let before = self.entities.len();
        self.entities.retain(|e| e.entity_id != norm);
        before - self.entities.len()
    }
}

/// Fired after a structure is placed in a world (`StructureAfterPlaceEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureAfterPlaceEvent {
    pub structure_id: String,
    pub dimension: String,
    pub origin: [i32; 3],
    pub bounding_min: [i32; 3],
    pub bounding_max: [i32; 3],
}

// ---------------------------------------------------------------------------
// Teleport events (`features.teleport.*`)
// ---------------------------------------------------------------------------

/// Cause of an entity teleportation (`TeleportType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TeleportType {
    EnderPearl,
    ChorusFruit,
    Command,
    SpreadPlayers,
    Shulker,
    Enderman,
    Unknown,
}

/// Fired when an entity attempts to teleport (`EntityTeleportsEventJS`).
#[derive(Debug, Clone, PartialEq)]
pub struct EntityTeleportsEvent {
    pub entity_id: String,
    pub teleport_type: TeleportType,
    pub origin: [f64; 3],
    pub target: [f64; 3],
    pub cancelled: bool,
}

impl EntityTeleportsEvent {
    pub fn new(
        entity_id: &str,
        teleport_type: TeleportType,
        origin: [f64; 3],
        target: [f64; 3],
    ) -> Self {
        Self {
            entity_id: normalize_id(entity_id),
            teleport_type,
            origin,
            target,
            cancelled: false,
        }
    }

    pub fn set_target(&mut self, x: f64, y: f64, z: f64) {
        self.target = [x, y, z];
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }
}

// ---------------------------------------------------------------------------
// Misc events (`features.misc.*`)
// ---------------------------------------------------------------------------

/// Fired when a player's experience points or levels change (`ExperiencePlayerEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExperiencePlayerEvent {
    pub player_id: String,
    pub amount: i32,
    pub is_level_change: bool,
    pub cancelled: bool,
}

impl ExperiencePlayerEvent {
    pub fn new(player_id: impl Into<String>, amount: i32, is_level_change: bool) -> Self {
        Self {
            player_id: player_id.into(),
            amount,
            is_level_change,
            cancelled: false,
        }
    }
}

/// Piglin reaction toward a player (`PiglinPlayerBehaviorEventJS$PiglinBehavior`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PiglinBehavior {
    Attack,
    Ignore,
    Admire,
    Barter,
}

/// Fired when a piglin evaluates its behavior toward a player (`PiglinPlayerBehaviorEventJS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiglinPlayerBehaviorEvent {
    pub player_id: String,
    pub piglin_id: String,
    pub default_behavior: PiglinBehavior,
    pub behavior: PiglinBehavior,
}

impl PiglinPlayerBehaviorEvent {
    pub fn new(
        player_id: impl Into<String>,
        piglin_id: impl Into<String>,
        default_behavior: PiglinBehavior,
    ) -> Self {
        Self {
            player_id: player_id.into(),
            piglin_id: piglin_id.into(),
            default_behavior,
            behavior: default_behavior,
        }
    }
}

// ---------------------------------------------------------------------------
// Central event bus (`MoreJSEventBus`)
// ---------------------------------------------------------------------------

type StructureLoadHook = Box<dyn Fn(&mut StructureLoadEvent) + Send + Sync>;
type StructureAfterPlaceHook = Box<dyn Fn(&StructureAfterPlaceEvent) + Send + Sync>;
type EntityTeleportHook = Box<dyn Fn(&mut EntityTeleportsEvent) + Send + Sync>;
type ExperienceHook = Box<dyn Fn(&mut ExperiencePlayerEvent) + Send + Sync>;
type PiglinBehaviorHook = Box<dyn Fn(&mut PiglinPlayerBehaviorEvent) + Send + Sync>;
type StartTradingHook = Box<dyn Fn(&mut StartTradingEvent) + Send + Sync>;
type UpdateOfferHook = Box<dyn Fn(&mut UpdateOfferEvent) + Send + Sync>;
type SingleUpdateOfferHook = Box<dyn Fn(&mut SingleUpdateOfferEvent) + Send + Sync>;

#[derive(Default)]
pub struct MoreJSEventBus {
    structure_load: Vec<StructureLoadHook>,
    structure_after_place: Vec<StructureAfterPlaceHook>,
    entity_teleport: Vec<EntityTeleportHook>,
    experience_change: Vec<ExperienceHook>,
    piglin_behavior: Vec<PiglinBehaviorHook>,
    start_trading: Vec<StartTradingHook>,
    update_offer: Vec<UpdateOfferHook>,
    single_update_offer: Vec<SingleUpdateOfferHook>,
}

impl MoreJSEventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_structure_load<F>(&mut self, hook: F)
    where
        F: Fn(&mut StructureLoadEvent) + Send + Sync + 'static,
    {
        self.structure_load.push(Box::new(hook));
    }

    pub fn on_structure_after_place<F>(&mut self, hook: F)
    where
        F: Fn(&StructureAfterPlaceEvent) + Send + Sync + 'static,
    {
        self.structure_after_place.push(Box::new(hook));
    }

    pub fn on_entity_teleport<F>(&mut self, hook: F)
    where
        F: Fn(&mut EntityTeleportsEvent) + Send + Sync + 'static,
    {
        self.entity_teleport.push(Box::new(hook));
    }

    pub fn on_experience_change<F>(&mut self, hook: F)
    where
        F: Fn(&mut ExperiencePlayerEvent) + Send + Sync + 'static,
    {
        self.experience_change.push(Box::new(hook));
    }

    pub fn on_piglin_behavior<F>(&mut self, hook: F)
    where
        F: Fn(&mut PiglinPlayerBehaviorEvent) + Send + Sync + 'static,
    {
        self.piglin_behavior.push(Box::new(hook));
    }

    pub fn on_start_trading<F>(&mut self, hook: F)
    where
        F: Fn(&mut StartTradingEvent) + Send + Sync + 'static,
    {
        self.start_trading.push(Box::new(hook));
    }

    pub fn on_update_offer<F>(&mut self, hook: F)
    where
        F: Fn(&mut UpdateOfferEvent) + Send + Sync + 'static,
    {
        self.update_offer.push(Box::new(hook));
    }

    pub fn on_single_update_offer<F>(&mut self, hook: F)
    where
        F: Fn(&mut SingleUpdateOfferEvent) + Send + Sync + 'static,
    {
        self.single_update_offer.push(Box::new(hook));
    }

    pub fn dispatch_structure_load(&self, event: &mut StructureLoadEvent) {
        for hook in &self.structure_load {
            hook(event);
        }
    }

    pub fn dispatch_structure_after_place(&self, event: &StructureAfterPlaceEvent) {
        for hook in &self.structure_after_place {
            hook(event);
        }
    }

    pub fn dispatch_entity_teleport(&self, event: &mut EntityTeleportsEvent) -> bool {
        for hook in &self.entity_teleport {
            hook(event);
            if event.cancelled {
                return false;
            }
        }
        !event.cancelled
    }

    pub fn dispatch_experience_change(&self, event: &mut ExperiencePlayerEvent) -> bool {
        for hook in &self.experience_change {
            hook(event);
            if event.cancelled {
                return false;
            }
        }
        !event.cancelled
    }

    pub fn dispatch_piglin_behavior(&self, event: &mut PiglinPlayerBehaviorEvent) -> PiglinBehavior {
        for hook in &self.piglin_behavior {
            hook(event);
        }
        event.behavior
    }

    pub fn dispatch_start_trading(&self, event: &mut StartTradingEvent) -> bool {
        for hook in &self.start_trading {
            hook(event);
            if event.cancelled {
                return false;
            }
        }
        !event.cancelled
    }

    pub fn dispatch_update_offer(&self, event: &mut UpdateOfferEvent) {
        for hook in &self.update_offer {
            hook(event);
        }
    }

    pub fn dispatch_single_update_offer(&self, event: &mut SingleUpdateOfferEvent) -> bool {
        for hook in &self.single_update_offer {
            hook(event);
            if event.cancelled {
                return false;
            }
        }
        !event.cancelled
    }

    pub fn clear(&mut self) {
        self.structure_load.clear();
        self.structure_after_place.clear();
        self.entity_teleport.clear();
        self.experience_change.clear();
        self.piglin_behavior.clear();
        self.start_trading.clear();
        self.update_offer.clear();
        self.single_update_offer.clear();
    }
}

static EVENT_BUS: LazyLock<RwLock<MoreJSEventBus>> =
    LazyLock::new(|| RwLock::new(MoreJSEventBus::new()));

pub fn with_event_bus<R>(f: impl FnOnce(&MoreJSEventBus) -> R) -> R {
    let guard = EVENT_BUS.read().unwrap_or_else(|p| p.into_inner());
    f(&guard)
}

pub fn with_event_bus_mut<R>(f: impl FnOnce(&mut MoreJSEventBus) -> R) -> R {
    let mut guard = EVENT_BUS.write().unwrap_or_else(|p| p.into_inner());
    f(&mut guard)
}

pub fn reset_event_bus() {
    with_event_bus_mut(MoreJSEventBus::clear);
}
