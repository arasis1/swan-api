//! KubeJS plugin bindings and `MoreJSEvents.*` server event registrations.

use crate::events::{PiglinBehavior, TeleportType};
use crate::villager::{TradeType, WandererTradeTier};
use kubejs::bindings::{NativeClass, Plugin};
use kubejs::recipes::calls::Chain;
use kubejs::server_events::{Event, Program};
use std::sync::Arc;

/// Marker binding exposed to KubeJS scripts under `MoreJSBinding`.
#[derive(Debug, Clone, Copy)]
pub struct MoreJSBindingMarker;

/// Marker binding exposed to KubeJS scripts under `VillagerUtils`.
#[derive(Debug, Clone, Copy)]
pub struct VillagerUtilsMarker;

/// Marker binding exposed to KubeJS scripts under `TradeItem`.
#[derive(Debug, Clone, Copy)]
pub struct TradeItemMarker;

/// Compiled KubeJS script chain snapshot for a `MoreJSEvents.*` registration.
#[derive(Debug, Clone)]
pub struct CompiledEventProgram {
    pub event_name: &'static str,
    pub call_count: usize,
}

fn compile_snapshot(event_name: &'static str, chains: &[Chain]) -> Result<Program, String> {
    Ok(Arc::new(CompiledEventProgram {
        event_name,
        call_count: chains.len(),
    }))
}

pub static PLUGIN: Plugin = Plugin {
    owner: crate::ids::MOD_ID,
    register_bindings: |scope| {
        scope.add("MoreJSBinding", Some(MoreJSBindingMarker));
        scope.add("VillagerUtils", Some(VillagerUtilsMarker));
        scope.add("TradeItem", Some(TradeItemMarker));
        scope.add_class(
            "com.almostreliable.morejs.features.teleport.TeleportType",
            NativeClass::new(())
                .constant("ENDER_PEARL", TeleportType::EnderPearl)
                .constant("CHORUS_FRUIT", TeleportType::ChorusFruit)
                .constant("COMMAND", TeleportType::Command)
                .constant("SPREAD_PLAYERS", TeleportType::SpreadPlayers)
                .constant("SHULKER", TeleportType::Shulker)
                .constant("ENDERMAN", TeleportType::Enderman)
                .constant("UNKNOWN", TeleportType::Unknown),
        );
        scope.add_class(
            "com.almostreliable.morejs.features.misc.PiglinPlayerBehaviorEventJS$PiglinBehavior",
            NativeClass::new(())
                .constant("ATTACK", PiglinBehavior::Attack)
                .constant("IGNORE", PiglinBehavior::Ignore)
                .constant("ADMIRE", PiglinBehavior::Admire)
                .constant("BARTER", PiglinBehavior::Barter),
        );
        scope.add_class(
            "com.almostreliable.morejs.features.villager.TradeTypes",
            NativeClass::new(())
                .constant("SIMPLE", TradeType::Simple)
                .constant("ENCHANTED_ITEM", TradeType::EnchantedItem)
                .constant("POTION", TradeType::Potion)
                .constant("STEW", TradeType::Stew)
                .constant("TREASURE_MAP", TradeType::TreasureMap)
                .constant("CUSTOM", TradeType::Custom),
        );
        scope.add_class(
            "com.almostreliable.morejs.features.villager.WandererTradeTier",
            NativeClass::new(())
                .constant("GENERIC", WandererTradeTier::Generic)
                .constant("RARE", WandererTradeTier::Rare),
        );
    },
};

pub static VILLAGER_TRADES_EVENT: Event = Event {
    owner: crate::ids::MOD_ID,
    name: "MoreJSEvents.villagerTrades",
    compile: |chains, _| compile_snapshot("MoreJSEvents.villagerTrades", chains),
};

pub static WANDERER_TRADES_EVENT: Event = Event {
    owner: crate::ids::MOD_ID,
    name: "MoreJSEvents.wandererTrades",
    compile: |chains, _| compile_snapshot("MoreJSEvents.wandererTrades", chains),
};

pub static POTION_BREWING_EVENT: Event = Event {
    owner: crate::ids::MOD_ID,
    name: "MoreJSEvents.potionBrewing",
    compile: |chains, _| compile_snapshot("MoreJSEvents.potionBrewing", chains),
};

/// Registers the MoreJS KubeJS plugin bindings and core server events.
pub fn register() -> Result<(), String> {
    PLUGIN.register();
    VILLAGER_TRADES_EVENT.register()?;
    WANDERER_TRADES_EVENT.register()?;
    POTION_BREWING_EVENT.register()?;
    Ok(())
}
