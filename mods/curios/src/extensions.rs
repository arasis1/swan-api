//! Runtime Integrations implementation and extensible Curios callback registries.
use crate::{
    attributes::CurioModifierEntry,
    config,
    death::{Events, Override},
    equipment::{Context, Inventory},
    lifetime::WearerRandom,
    reload::Integrations,
    slots::{
        ImcSlot,
        validation::{EquipResult, Predicates, SlotResult},
        DropRule,
    },
};
use mod_api::{
    EntityRef, Flow, Host, HurtSource, ItemDrop, ItemStack, RandomSource, ServerHost,
    serde_json::Value,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    sync::{Arc, RwLock},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side { Server, Client }

/// LinkedHashMultimap entries in insertion order. The original view survives
/// all native edits. Slot is component metadata, not part of modifier equality.
#[derive(Default)]
pub struct ModifierMap {
    original: Vec<CurioModifierEntry>,
    current: Option<Vec<CurioModifierEntry>>,
}

impl ModifierMap {
    pub(crate) fn new(entries: impl IntoIterator<Item = CurioModifierEntry>) -> Self {
        let mut map = Self::default();
        for entry in entries { map.insert(entry); }
        map.original = map.current.take().unwrap_or_default();
        map
    }
    pub fn original(&self) -> &[CurioModifierEntry] { &self.original }
    pub fn entries(&self) -> &[CurioModifierEntry] {
        self.current.as_deref().unwrap_or(&self.original)
    }
    fn edit(&mut self) -> &mut Vec<CurioModifierEntry> {
        self.current.get_or_insert_with(|| self.original.clone())
    }
    pub fn insert(&mut self, entry: CurioModifierEntry) -> bool {
        if self.entries().iter().any(|e| e.attribute == entry.attribute && e.id == entry.id
            && e.amount.to_bits() == entry.amount.to_bits() && e.operation == entry.operation) {
            return false;
        }
        self.edit().push(entry);
        true
    }
    pub fn remove(&mut self, attribute: &str, id: &str) -> bool {
        let n = self.entries().len();
        self.edit().retain(|e| e.attribute != attribute || e.id != id);
        n != self.entries().len()
    }
    pub fn remove_attribute(&mut self, attribute: &str) {
        self.edit().retain(|e| e.attribute != attribute);
    }
    pub fn clear(&mut self) { self.edit().clear(); }
    pub(crate) fn into_entries(self) -> Vec<CurioModifierEntry> {
        self.current.unwrap_or(self.original)
    }
}

type AttributeListener = dyn Fn(Side, &dyn Host, Option<EntityRef>, Context<'_>, &ItemStack,
    &mod_api::Identifier, &mut ModifierMap) + Send + Sync;
type ChangeListener = dyn Fn(&dyn Host, EntityRef, &str, usize, Option<&ItemStack>,
    Option<&ItemStack>) + Send + Sync;
type SlotsListener = dyn Fn(Side, &dyn Host, EntityRef, &[String]) + Send + Sync;

pub fn register_attribute_modifier(f: impl Fn(Side, &dyn Host, Option<EntityRef>, Context<'_>,
    &ItemStack, &mod_api::Identifier, &mut ModifierMap) + Send + Sync + 'static) {
    REGISTRY.write().unwrap().attributes.push(Arc::new(f));
}
pub fn register_curio_change(f: impl Fn(&dyn Host, EntityRef, &str, usize, Option<&ItemStack>,
    Option<&ItemStack>) + Send + Sync + 'static) {
    REGISTRY.write().unwrap().changes.push(Arc::new(f));
}
pub fn register_slot_modifiers_updated(f: impl Fn(Side, &dyn Host, EntityRef, &[String])
    + Send + Sync + 'static) {
    REGISTRY.write().unwrap().updates.push(Arc::new(f));
}

pub(crate) fn attributes(side: Side, host: &dyn Host, who: Option<EntityRef>, ctx: Context<'_>,
    stack: &ItemStack, id: &mod_api::Identifier, map: &mut ModifierMap) {
    let listeners = REGISTRY.read().unwrap().attributes.clone();
    for f in listeners { f(side, host, who, ctx, stack, id, map); }
}
pub(crate) fn change(host: &dyn Host, who: EntityRef, ctx: Context<'_>, old: Option<&ItemStack>,
    new: Option<&ItemStack>) {
    let listeners = REGISTRY.read().unwrap().changes.clone();
    for f in listeners { f(host, who, ctx.id, ctx.index, old, new); }
}
pub(crate) fn updated(side: Side, host: &dyn Host, who: EntityRef, ids: &[String]) {
    if ids.is_empty() { return; }
    let listeners = REGISTRY.read().unwrap().updates.clone();
    for f in listeners { f(side, host, who, ids); }
}

pub trait CurioBehavior: Send + Sync + 'static {
    fn attribute_modifiers(&self, _host: &dyn Host, _wearer: Option<EntityRef>, _ctx: Context<'_>,
        _stack: &ItemStack, _id: &mod_api::Identifier) -> Vec<CurioModifierEntry> {
        Vec::new()
    }
    fn matches(&self, host: &dyn Host, stack: &ItemStack) -> bool;

    fn can_equip(
        &self,
        _host: &dyn Host,
        _test: &SlotResult<'_, EntityRef, ItemStack>,
    ) -> bool {
        true
    }

    fn can_unequip(
        &self,
        _host: &dyn Host,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &ItemStack,
    ) -> bool {
        true
    }

    fn can_equip_from_use(
        &self,
        _host: &dyn Host,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &ItemStack,
    ) -> bool {
        false
    }

    fn on_equip(
        &self,
        _host: &mut dyn ServerHost,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _prev: Option<&ItemStack>,
        _stack: &ItemStack,
    ) {
    }

    fn on_unequip(
        &self,
        _host: &mut dyn ServerHost,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &ItemStack,
        _next: Option<&ItemStack>,
    ) {
    }

    fn on_equip_from_use(
        &self,
        _host: &mut dyn ServerHost,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &mut ItemStack,
    ) {
    }

    fn curio_tick(
        &self,
        _host: &mut dyn ServerHost,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &mut ItemStack,
    ) {
    }

    fn drop_rule(
        &self,
        _host: &dyn Host,
        _wearer: EntityRef,
        _ctx: Context<'_>,
        _stack: &ItemStack,
        _source: &HurtSource<'_>,
        _recently_hit: bool,
    ) -> DropRule {
        DropRule::Default
    }
}

pub type PredicateFn =
    Arc<dyn Fn(&dyn Host, &SlotResult<'_, EntityRef, ItemStack>) -> bool + Send + Sync>;
pub type EquipEventFn = Arc<
    dyn Fn(&dyn Host, &SlotResult<'_, EntityRef, ItemStack>, EquipResult) -> EquipResult
        + Send
        + Sync,
>;
pub type UnequipEventFn = Arc<
    dyn Fn(
            &dyn Host,
            EntityRef,
            Context<'_>,
            Option<&ItemStack>,
            Option<EquipResult>,
        ) -> Option<EquipResult>
        + Send
        + Sync,
>;
pub type DropRulesFn =
    Arc<dyn Fn(&mut dyn ServerHost, EntityRef, &HurtSource<'_>, bool) -> Vec<Override> + Send + Sync>;
pub type CurioDropsFn = Arc<
    dyn Fn(&mut dyn ServerHost, EntityRef, &HurtSource<'_>, bool, &mut Vec<ItemDrop>) -> Flow
        + Send
        + Sync,
>;

#[derive(Default)]
struct ExtensionRegistry {
    attributes: Vec<Arc<AttributeListener>>,
    changes: Vec<Arc<ChangeListener>>,
    updates: Vec<Arc<SlotsListener>>,
    imc_slots: Vec<ImcSlot>,
    predicates: Vec<(String, PredicateFn)>,
    behaviors: Vec<Arc<dyn CurioBehavior>>,
    equip_listeners: Vec<EquipEventFn>,
    unequip_listeners: Vec<UnequipEventFn>,
    drop_rule_listeners: Vec<DropRulesFn>,
    curio_drops_listeners: Vec<CurioDropsFn>,
}

static REGISTRY: RwLock<ExtensionRegistry> = RwLock::new(ExtensionRegistry {
    attributes: Vec::new(),
    changes: Vec::new(),
    updates: Vec::new(),
    imc_slots: Vec::new(),
    predicates: Vec::new(),
    behaviors: Vec::new(),
    equip_listeners: Vec::new(),
    unequip_listeners: Vec::new(),
    drop_rule_listeners: Vec::new(),
    curio_drops_listeners: Vec::new(),
});

pub fn register_imc_slot(slot: ImcSlot) {
    REGISTRY.write().unwrap().imc_slots.push(slot);
}

pub fn register_predicate(
    id: impl Into<String>,
    test: impl Fn(&dyn Host, &SlotResult<'_, EntityRef, ItemStack>) -> bool + Send + Sync + 'static,
) {
    REGISTRY
        .write()
        .unwrap()
        .predicates
        .push((id.into(), Arc::new(test)));
}

pub fn register_curio_behavior(behavior: Arc<dyn CurioBehavior>) {
    REGISTRY.write().unwrap().behaviors.push(behavior);
}

pub fn register_can_equip(
    listener: impl Fn(&dyn Host, &SlotResult<'_, EntityRef, ItemStack>, EquipResult) -> EquipResult
        + Send
        + Sync
        + 'static,
) {
    REGISTRY
        .write()
        .unwrap()
        .equip_listeners
        .push(Arc::new(listener));
}

pub fn register_can_unequip(
    listener: impl Fn(
            &dyn Host,
            EntityRef,
            Context<'_>,
            Option<&ItemStack>,
            Option<EquipResult>,
        ) -> Option<EquipResult>
        + Send
        + Sync
        + 'static,
) {
    REGISTRY
        .write()
        .unwrap()
        .unequip_listeners
        .push(Arc::new(listener));
}

pub fn register_drop_rules(
    listener: impl Fn(&mut dyn ServerHost, EntityRef, &HurtSource<'_>, bool) -> Vec<Override>
        + Send
        + Sync
        + 'static,
) {
    REGISTRY
        .write()
        .unwrap()
        .drop_rule_listeners
        .push(Arc::new(listener));
}

pub fn register_curio_drops(
    listener: impl Fn(&mut dyn ServerHost, EntityRef, &HurtSource<'_>, bool, &mut Vec<ItemDrop>) -> Flow
        + Send
        + Sync
        + 'static,
) {
    REGISTRY
        .write()
        .unwrap()
        .curio_drops_listeners
        .push(Arc::new(listener));
}

thread_local! {
    static ACTIVE_INVENTORY: RefCell<Option<(EntityRef, *const Inventory<ItemStack>)>> =
        const { RefCell::new(None) };
}

pub(crate) fn with_inventory_scope<R>(
    wearer: EntityRef,
    inv: &Inventory<ItemStack>,
    f: impl FnOnce() -> R,
) -> R {
    struct Guard(Option<(EntityRef, *const Inventory<ItemStack>)>);
    impl Drop for Guard {
        fn drop(&mut self) {
            ACTIVE_INVENTORY.with(|cell| {
                *cell.borrow_mut() = self.0;
            });
        }
    }
    let prev = ACTIVE_INVENTORY.with(|cell| {
        cell.borrow_mut()
            .replace((wearer, inv as *const Inventory<ItemStack>))
    });
    let _guard = Guard(prev);
    f()
}

/// Inspect the active wearer's Curios inventory during an equip/unequip validation callback.
pub fn with_active_inventory<R>(
    wearer: EntityRef,
    read: impl FnOnce(&Inventory<ItemStack>) -> R,
) -> Option<R> {
    ACTIVE_INVENTORY.with(|cell| {
        let current = *cell.borrow();
        let (target, ptr) = current?;
        if target != wearer || ptr.is_null() {
            return None;
        }
        // SAFETY: `with_inventory_scope` only stores a pointer for the stack frame
        // of `f()`, and `Guard` restores the previous value on return or unwind.
        let inv = unsafe { &*ptr };
        Some(read(inv))
    })
}

pub(crate) fn has_any_curio(host: &dyn Host, stack: &ItemStack) -> bool {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    behaviors.iter().any(|b| b.matches(host, stack))
}

pub(crate) fn apply_predicates<'a>(
    host: &'a dyn Host,
    registry: &mut Predicates<'a, EntityRef, ItemStack>,
) {
    let entries = REGISTRY.read().unwrap().predicates.clone();
    for (id, func) in entries {
        registry.register(&id, move |test| func(host, test));
    }
}

pub(crate) fn can_equip_from_use(
    host: &dyn Host,
    wearer: EntityRef,
    ctx: Context<'_>,
    stack: &ItemStack,
) -> bool {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    behaviors
        .into_iter()
        .filter(|b| b.matches(host, stack))
        .any(|b| b.can_equip_from_use(host, wearer, ctx, stack))
}

pub(crate) fn on_equip_from_use(
    host: &mut dyn ServerHost,
    wearer: EntityRef,
    ctx: Context<'_>,
    stack: &mut ItemStack,
) {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    for b in behaviors {
        if b.matches(host, stack) {
            b.on_equip_from_use(host, wearer, ctx, stack);
        }
    }
}

pub(crate) fn behavior_modifiers(host: &dyn Host, wearer: Option<EntityRef>, ctx: Context<'_>,
    stack: &ItemStack, id: &mod_api::Identifier) -> ModifierMap {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    ModifierMap::new(behaviors.iter().filter(|b| b.matches(host, stack))
        .flat_map(|b| b.attribute_modifiers(host, wearer, ctx, stack, id)))
}

pub(crate) fn dispatch_on_equip(
    host: &mut dyn ServerHost,
    wearer: EntityRef,
    ctx: Context<'_>,
    prev: Option<&ItemStack>,
    stack: &ItemStack,
) {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    for b in behaviors {
        if b.matches(host, stack) {
            b.on_equip(host, wearer, ctx, prev, stack);
        }
    }
}

pub(crate) fn dispatch_on_unequip(
    host: &mut dyn ServerHost,
    wearer: EntityRef,
    ctx: Context<'_>,
    stack: &ItemStack,
    next: Option<&ItemStack>,
) {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    for b in behaviors {
        if b.matches(host, stack) {
            b.on_unequip(host, wearer, ctx, stack, next);
        }
    }
}

pub(crate) fn dispatch_curio_tick(
    host: &mut dyn ServerHost,
    wearer: EntityRef,
    ctx: Context<'_>,
    stack: &mut ItemStack,
) {
    let behaviors = REGISTRY.read().unwrap().behaviors.clone();
    for b in behaviors {
        if b.matches(host, stack) {
            b.curio_tick(host, wearer, ctx, stack);
        }
    }
}

fn eval_condition(node: &Value, loaded_mods: &BTreeSet<String>) -> Result<bool, String> {
    let obj = node
        .as_object()
        .ok_or_else(|| "neoforge condition must be an object".to_owned())?;
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing neoforge condition type".to_owned())?;
    match ty {
        "neoforge:true" => Ok(true),
        "neoforge:false" => Ok(false),
        "neoforge:mod_loaded" => {
            let modid = obj
                .get("modid")
                .and_then(Value::as_str)
                .ok_or_else(|| "neoforge:mod_loaded missing modid".to_owned())?;
            Ok(modid == "minecraft"
                || modid == "neoforge"
                || modid == "curios"
                || loaded_mods.contains(modid))
        }
        "neoforge:not" => {
            let value = obj
                .get("value")
                .ok_or_else(|| "neoforge:not missing value".to_owned())?;
            Ok(!eval_condition(value, loaded_mods)?)
        }
        "neoforge:and" => {
            let values = obj
                .get("values")
                .and_then(Value::as_array)
                .ok_or_else(|| "neoforge:and missing values".to_owned())?;
            for value in values {
                if !eval_condition(value, loaded_mods)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        "neoforge:or" => {
            let values = obj
                .get("values")
                .and_then(Value::as_array)
                .ok_or_else(|| "neoforge:or missing values".to_owned())?;
            for value in values {
                if eval_condition(value, loaded_mods)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Err(format!("unsupported neoforge condition: {ty}")),
    }
}

pub fn eval_conditions(root: &Value, loaded_mods: &BTreeSet<String>) -> Result<bool, String> {
    let Some(raw) = root.get("neoforge:conditions") else {
        return Ok(true);
    };
    let list = raw
        .as_array()
        .ok_or_else(|| "neoforge:conditions must be an array".to_owned())?;
    for cond in list {
        if !eval_condition(cond, loaded_mods)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn draw_wearer_random(host: &mut dyn ServerHost, wearer: EntityRef) -> [f32; 5] {
    let Some(level) = wearer.level(host) else {
        return [0.0; 5];
    };
    let Some(mut rng) = level.random(host) else {
        return [0.0; 5];
    };
    let draws = [
        rng.next_float(),
        rng.next_float(),
        rng.next_float(),
        rng.next_float(),
        rng.next_float(),
    ];
    level.set_random(host, rng);
    draws
}

#[derive(Default)]
pub struct RuntimeIntegrations {
    loaded_mods: RwLock<BTreeSet<String>>,
}

impl RuntimeIntegrations {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_loaded_mods(&self, ids: impl IntoIterator<Item = String>) {
        *self.loaded_mods.write().unwrap() = ids.into_iter().collect();
    }
}

impl Events for RuntimeIntegrations {
    fn keep_curios(&self) -> Option<bool> {
        config::server().keep_curios.as_override()
    }

    fn drop_rules(
        &self,
        host: &mut dyn ServerHost,
        wearer: EntityRef,
        source: &HurtSource<'_>,
        recently_hit: bool,
    ) -> Vec<Override> {
        let listeners = REGISTRY.read().unwrap().drop_rule_listeners.clone();
        let mut overrides = Vec::new();
        for listener in listeners {
            overrides.extend(listener(host, wearer, source, recently_hit));
        }
        overrides
    }

    fn item_rule(
        &self,
        host: &dyn Host,
        wearer: EntityRef,
        slot: Context<'_>,
        stack: &ItemStack,
        source: &HurtSource<'_>,
        recently_hit: bool,
    ) -> DropRule {
        let behaviors = REGISTRY.read().unwrap().behaviors.clone();
        for behavior in behaviors {
            if behavior.matches(host, stack) {
                let rule = behavior.drop_rule(host, wearer, slot, stack, source, recently_hit);
                if rule != DropRule::Default {
                    return rule;
                }
            }
        }
        DropRule::Default
    }

    fn curio_drops(
        &self,
        host: &mut dyn ServerHost,
        wearer: EntityRef,
        source: &HurtSource<'_>,
        recently_hit: bool,
        drops: &mut Vec<ItemDrop>,
    ) -> Flow {
        let listeners = REGISTRY.read().unwrap().curio_drops_listeners.clone();
        for listener in listeners {
            if matches!(
                listener(host, wearer, source, recently_hit, drops),
                Flow::Cancel
            ) {
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }
}

impl Integrations for RuntimeIntegrations {
    fn wearer_random(&self) -> Option<WearerRandom> {
        Some(draw_wearer_random)
    }

    fn inputs(&self) -> Result<(Vec<ImcSlot>, Vec<crate::slots::ConfigSlot>), String> {
        let imc = REGISTRY.read().unwrap().imc_slots.clone();
        let common = config::common_slots()?;
        Ok((imc, common))
    }

    fn conditions(&self, root: &Value) -> Result<bool, String> {
        let mods = self.loaded_mods.read().unwrap();
        eval_conditions(root, &mods)
    }

    fn predicates<'a>(&'a self, host: &'a dyn Host, registry: &mut Predicates<'a, EntityRef, ItemStack>) {
        let entries = REGISTRY.read().unwrap().predicates.clone();
        for (id, func) in entries {
            registry.register(&id, move |test| func(host, test));
        }
    }

    fn has_curio(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        let behaviors = REGISTRY.read().unwrap().behaviors.clone();
        behaviors.iter().any(|b| b.matches(host, stack))
    }

    fn can_equip(&self, host: &dyn Host, test: &SlotResult<'_, EntityRef, ItemStack>) -> bool {
        let behaviors = REGISTRY.read().unwrap().behaviors.clone();
        behaviors
            .into_iter()
            .filter(|b| b.matches(host, test.stack))
            .all(|b| b.can_equip(host, test))
    }

    fn event(
        &self,
        host: &dyn Host,
        test: &SlotResult<'_, EntityRef, ItemStack>,
        initial: EquipResult,
    ) -> EquipResult {
        let listeners = REGISTRY.read().unwrap().equip_listeners.clone();
        let mut result = initial;
        for listener in listeners {
            result = listener(host, test, result);
        }
        result
    }

    fn unequip_event(
        &self,
        host: &dyn Host,
        wearer: EntityRef,
        ctx: Context<'_>,
        stack: Option<&ItemStack>,
        result: &mut Option<EquipResult>,
    ) {
        let listeners = REGISTRY.read().unwrap().unequip_listeners.clone();
        for listener in listeners {
            *result = listener(host, wearer, ctx, stack, *result);
        }
    }

    fn can_unequip(
        &self,
        host: &dyn Host,
        wearer: EntityRef,
        ctx: Context<'_>,
        stack: &ItemStack,
    ) -> bool {
        let behaviors = REGISTRY.read().unwrap().behaviors.clone();
        behaviors
            .into_iter()
            .filter(|b| b.matches(host, stack))
            .all(|b| b.can_unequip(host, wearer, ctx, stack))
    }
}
