//! Villager and Wandering Trader trade models, filters, helpers, and runtime registry.
//!
//! Mirrors `com.almostreliable.morejs.features.villager.*`.

use crate::util::{IntRange, ItemPredicate, normalize_id};
use std::collections::BTreeMap;
use std::sync::{LazyLock, RwLock};

/// Item slot in a trade offer, mirroring `TradeItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeItem {
    pub item_id: String,
    pub count: IntRange,
    pub components: Option<String>,
}

impl TradeItem {
    pub fn of(item_id: &str) -> Self {
        Self {
            item_id: normalize_id(item_id),
            count: IntRange::exact(1),
            components: None,
        }
    }

    pub fn of_count(item_id: &str, count: i32) -> Self {
        Self {
            item_id: normalize_id(item_id),
            count: IntRange::exact(count.max(1)),
            components: None,
        }
    }

    pub fn of_range(item_id: &str, min: i32, max: i32) -> Self {
        Self {
            item_id: normalize_id(item_id),
            count: IntRange::new(min.max(1), max.max(1)),
            components: None,
        }
    }

    pub fn with_components(mut self, components: impl Into<String>) -> Self {
        self.components = Some(components.into());
        self
    }

    pub fn is_empty(&self) -> bool {
        self.item_id == "minecraft:air" || self.count.max <= 0
    }
}

/// Classification of villager trade listing factories (`TradeTypes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TradeType {
    Simple,
    EnchantedItem,
    Potion,
    Stew,
    TreasureMap,
    Custom,
}

/// Additional metadata for specialized trades (`EnchantedItemTrade`, `PotionTrade`, `StewTrade`, `TreasureMapTrade`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TradePayload {
    Simple,
    EnchantedItem {
        enchantment_level: IntRange,
        allow_treasure: bool,
    },
    Potion {
        potion_id: String,
    },
    Stew {
        effect_id: String,
        duration_ticks: i32,
    },
    TreasureMap {
        structure_tag: String,
        display_name: Option<String>,
        decoration: String,
    },
    Custom {
        tag: String,
    },
}

/// A single merchant trade offer in the MoreJS trading registry.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeOffer {
    pub first_cost: TradeItem,
    pub second_cost: Option<TradeItem>,
    pub output: TradeItem,
    pub max_uses: i32,
    pub villager_xp: i32,
    pub price_multiplier: f32,
    pub disabled: bool,
    pub trade_type: TradeType,
    pub payload: TradePayload,
    pub is_modded: bool,
}

impl TradeOffer {
    pub fn with_max_uses(mut self, max_uses: i32) -> Self {
        self.max_uses = max_uses.max(1);
        self
    }

    pub fn with_villager_xp(mut self, xp: i32) -> Self {
        self.villager_xp = xp.max(0);
        self
    }

    pub fn with_price_multiplier(mut self, multiplier: f32) -> Self {
        self.price_multiplier = multiplier;
        self
    }

    pub fn with_second_cost(mut self, second: TradeItem) -> Self {
        self.second_cost = Some(second);
        self
    }

    pub fn as_modded(mut self, is_modded: bool) -> Self {
        self.is_modded = is_modded;
        self
    }

    pub fn disable(&mut self) {
        self.disabled = true;
    }

    pub fn enable(&mut self) {
        self.disabled = false;
    }
}

/// Factory helpers mirroring `com.almostreliable.morejs.features.villager.VillagerUtils`.
pub struct VillagerUtils;

impl VillagerUtils {
    pub fn create_simple_trade(
        first_cost: TradeItem,
        second_cost: Option<TradeItem>,
        output: TradeItem,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost,
            output,
            max_uses: 16,
            villager_xp: 2,
            price_multiplier: 0.05,
            disabled: false,
            trade_type: TradeType::Simple,
            payload: TradePayload::Simple,
            is_modded: false,
        }
    }

    pub fn create_enchanted_item_trade(
        first_cost: TradeItem,
        output: TradeItem,
        enchantment_level: IntRange,
        allow_treasure: bool,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost: None,
            output,
            max_uses: 3,
            villager_xp: 10,
            price_multiplier: 0.2,
            disabled: false,
            trade_type: TradeType::EnchantedItem,
            payload: TradePayload::EnchantedItem {
                enchantment_level,
                allow_treasure,
            },
            is_modded: false,
        }
    }

    pub fn create_potion_trade(
        first_cost: TradeItem,
        second_cost: Option<TradeItem>,
        potion_id: &str,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost,
            output: TradeItem::of("minecraft:potion"),
            max_uses: 12,
            villager_xp: 5,
            price_multiplier: 0.05,
            disabled: false,
            trade_type: TradeType::Potion,
            payload: TradePayload::Potion {
                potion_id: normalize_id(potion_id),
            },
            is_modded: false,
        }
    }

    pub fn create_stew_trade(
        first_cost: TradeItem,
        effect_id: &str,
        duration_ticks: i32,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost: None,
            output: TradeItem::of("minecraft:suspicious_stew"),
            max_uses: 12,
            villager_xp: 1,
            price_multiplier: 0.05,
            disabled: false,
            trade_type: TradeType::Stew,
            payload: TradePayload::Stew {
                effect_id: normalize_id(effect_id),
                duration_ticks: duration_ticks.max(1),
            },
            is_modded: false,
        }
    }

    pub fn create_treasure_map_trade(
        first_cost: TradeItem,
        structure_tag: &str,
        display_name: Option<String>,
        decoration: &str,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost: Some(TradeItem::of("minecraft:compass")),
            output: TradeItem::of("minecraft:filled_map"),
            max_uses: 12,
            villager_xp: 5,
            price_multiplier: 0.2,
            disabled: false,
            trade_type: TradeType::TreasureMap,
            payload: TradePayload::TreasureMap {
                structure_tag: normalize_id(structure_tag),
                display_name,
                decoration: normalize_id(decoration),
            },
            is_modded: false,
        }
    }

    pub fn create_custom_trade(
        first_cost: TradeItem,
        second_cost: Option<TradeItem>,
        output: TradeItem,
        tag: impl Into<String>,
    ) -> TradeOffer {
        TradeOffer {
            first_cost,
            second_cost,
            output,
            max_uses: 16,
            villager_xp: 2,
            price_multiplier: 0.05,
            disabled: false,
            trade_type: TradeType::Custom,
            payload: TradePayload::Custom { tag: tag.into() },
            is_modded: true,
        }
    }
}

/// Filter criteria for matching villager or wanderer trades (`TradeFilter` + `TradeMatcher`).
#[derive(Debug, Clone)]
pub struct TradeFilter {
    pub professions: Vec<String>,
    pub levels: IntRange,
    pub first_item: Option<ItemPredicate>,
    pub second_item: Option<ItemPredicate>,
    pub output_item: Option<ItemPredicate>,
    pub trade_types: Vec<TradeType>,
    pub modded_only: Option<bool>,
}

impl Default for TradeFilter {
    fn default() -> Self {
        Self {
            professions: Vec::new(),
            levels: IntRange::new(1, 5),
            first_item: None,
            second_item: None,
            output_item: None,
            trade_types: Vec::new(),
            modded_only: None,
        }
    }
}

impl TradeFilter {
    pub fn all() -> Self {
        Self::default()
    }

    pub fn with_profession(mut self, profession: &str) -> Self {
        self.professions.push(normalize_id(profession));
        self
    }

    pub fn with_level(mut self, level: i32) -> Self {
        self.levels = IntRange::exact(level);
        self
    }

    pub fn with_level_range(mut self, min: i32, max: i32) -> Self {
        self.levels = IntRange::new(min, max);
        self
    }

    pub fn with_first_item(mut self, pred: &str) -> Self {
        self.first_item = Some(ItemPredicate::parse(pred));
        self
    }

    pub fn with_second_item(mut self, pred: &str) -> Self {
        self.second_item = Some(ItemPredicate::parse(pred));
        self
    }

    pub fn with_output_item(mut self, pred: &str) -> Self {
        self.output_item = Some(ItemPredicate::parse(pred));
        self
    }

    pub fn with_trade_type(mut self, trade_type: TradeType) -> Self {
        self.trade_types.push(trade_type);
        self
    }

    pub fn vanilla_only(mut self) -> Self {
        self.modded_only = Some(false);
        self
    }

    pub fn modded_only(mut self) -> Self {
        self.modded_only = Some(true);
        self
    }

    pub fn matches_villager<F>(
        &self,
        profession: &str,
        level: i32,
        offer: &TradeOffer,
        mut tag_lookup: F,
    ) -> bool
    where
        F: FnMut(&str, &str) -> bool,
    {
        if !self.professions.is_empty() {
            let norm_prof = normalize_id(profession);
            if !self.professions.iter().any(|p| p == &norm_prof) {
                return false;
            }
        }
        if !self.levels.contains(level) {
            return false;
        }
        self.matches_offer(offer, &mut tag_lookup)
    }

    pub fn matches_offer<F>(&self, offer: &TradeOffer, tag_lookup: &mut F) -> bool
    where
        F: FnMut(&str, &str) -> bool,
    {
        if let Some(modded_req) = self.modded_only
            && offer.is_modded != modded_req
        {
            return false;
        }
        if !self.trade_types.is_empty() && !self.trade_types.contains(&offer.trade_type) {
            return false;
        }
        if let Some(pred) = &self.first_item
            && !pred.matches(&offer.first_cost.item_id, &mut *tag_lookup)
        {
            return false;
        }
        if let Some(pred) = &self.second_item {
            let Some(second) = &offer.second_cost else {
                return false;
            };
            if !pred.matches(&second.item_id, &mut *tag_lookup) {
                return false;
            }
        }
        if let Some(pred) = &self.output_item
            && !pred.matches(&offer.output.item_id, &mut *tag_lookup)
        {
            return false;
        }
        true
    }
}

/// Wandering trader pool tier (`level = 1` generic, `level = 2` rare).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WandererTradeTier {
    Generic = 1,
    Rare = 2,
}

impl WandererTradeTier {
    pub fn from_level(level: i32) -> Option<Self> {
        match level {
            1 => Some(Self::Generic),
            2 => Some(Self::Rare),
            _ => None,
        }
    }
}

/// Key for villager trade pools: `(normalized_profession_id, level 1..=5)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VillagerPoolKey {
    pub profession: String,
    pub level: i32,
}

impl VillagerPoolKey {
    pub fn new(profession: &str, level: i32) -> Self {
        Self {
            profession: normalize_id(profession),
            level: level.clamp(1, 5),
        }
    }
}

/// Builder / collector for `MoreJSEvents.villagerTrades`.
#[derive(Default)]
pub struct VillagerTradingEvent {
    additions: Vec<(VillagerPoolKey, TradeOffer)>,
    removals: Vec<TradeFilter>,
    transforms: Vec<(TradeFilter, Box<dyn Fn(&mut TradeOffer) + Send + Sync>)>,
}

impl VillagerTradingEvent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_trade(&mut self, profession: &str, level: i32, offer: TradeOffer) {
        self.additions
            .push((VillagerPoolKey::new(profession, level), offer));
    }

    pub fn remove_trades(&mut self, filter: TradeFilter) {
        self.removals.push(filter);
    }

    pub fn remove_vanilla_trades(&mut self, profession: Option<&str>, level: Option<i32>) {
        let mut filter = TradeFilter::all().vanilla_only();
        if let Some(prof) = profession {
            filter = filter.with_profession(prof);
        }
        if let Some(lvl) = level {
            filter = filter.with_level(lvl);
        }
        self.removals.push(filter);
    }

    pub fn remove_modded_trades(&mut self, profession: Option<&str>, level: Option<i32>) {
        let mut filter = TradeFilter::all().modded_only();
        if let Some(prof) = profession {
            filter = filter.with_profession(prof);
        }
        if let Some(lvl) = level {
            filter = filter.with_level(lvl);
        }
        self.removals.push(filter);
    }

    pub fn for_each_trade<F>(&mut self, filter: TradeFilter, callback: F)
    where
        F: Fn(&mut TradeOffer) + Send + Sync + 'static,
    {
        self.transforms.push((filter, Box::new(callback)));
    }
}

/// Builder / collector for `MoreJSEvents.wandererTrades`.
#[derive(Default)]
pub struct WandererTradingEvent {
    additions: Vec<(WandererTradeTier, TradeOffer)>,
    removals: Vec<(Option<WandererTradeTier>, TradeFilter)>,
}

impl WandererTradingEvent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_trade(&mut self, tier: WandererTradeTier, offer: TradeOffer) {
        self.additions.push((tier, offer));
    }

    pub fn add_generic_trade(&mut self, offer: TradeOffer) {
        self.add_trade(WandererTradeTier::Generic, offer);
    }

    pub fn add_rare_trade(&mut self, offer: TradeOffer) {
        self.add_trade(WandererTradeTier::Rare, offer);
    }

    pub fn remove_trades(&mut self, tier: Option<WandererTradeTier>, filter: TradeFilter) {
        self.removals.push((tier, filter));
    }

    pub fn remove_vanilla_trades(&mut self, tier: Option<WandererTradeTier>) {
        self.removals
            .push((tier, TradeFilter::all().vanilla_only()));
    }

    pub fn remove_modded_trades(&mut self, tier: Option<WandererTradeTier>) {
        self.removals.push((tier, TradeFilter::all().modded_only()));
    }
}

/// Live trading events mirroring `StartTradingEventJS`, `UpdateOfferEventJS`,
/// `SingleUpdateOfferEventJS`, and `PostUpdateOfferEventJS`.
#[derive(Debug, Clone, PartialEq)]
pub struct StartTradingEvent {
    pub player_id: String,
    pub merchant_id: String,
    pub profession: Option<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateOfferEvent {
    pub merchant_id: String,
    pub profession: String,
    pub level: i32,
    pub offers: Vec<TradeOffer>,
    pub added_offers: Vec<TradeOffer>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SingleUpdateOfferEvent {
    pub merchant_id: String,
    pub profession: String,
    pub level: i32,
    pub offer: TradeOffer,
    pub cancelled: bool,
}

/// Central runtime registry for villager and wanderer trades (`TradingManager`).
#[derive(Default)]
pub struct TradingManager {
    villager_pools: BTreeMap<VillagerPoolKey, Vec<TradeOffer>>,
    wanderer_pools: BTreeMap<WandererTradeTier, Vec<TradeOffer>>,
}

impl TradingManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed_villager_trade(&mut self, profession: &str, level: i32, offer: TradeOffer) {
        self.villager_pools
            .entry(VillagerPoolKey::new(profession, level))
            .or_default()
            .push(offer);
    }

    pub fn seed_wanderer_trade(&mut self, tier: WandererTradeTier, offer: TradeOffer) {
        self.wanderer_pools.entry(tier).or_default().push(offer);
    }

    pub fn apply_villager_event<F>(&mut self, event: &VillagerTradingEvent, mut tag_lookup: F)
    where
        F: FnMut(&str, &str) -> bool,
    {
        for filter in &event.removals {
            for (key, offers) in &mut self.villager_pools {
                offers.retain(|offer| {
                    !filter.matches_villager(&key.profession, key.level, offer, &mut tag_lookup)
                });
            }
        }

        for (key, offer) in &event.additions {
            self.villager_pools
                .entry(key.clone())
                .or_default()
                .push(offer.clone());
        }

        for (filter, callback) in &event.transforms {
            for (key, offers) in &mut self.villager_pools {
                for offer in offers.iter_mut() {
                    if filter.matches_villager(&key.profession, key.level, offer, &mut tag_lookup) {
                        callback(offer);
                    }
                }
            }
        }
    }

    pub fn apply_wanderer_event<F>(&mut self, event: &WandererTradingEvent, mut tag_lookup: F)
    where
        F: FnMut(&str, &str) -> bool,
    {
        for (tier_opt, filter) in &event.removals {
            for (tier, offers) in &mut self.wanderer_pools {
                if tier_opt.is_some_and(|req| req != *tier) {
                    continue;
                }
                offers.retain(|offer| !filter.matches_offer(offer, &mut tag_lookup));
            }
        }

        for (tier, offer) in &event.additions {
            self.wanderer_pools
                .entry(*tier)
                .or_default()
                .push(offer.clone());
        }
    }

    pub fn effective_villager_trades(&self, profession: &str, level: i32) -> Vec<TradeOffer> {
        let key = VillagerPoolKey::new(profession, level);
        self.villager_pools
            .get(&key)
            .map(|list| list.iter().filter(|o| !o.disabled).cloned().collect())
            .unwrap_or_default()
    }

    pub fn effective_wanderer_trades(&self, tier: WandererTradeTier) -> Vec<TradeOffer> {
        self.wanderer_pools
            .get(&tier)
            .map(|list| list.iter().filter(|o| !o.disabled).cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&mut self) {
        self.villager_pools.clear();
        self.wanderer_pools.clear();
    }
}

static TRADING_MANAGER: LazyLock<RwLock<TradingManager>> =
    LazyLock::new(|| RwLock::new(TradingManager::new()));

pub fn with_trading_manager<R>(f: impl FnOnce(&TradingManager) -> R) -> R {
    let guard = TRADING_MANAGER.read().unwrap_or_else(|p| p.into_inner());
    f(&guard)
}

pub fn with_trading_manager_mut<R>(f: impl FnOnce(&mut TradingManager) -> R) -> R {
    let mut guard = TRADING_MANAGER.write().unwrap_or_else(|p| p.into_inner());
    f(&mut guard)
}

pub fn reset_trading_manager() {
    with_trading_manager_mut(TradingManager::clear);
}
