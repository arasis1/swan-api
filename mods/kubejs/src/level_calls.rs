//! Compiled callbacks supplied by server scripts. Consumers choose the table,
//! key and level. No script text is interpreted while the world is ticking.
use std::sync::Mutex;
use crate::recipes::Globals;

pub type Pos = [i32; 3];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Op {
    ToggleIf { pos: Pos, active: bool },
    Set { pos: Pos, block: String },
    OnPlaced { pos: Pos },
    SetIfPresent { pos: Pos, field: String, value: i32, mark_changed: bool },
}

/// A view of the exact level passed to the callback by its event owner.
/// Missing blocks/entities are errors. Only a missing optional field is skipped.
pub trait Level {
    fn active(&mut self, pos: Pos) -> Result<bool, String>;
    fn toggle_activation(&mut self, pos: Pos) -> Result<(), String>;
    fn set_block(&mut self, pos: Pos, block: &str) -> Result<(), String>;
    fn on_placed(&mut self, pos: Pos) -> Result<(), String>;
    fn set_if_present(&mut self, pos: Pos, field: &str, value: i32, mark_changed: bool) -> Result<(), String>;
}

/// General entity listeners run after item-targeted handlers. Resolve their
/// bodies at reload time and retain the registered order in the live snapshot.
pub type EntityCallback = fn(&mut dyn mod_api::ServerHost, mod_api::PlayerRef,
    &mod_api::EntityInteractEvent<'_>) -> Result<(), String>;
type Compiler = fn(&str, i32, &crate::recipes::listeners::Function) -> Option<EntityCallback>;
static COMPILERS: Mutex<Vec<(&'static str, Compiler)>> = Mutex::new(Vec::new());

pub fn register_entity_compiler(owner: &'static str, compile: Compiler) {
    let mut compilers = COMPILERS.lock().unwrap();
    compilers.retain(|(id, _)| *id != owner);
    compilers.push((owner, compile));
}

pub(crate) fn compile_entity(path: &str, priority: i32,
    f: &crate::recipes::listeners::Function) -> Result<Option<EntityCallback>, String>
{
    let mut result = None;
    for (_, compile) in COMPILERS.lock().unwrap().clone() {
        if let Some(callback) = compile(path, priority, f) {
            if result.replace(callback).is_some() {
                return Err("multiple consumers for ItemEvents.entityInteracted".into());
            }
        }
    }
    Ok(result)
}

pub fn entity_interacted(host: &mut dyn mod_api::ServerHost, player: mod_api::PlayerRef,
    event: &mod_api::EntityInteractEvent<'_>)
{
    let callbacks = LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|snapshot| snapshot.entity_callbacks.clone());
    if let Some(callbacks) = callbacks {
        for callback in callbacks.iter() {
            if let Err(reason) = callback(host, player, event) {
                eprintln!("[KubeJS] ItemEvents.entityInteracted: {reason}");
            }
        }
    }
}

pub fn native_entity_interact(host: &mut dyn mod_api::ServerHost, player: mod_api::PlayerRef,
    event: &mod_api::EntityInteractEvent<'_>) -> Option<mod_api::InteractionResult>
{
    let handlers = LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.native_interactions.clone();
    crate::native_events::dispatch(&handlers, host, player, event)
}

pub(crate) fn effect_expired(host: &dyn mod_api::Host, event: &mod_api::MobEffectExpiredEvent) {
    let handlers = LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|snapshot| snapshot.expiries.clone());
    if let Some(handlers) = handlers {
        for callback in handlers.iter() { callback(host, event); }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Snapshot {
    pub globals: Globals,
    pub events: crate::server_events::Programs,
    pub callbacks: crate::server_events::Callbacks,
    pub successes: std::collections::HashSet<String>,
    pub entity_callbacks: std::sync::Arc<[EntityCallback]>,
    pub native_interactions: std::sync::Arc<[crate::native_events::Handler]>,
    pub native_groups: crate::native_events::Groups,
    pub expiries: std::sync::Arc<[crate::native_events::OnExpiry]>,
    pub item_tags: std::sync::Arc<[crate::recipes::item_tags::Op]>,
    pub block_tags: std::sync::Arc<[crate::recipes::item_tags::Op]>,
    pub fluid_tags: std::sync::Arc<[crate::recipes::item_tags::Op]>,
    pub registry_events: std::sync::Arc<crate::recipes::item_tags::RegistryEvents>,
    pub output_plan: Option<std::sync::Arc<crate::recipe_providers::OutputPlan>>,
    pub removed_categories: std::sync::Arc<std::collections::BTreeSet<String>>,
    pub removed_item_entries: std::sync::Arc<[crate::recipes::viewer_entries::ItemFilter]>,
}
static LIVE: Mutex<Option<Snapshot>> = Mutex::new(None);

pub fn output_plan() -> Option<std::sync::Arc<crate::recipe_providers::OutputPlan>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|s| s.output_plan.clone())
}

pub fn item_tag_operations() -> std::sync::Arc<[crate::recipes::item_tags::Op]> {
    tag_operations(crate::recipes::item_tags::Registry::Item)
}

pub fn registry_events() -> std::sync::Arc<crate::recipes::item_tags::RegistryEvents> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|s| s.registry_events.clone()).unwrap_or_default()
}

pub fn tag_operations(kind: crate::recipes::item_tags::Registry) -> std::sync::Arc<[crate::recipes::item_tags::Op]> {
    use crate::recipes::item_tags::Registry;
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| match kind {
        Registry::Item => s.item_tags.clone(),
        Registry::Block => s.block_tags.clone(),
        Registry::Fluid => s.fluid_tags.clone(),
        Registry::Named(_) => unreachable!("named tags require the current registry inventory"),
    }).unwrap_or_default()
}

pub(crate) fn viewer_removals() -> Option<crate::viewer::Removals> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(crate::viewer::Removals::from_snapshot)
}

/// Ordered server ItemData.removedEntries predicates. Item tags alone cannot
/// distinguish component variants of a single base item.
pub fn removed_item_entries() -> std::sync::Arc<[crate::recipes::viewer_entries::ItemFilter]> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|s| s.removed_item_entries.clone()).unwrap_or_default()
}

/// The server half of RecipeViewerData.collect. Category IDs are a set.
pub fn removed_categories() -> std::sync::Arc<std::collections::BTreeSet<String>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|s| s.removed_categories.clone()).unwrap_or_default()
}

pub(crate) fn native_group(class: &str) -> Option<std::sync::Arc<crate::native_events::Group>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.native_groups.get(class).cloned()
}

pub(crate) fn callbacks() -> crate::server_events::Callbacks {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .map(|s| s.callbacks.clone()).unwrap_or_default()
}

pub(crate) fn event_program(name: &str) -> Option<crate::server_events::Program> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.events.get(name).cloned()
}

pub fn globals() -> Result<Globals, String> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|s| s.globals.clone())
        .ok_or_else(|| "no server scripts published".to_owned())
}

pub fn item_entity_succeeded(item: &str) -> bool {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref()
        .is_some_and(|s| s.successes.contains(item))
}

pub(crate) fn publish(next: Option<Snapshot>) {
    *LIVE.lock().unwrap_or_else(|p| p.into_inner()) = next;
}

/// A missing entry in a defined table is a normal no-op. An unbound global is
/// an error. Release the publication lock before any level access or callbacks.
pub fn invoke(table: &str, key: &str, level: &mut (impl Level + ?Sized)) -> Result<bool, String> {
    let Some(plan) = globals()?.level_plan(table, key)? else { return Ok(false) };
    for op in plan.iter() {
        match op {
            Op::ToggleIf { pos, active } => {
                if level.active(*pos)? == *active { level.toggle_activation(*pos)?; }
            }
            Op::Set { pos, block } => level.set_block(*pos, block)?,
            Op::OnPlaced { pos } => level.on_placed(*pos)?,
            Op::SetIfPresent { pos, field, value, mark_changed } =>
                level.set_if_present(*pos, field, *value, *mark_changed)?,
        }
    }
    Ok(true)
}
