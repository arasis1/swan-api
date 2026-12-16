//! Horizon 26.3 port of `morejs` (`morejs-neoforge-1.21.1-0.16.0.jar`).
//!
//! Provides villager & wandering trader trade modifiers, potion brewing recipe
//! modifiers, enchantment table hooks, structure / teleport / experience / piglin
//! event registries, KubeJS plugin bindings, and configuration support.

pub mod config;
pub mod enchantment;
pub mod events;
pub mod ids;
pub mod kubejs_bridge;
pub mod potion;
pub mod util;
pub mod villager;

use mod_api::{
    Hooks, Registrar, RegistrationContext, ServerAboutToStartEvent, ServerHost, ServerStartedEvent,
    ServerStoppedEvent,
};
use std::sync::atomic::{AtomicBool, Ordering};

static SERVER_RUNNING: AtomicBool = AtomicBool::new(false);

/// Returns whether a server world lifecycle is currently active for MoreJS.
pub fn is_server_running() -> bool {
    SERVER_RUNNING.load(Ordering::Acquire)
}

/// Resets all MoreJS runtime registries to a clean state.
pub fn reset_all_registries() {
    villager::reset_trading_manager();
    potion::reset_brewing_registry();
    enchantment::reset_enchantment_registry();
    events::reset_event_bus();
    config::reset_config();
}

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, _r: &mut dyn Registrar, cx: &RegistrationContext) {
        if let Err(reason) = kubejs_bridge::register() {
            cx.refuse(&reason);
        }
    }

    fn server_about_to_start(
        &self,
        _host: &mut dyn ServerHost,
        _event: &mut ServerAboutToStartEvent,
    ) {
        SERVER_RUNNING.store(true, Ordering::Release);
    }

    fn server_started(&self, host: &mut dyn ServerHost, _event: &mut ServerStartedEvent) {
        SERVER_RUNNING.store(true, Ordering::Release);
        config::load_from_host(host);
    }

    fn server_stopped(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppedEvent) {
        SERVER_RUNNING.store(false, Ordering::Release);
        reset_all_registries();
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{MoreJSConfig, current_config, reset_config, set_config};
    use crate::enchantment::{
        EnchantmentData, EnchantmentMenuState, EnchantmentRegistry, EnchantmentTableServerEvent,
        EnchantmentTableTooltipEvent, IsEnchantableEvent, PlayerEnchantEvent,
    };
    use crate::events::{
        EntityInfoWrapper, EntityTeleportsEvent, ExperiencePlayerEvent, MoreJSEventBus,
        PiglinBehavior, PiglinPlayerBehaviorEvent, StructureAfterPlaceEvent, StructureBlockInfo,
        StructureLoadEvent, TeleportType,
    };
    use crate::kubejs_bridge;
    use crate::potion::{
        CustomBrewingFilter, CustomBrewingMix, PotionBrewingFilter, PotionBrewingMix,
        PotionBrewingRegisterEvent, PotionBrewingRegistry,
    };
    use crate::util::{IntRange, ItemPredicate, ResourceOrTag, WeightedList};
    use crate::villager::{
        SingleUpdateOfferEvent, StartTradingEvent, TradeFilter, TradeItem, TradeType,
        TradingManager, VillagerTradingEvent, VillagerUtils, WandererTradeTier,
        WandererTradingEvent, with_trading_manager, with_trading_manager_mut,
    };
    use std::collections::HashSet;

    fn no_tags(_tag: &str, _item: &str) -> bool {
        false
    }

    #[test]
    fn util_ranges_tags_and_weighted_list() {
        let range = IntRange::new(10, 4);
        assert_eq!(range.min, 4);
        assert_eq!(range.max, 10);
        assert!(range.contains(7));
        assert!(!range.contains(3));
        assert_eq!(range.clamp(100), 10);
        assert!(range.contains(range.sample(42)));

        let exact = ResourceOrTag::parse("diamond");
        assert!(!exact.is_tag());
        assert!(exact.matches("minecraft:diamond", None));

        let tag = ResourceOrTag::parse("#c:gems/emerald");
        assert!(tag.is_tag());
        let members: HashSet<String> = ["minecraft:emerald".to_owned()].into_iter().collect();
        assert!(tag.matches("emerald", Some(&members)));
        assert!(!tag.matches("diamond", Some(&members)));

        let mod_pred = ItemPredicate::parse("@create");
        assert!(mod_pred.matches("create:brass_ingot", no_tags));
        assert!(!mod_pred.matches("minecraft:iron_ingot", no_tags));

        let mut list = WeightedList::new();
        list.add(0, "ignored");
        list.add(1, "rare");
        list.add(3, "common");
        assert_eq!(list.len(), 2);
        assert_eq!(list.total_weight(), 4);
        assert_eq!(list.pick(0), Some(&"rare"));
        assert_eq!(list.pick(1), Some(&"common"));
        assert_eq!(list.pick(3), Some(&"common"));
    }

    #[test]
    fn villager_trades_add_remove_and_transform() {
        let mut mgr = TradingManager::new();
        mgr.seed_villager_trade(
            "minecraft:librarian",
            1,
            VillagerUtils::create_simple_trade(
                TradeItem::of_count("minecraft:paper", 24),
                None,
                TradeItem::of("minecraft:emerald"),
            ),
        );
        mgr.seed_villager_trade(
            "minecraft:librarian",
            1,
            VillagerUtils::create_enchanted_item_trade(
                TradeItem::of_count("minecraft:emerald", 12),
                TradeItem::of("minecraft:book"),
                IntRange::new(1, 5),
                true,
            )
            .as_modded(true),
        );
        mgr.seed_villager_trade(
            "minecraft:farmer",
            2,
            VillagerUtils::create_stew_trade(
                TradeItem::of("minecraft:emerald"),
                "minecraft:night_vision",
                200,
            ),
        );

        let mut ev = VillagerTradingEvent::new();
        // Remove vanilla librarian level 1 paper trade.
        ev.remove_trades(
            TradeFilter::all()
                .with_profession("librarian")
                .with_level(1)
                .with_first_item("minecraft:paper")
                .vanilla_only(),
        );
        // Add a custom potion trade for librarian level 1.
        ev.add_trade(
            "librarian",
            1,
            VillagerUtils::create_potion_trade(
                TradeItem::of_count("minecraft:emerald", 4),
                Some(TradeItem::of("minecraft:glass_bottle")),
                "minecraft:swiftness",
            ),
        );
        // Double max uses on all librarian level 1 trades.
        ev.for_each_trade(
            TradeFilter::all().with_profession("librarian").with_level(1),
            |offer| {
                offer.max_uses *= 2;
            },
        );

        mgr.apply_villager_event(&ev, no_tags);

        let lib_l1 = mgr.effective_villager_trades("minecraft:librarian", 1);
        assert_eq!(lib_l1.len(), 2);
        assert_eq!(lib_l1[0].trade_type, TradeType::EnchantedItem);
        assert_eq!(lib_l1[0].max_uses, 6);
        assert_eq!(lib_l1[1].trade_type, TradeType::Potion);
        assert_eq!(lib_l1[1].max_uses, 24);

        let farmer_l2 = mgr.effective_villager_trades("farmer", 2);
        assert_eq!(farmer_l2.len(), 1);
        assert_eq!(farmer_l2[0].trade_type, TradeType::Stew);
    }

    #[test]
    fn wanderer_trades_generic_and_rare_filters() {
        let mut mgr = TradingManager::new();
        mgr.seed_wanderer_trade(
            WandererTradeTier::Generic,
            VillagerUtils::create_simple_trade(
                TradeItem::of("minecraft:emerald"),
                None,
                TradeItem::of("minecraft:oak_sapling"),
            ),
        );
        mgr.seed_wanderer_trade(
            WandererTradeTier::Rare,
            VillagerUtils::create_simple_trade(
                TradeItem::of_count("minecraft:emerald", 5),
                None,
                TradeItem::of("minecraft:blue_ice"),
            ),
        );

        let mut ev = WandererTradingEvent::new();
        ev.remove_vanilla_trades(Some(WandererTradeTier::Generic));
        ev.add_generic_trade(VillagerUtils::create_simple_trade(
            TradeItem::of_count("minecraft:emerald", 2),
            None,
            TradeItem::of("minecraft:slime_ball"),
        ));
        ev.add_rare_trade(VillagerUtils::create_treasure_map_trade(
            TradeItem::of_count("minecraft:emerald", 14),
            "minecraft:on_ocean_explorer_maps",
            Some("Ocean Monument".to_owned()),
            "minecraft:monument",
        ));

        mgr.apply_wanderer_event(&ev, no_tags);

        let generic = mgr.effective_wanderer_trades(WandererTradeTier::Generic);
        assert_eq!(generic.len(), 1);
        assert_eq!(generic[0].output.item_id, "minecraft:slime_ball");

        let rare = mgr.effective_wanderer_trades(WandererTradeTier::Rare);
        assert_eq!(rare.len(), 2);
        assert_eq!(rare[1].trade_type, TradeType::TreasureMap);
        assert_eq!(WandererTradeTier::from_level(1), Some(WandererTradeTier::Generic));
        assert_eq!(WandererTradeTier::from_level(2), Some(WandererTradeTier::Rare));
        assert_eq!(WandererTradeTier::from_level(3), None);
    }

    #[test]
    fn potion_brewing_filters_and_resolution() {
        let mut reg = PotionBrewingRegistry::new();
        reg.seed_potion_mix(PotionBrewingMix::vanilla(
            "minecraft:awkward",
            "minecraft:sugar",
            "minecraft:swiftness",
        ));
        reg.seed_potion_mix(PotionBrewingMix::vanilla(
            "minecraft:awkward",
            "minecraft:blaze_powder",
            "minecraft:strength",
        ));
        reg.seed_custom_mix(CustomBrewingMix::new(
            "minecraft:apple",
            "minecraft:gold_ingot",
            "minecraft:golden_apple",
        ));

        let mut ev = PotionBrewingRegisterEvent::new();
        ev.remove_by_potion(PotionBrewingFilter::by_output("minecraft:strength"));
        ev.add_potion_brewing(
            "#c:gems/amethyst",
            "minecraft:awkward",
            "minecraft:night_vision",
        );
        ev.remove_by_custom(CustomBrewingFilter {
            input_item: Some("minecraft:apple".to_owned()),
            ingredient_item: None,
            output_item: None,
        });
        ev.add_custom_brewing(
            "minecraft:glowstone_dust",
            "minecraft:glass_bottle",
            "minecraft:experience_bottle",
        );

        let tag_lookup = |tag: &str, item: &str| {
            tag == "c:gems/amethyst" && item == "minecraft:amethyst_shard"
        };
        reg.apply_event(&ev, tag_lookup);

        assert_eq!(
            reg.resolve_potion("awkward", "sugar", tag_lookup),
            Some("minecraft:swiftness")
        );
        assert_eq!(reg.resolve_potion("awkward", "blaze_powder", tag_lookup), None);
        assert_eq!(
            reg.resolve_potion("awkward", "amethyst_shard", tag_lookup),
            Some("minecraft:night_vision")
        );
        assert_eq!(reg.resolve_custom("apple", "gold_ingot", tag_lookup), None);
        assert_eq!(
            reg.resolve_custom("glass_bottle", "glowstone_dust", tag_lookup),
            Some("minecraft:experience_bottle")
        );
    }

    #[test]
    fn enchantment_table_rules_and_cancellation() {
        let mut reg = EnchantmentRegistry::new();
        reg.on_is_enchantable(|e| {
            if e.item_id == "minecraft:stick" {
                e.override_result = Some(true);
            }
        });
        reg.on_table_changed(|e| {
            if e.menu.power >= 15
                && let Some(slot) = e.menu.slot_mut(2)
            {
                slot.clear_enchantments();
                slot.add_enchantment("minecraft:mending", 1);
                slot.required_level = 25;
            }
        });
        reg.on_tooltip(|e| {
            if e.slot_index == 2 {
                e.lines.push("Guaranteed Mending".to_owned());
            }
        });
        reg.on_player_enchant(|e| {
            if e.cost_levels > 40 {
                e.cancelled = true;
            }
        });

        let mut is_ench = IsEnchantableEvent::new("stick", false);
        assert!(reg.dispatch_is_enchantable(&mut is_ench));

        let mut table_ev = EnchantmentTableServerEvent {
            player_id: "player-1".to_owned(),
            menu: EnchantmentMenuState::new("diamond_sword", 10, 15),
        };
        reg.dispatch_table_changed(&mut table_ev);
        let slot2 = table_ev.menu.slot(2).unwrap();
        assert_eq!(slot2.required_level, 25);
        assert!(slot2.has_enchantment("mending"));

        let mut tip_ev = EnchantmentTableTooltipEvent {
            item_id: "minecraft:diamond_sword".to_owned(),
            slot_index: 2,
            lines: Vec::new(),
        };
        reg.dispatch_tooltip(&mut tip_ev);
        assert_eq!(tip_ev.lines, vec!["Guaranteed Mending"]);

        let mut ok_enchant = PlayerEnchantEvent {
            player_id: "player-1".to_owned(),
            item_id: "minecraft:diamond_sword".to_owned(),
            slot_index: 2,
            cost_levels: 25,
            enchantments: vec![EnchantmentData::new("mending", 1)],
            cancelled: false,
        };
        assert!(reg.dispatch_player_enchant(&mut ok_enchant));

        let mut blocked_enchant = PlayerEnchantEvent {
            cost_levels: 50,
            ..ok_enchant
        };
        assert!(!reg.dispatch_player_enchant(&mut blocked_enchant));
    }

    #[test]
    fn structure_teleport_experience_piglin_and_live_trading_hooks() {
        let mut bus = MoreJSEventBus::new();

        bus.on_structure_load(|e| {
            e.palette
                .replace_block("minecraft:cobblestone", "minecraft:deepslate_bricks");
            e.remove_entities("minecraft:zombie");
        });
        bus.on_entity_teleport(|e| {
            if e.teleport_type == TeleportType::ChorusFruit {
                e.cancel();
            } else if e.teleport_type == TeleportType::EnderPearl {
                e.set_target(0.0, 64.0, 0.0);
            }
        });
        bus.on_experience_change(|e| {
            e.amount *= 2;
        });
        bus.on_piglin_behavior(|e| {
            if e.player_id == "vip" {
                e.behavior = PiglinBehavior::Ignore;
            }
        });
        bus.on_start_trading(|e| {
            if e.profession.as_deref() == Some("minecraft:nitwit") {
                e.cancelled = true;
            }
        });
        bus.on_single_update_offer(|e| {
            if e.offer.output.item_id == "minecraft:bedrock" {
                e.cancelled = true;
            }
        });

        let mut struct_ev = StructureLoadEvent::new("minecraft:village/plains/houses");
        struct_ev
            .palette
            .blocks
            .push(StructureBlockInfo::new([0, 0, 0], "cobblestone"));
        struct_ev
            .entities
            .push(EntityInfoWrapper::new([1.0, 2.0, 3.0], [1, 2, 3], "zombie"));
        bus.dispatch_structure_load(&mut struct_ev);
        assert_eq!(
            struct_ev.palette.blocks[0].block_id,
            "minecraft:deepslate_bricks"
        );
        assert!(struct_ev.entities.is_empty());

        let after_place = StructureAfterPlaceEvent {
            structure_id: "minecraft:village/plains/houses".to_owned(),
            dimension: "minecraft:overworld".to_owned(),
            origin: [0, 64, 0],
            bounding_min: [-8, 60, -8],
            bounding_max: [8, 80, 8],
        };
        bus.dispatch_structure_after_place(&after_place);

        let mut chorus = EntityTeleportsEvent::new(
            "minecraft:player",
            TeleportType::ChorusFruit,
            [0.0, 64.0, 0.0],
            [5.0, 64.0, 5.0],
        );
        assert!(!bus.dispatch_entity_teleport(&mut chorus));

        let mut pearl = EntityTeleportsEvent::new(
            "minecraft:player",
            TeleportType::EnderPearl,
            [10.0, 64.0, 10.0],
            [20.0, 64.0, 20.0],
        );
        assert!(bus.dispatch_entity_teleport(&mut pearl));
        assert_eq!(pearl.target, [0.0, 64.0, 0.0]);

        let mut xp = ExperiencePlayerEvent::new("player-1", 15, false);
        assert!(bus.dispatch_experience_change(&mut xp));
        assert_eq!(xp.amount, 30);

        let mut piglin = PiglinPlayerBehaviorEvent::new("vip", "piglin-1", PiglinBehavior::Attack);
        assert_eq!(bus.dispatch_piglin_behavior(&mut piglin), PiglinBehavior::Ignore);

        let mut start_trade = StartTradingEvent {
            player_id: "p1".to_owned(),
            merchant_id: "v1".to_owned(),
            profession: Some("minecraft:nitwit".to_owned()),
            cancelled: false,
        };
        assert!(!bus.dispatch_start_trading(&mut start_trade));

        let mut single_offer = SingleUpdateOfferEvent {
            merchant_id: "v1".to_owned(),
            profession: "minecraft:mason".to_owned(),
            level: 1,
            offer: VillagerUtils::create_simple_trade(
                TradeItem::of("minecraft:emerald"),
                None,
                TradeItem::of("minecraft:bedrock"),
            ),
            cancelled: false,
        };
        assert!(!bus.dispatch_single_update_offer(&mut single_offer));
    }

    #[test]
    fn config_parsing_kubejs_registration_and_server_lifecycle_reset() {
        let parsed = MoreJSConfig::parse_toml(
            r#"
            # MoreJS configuration
            debug_logging = true
            disable_vanilla_villager_trades = true
            enable_teleport_events = false
            "#,
        );
        assert!(parsed.debug_logging);
        assert!(parsed.disable_vanilla_villager_trades);
        assert!(!parsed.enable_teleport_events);
        assert!(parsed.enable_potion_brewing_events);

        set_config(parsed);
        assert!(current_config().debug_logging);

        // KubeJS plugin & server event registration is idempotent.
        kubejs_bridge::register().expect("first register");
        kubejs_bridge::register().expect("idempotent re-register");

        // Populate global manager and verify full reset clears state.
        with_trading_manager_mut(|mgr| {
            mgr.seed_villager_trade(
                "minecraft:cleric",
                1,
                VillagerUtils::create_simple_trade(
                    TradeItem::of("minecraft:rotten_flesh"),
                    None,
                    TradeItem::of("minecraft:emerald"),
                ),
            );
        });
        assert_eq!(
            with_trading_manager(|mgr| mgr.effective_villager_trades("cleric", 1).len()),
            1
        );

        crate::reset_all_registries();
        assert!(with_trading_manager(|mgr| mgr.effective_villager_trades("cleric", 1).is_empty()));
        assert!(!current_config().debug_logging);
        reset_config();
    }
}

