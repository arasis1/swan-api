//! Recipe owners publish immutable constructors at startup. The active
//! providers and their original recipe tables are selected per server reload.
use crate::recipes::{BuilderStep, ProviderIdCounters, SchemaCall, SchemaProvider};
use mod_api::{Host, ServerReloadContext, serde_json::Value};
use std::{collections::{BTreeMap, HashSet}, sync::{Arc, Mutex}};

#[path = "recipe_outputs.rs"]
mod outputs;
pub use outputs::OutputPlan;
pub(crate) use outputs::Mutation;

// stage_world_tables calls overlay_files (infallible) then the fallible
// registered_load_conditions on the same thread, before any table is installed.
thread_local! {
    static FILTER_ERROR: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

pub fn stage_filter_result(result: Result<(), String>) { FILTER_ERROR.set(result.err()); }

pub fn check_filter_result() -> Result<(), String> {
    FILTER_ERROR.take().map_or(Ok(()), |e| Err(format!("KubeJS recipe filter: {e}")))
}

pub struct Provider {
    pub owner: &'static str,
    pub serializer: &'static str,
    pub schema: &'static (dyn SchemaProvider + Sync),
    /// Production recipes after the owner's load conditions, before scripts.
    pub originals: fn() -> Vec<(String, Value)>,
}

pub type IngredientMatcher =
    fn(&Value, &str, &std::collections::HashMap<String, HashSet<String>>) -> Result<bool, String>;

pub struct IngredientProvider {
    pub owner: &'static str,
    pub kind: &'static str,
    pub matches: IngredientMatcher,
}

type DynamicSchema = Arc<dyn SchemaProvider + Send + Sync>;
type Factory = fn(&dyn Fn(&str) -> bool) -> DynamicSchema;
#[derive(Clone, Default)]
struct Registration {
    fallback: Option<&'static Provider>,
    explicit: Option<(&'static Provider, Option<Factory>)>,
}
type Registrations = BTreeMap<&'static str, Registration>;
type IngredientRegistrations = BTreeMap<&'static str, &'static IngredientProvider>;
static REGISTERED: Mutex<Registrations> = Mutex::new(BTreeMap::new());
static INGREDIENTS: Mutex<IngredientRegistrations> = Mutex::new(BTreeMap::new());

/// Call from Hooks::register. Registers a custom ingredient matcher for KubeJS input filters.
pub fn register_ingredient(provider: &'static IngredientProvider) -> Result<(), String> {
    let mut all = INGREDIENTS.lock().unwrap_or_else(|p| p.into_inner());
    let existing = *all.entry(provider.kind).or_insert(provider);
    if !std::ptr::eq(existing, provider) {
        return Err(format!("duplicate ingredient provider for {}", provider.kind));
    }
    Ok(())
}

/// Match a canonical item id or `#tag` against a KubeJS input selector using the active tag overlay.
pub fn matches_ingredient_key(
    key: &str,
    selector: &str,
    tags: &std::collections::HashMap<String, HashSet<String>>,
) -> bool {
    crate::recipes::replacement::intersects(key, selector, tags)
}

/// Call from Hooks::register. No instance paths or live recipe data are shared.
pub fn register(provider: &'static Provider) -> Result<(), String> {
    insert(provider, None)
}

/// Register the original serializer's UnknownKubeRecipe lookups. Its schema
/// identifies raw JSON via raw_json_id. While enabled, this owner supplies
/// originals exactly once, even when an addon supplies the component schema.
pub fn register_fallback(provider: &'static Provider) -> Result<(), String> {
    let mut all = REGISTERED.lock().unwrap_or_else(|p| p.into_inner());
    let existing = all.entry(provider.serializer).or_default().fallback.get_or_insert(provider);
    if !std::ptr::eq(*existing, provider) {
        return Err(format!("duplicate fallback recipe provider for {}", provider.serializer));
    }
    Ok(())
}

/// Select the owner's schema once per active snapshot, before reading scripts.
pub fn register_dynamic(provider: &'static Provider, factory: Factory) -> Result<(), String> {
    insert(provider, Some(factory))
}

fn insert(provider: &'static Provider, factory: Option<Factory>) -> Result<(), String> {
    let mut all = REGISTERED.lock().unwrap_or_else(|p| p.into_inner());
    let (existing, previous) = *all.entry(provider.serializer).or_default().explicit.get_or_insert((provider, factory));
    let same_factory = match (previous, factory) {
        (None, None) => true,
        (Some(a), Some(b)) => std::ptr::fn_addr_eq(a, b),
        _ => false,
    };
    if !std::ptr::eq(existing, provider) || !same_factory {
        return Err(format!("duplicate recipe provider for {}", provider.serializer));
    }
    Ok(())
}

#[derive(Clone)]
struct Selected {
    source: &'static Provider,
    schema: &'static (dyn SchemaProvider + Sync),
    dynamic: Option<DynamicSchema>,
}

#[derive(Clone, Default)]
pub(crate) struct Active(
    BTreeMap<&'static str, Selected>,
    BTreeMap<&'static str, &'static IngredientProvider>,
);

impl Active {
    pub fn for_host(host: &dyn Host) -> Self {
        Self::for_enabled(&|id| host.on(id))
    }

    pub(crate) fn for_enabled(enabled: &dyn Fn(&str) -> bool) -> Self {
        // Release the registry lock before calling either host or owner code.
        let providers = REGISTERED.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let ingredients = INGREDIENTS.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Self(
            providers.into_iter().filter_map(|(name, registration)| {
                let source = registration.fallback.filter(|p| enabled(p.owner));
                let (provider, factory) = registration.explicit.filter(|(p, _)| enabled(p.owner))
                    .or_else(|| source.map(|p| (p, None)))?;
                Some((name, Selected {
                    source: source.unwrap_or(provider),
                    schema: provider.schema,
                    dynamic: factory.map(|select| select(enabled)),
                }))
            }).collect(),
            ingredients.into_iter().filter(|(_, p)| enabled(p.owner)).collect(),
        )
    }

    pub(crate) fn ingredient(&self, kind: &str) -> Option<IngredientMatcher> {
        self.1.get(kind).map(|p| p.matches)
    }

    pub fn table<'a>(&'a self, context: Option<&'a ServerReloadContext>) -> Result<Table<'a>, String> {
        let mut rows = BTreeMap::new();
        for selected in self.0.values() {
            let p = selected.source;
            for (id, json) in (p.originals)() {
                let key = mod_api::Identifier::parse(&id).map_err(|_| format!("invalid recipe id {id}"))?;
                if context.is_some_and(|ctx| ctx.read(&key).is_some()) {
                    return Err(format!("{id}: external recipe overrides a delegated original"));
                }
                if json["type"].as_str() != Some(p.serializer) || rows.insert(id.clone(), json).is_some() {
                    return Err(format!("invalid or duplicate original {id} from {}", p.owner));
                }
            }
        }
        Ok(Table { active: self, rows, outputs: Default::default(), typed_outputs: Default::default(),
            types: Default::default(),
            ids: Default::default(), remove_all: Default::default(), match_json: true,
            loaded: None, item_ids: None })
    }
}

pub(crate) struct Table<'a> {
    active: &'a Active,
    pub rows: BTreeMap<String, Value>,
    types: std::cell::RefCell<HashSet<String>>,
    ids: std::cell::RefCell<HashSet<String>>,
    remove_all: std::cell::Cell<bool>,
    outputs: std::cell::RefCell<HashSet<String>>,
    typed_outputs: std::cell::RefCell<BTreeMap<String, HashSet<String>>>,
    pub(crate) match_json: bool,
    pub(crate) loaded: Option<&'a HashSet<String>>,
    pub(crate) item_ids: Option<&'a [String]>,
}

impl Active {
    fn schema(&self, name: &str) -> Result<&dyn SchemaProvider, String> {
        let selected = self.0.get(name)
            .ok_or_else(|| format!("missing recipe schema provider for {name}"))?;
        Ok(match &selected.dynamic {
            Some(schema) => schema.as_ref(),
            None => selected.schema,
        })
    }
}

impl Table<'_> {
    pub(crate) fn output_filter(&self, filter: &Value) -> Result<(Option<String>, HashSet<String>), String> {
        use crate::recipes::filter::{Provider as _, Role};
        let one = filter.as_object().ok_or("expected a recipe selector")?;
        if one.len() != 1 + usize::from(one.contains_key("type")) {
            return Err("output removal only supports an optional recipe type".into());
        }
        let kind = one.get("type").map(|v| crate::recipes::filter::resource(
            v.as_str().ok_or("expected a literal recipe type")?)).transpose()?;
        // The aggregated removal sets hold qualified item IDs, not tag selectors.
        let output = &filter["output"];
        let entries = output.as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(output));
        if entries.iter().any(|v| !v.as_str().is_some_and(|id| id.contains(':') && mod_api::Identifier::parse(id).is_ok())) {
            return Err("expected qualified item output".into());
        }
        Ok((kind, self.bind(Role::Output, output)?))
    }

    fn schema(&self, name: &str) -> Result<&dyn SchemaProvider, String> {
        self.active.schema(name)
    }
}

impl SchemaProvider for Table<'_> {
    fn builder_method(&self, schema: &str, method: &str) -> Option<bool> {
        self.schema(schema).ok()?.builder_method(schema, method)
    }

    fn constructor(&self, name: &str, arity: usize) -> Result<Option<&[&str]>, String> {
        self.schema(name)?.constructor(name, arity)
    }

    fn encode(&self, call: &SchemaCall) -> Result<Value, String> {
        self.schema(&call.schema)?.encode(call)
    }

    fn encode_chain(&self, call: &SchemaCall, steps: &[BuilderStep]) -> Result<Value, String> {
        self.schema(&call.schema)?.encode_chain(call, steps)
    }

    fn direct_id(&self, call: &SchemaCall, steps: &[BuilderStep], body: &Value,
                 counters: &mut ProviderIdCounters) -> Result<Option<String>, String> {
        self.schema(&call.schema)?.direct_id(call, steps, body, counters)
    }

    fn create_id(&self, call: &SchemaCall, steps: &[BuilderStep], body: &Value,
                 ignore_custom: bool) -> Result<crate::recipes::CreateId, String> {
        self.schema(&call.schema)?.create_id(call, steps, body, ignore_custom)
    }

    fn raw_json_id(&self, serializer: &str) -> bool {
        self.schema(serializer).is_ok_and(|s| s.raw_json_id(serializer))
    }

    fn check_removal(&self, filter: &Value) -> Result<(), String> {
        if let Some(list) = filter.as_array() {
            // RecipeFilter.wrap calls optionalMapOf for exactly one entry.
            // A lone string inside a list produces ConstantFilter.TRUE, unlike
            // the same ID passed directly. Never expand this to added recipes.
            if list.len() == 1 && list[0].is_string() {
                self.remove_all.set(true);
                return Ok(());
            }
            let mut ids = self.ids.borrow_mut();
            for value in list {
                let id = value.as_str().ok_or("expected an array of recipe IDs")?;
                if id.starts_with('/') { return Err("unsupported pattern in recipe ID list".into()); }
                if id == "*" { self.remove_all.set(true); break; }
                if id != "-" { ids.insert(crate::recipes::filter::resource(id)?); }
            }
            return Ok(());
        }
        let one = filter.as_object().ok_or("expected a recipe selector")?;
        if one.contains_key("output") {
            let (kind, items) = self.output_filter(filter)?;
            // Union separate removals only within the same serializer scope.
            if let Some(kind) = kind {
                self.typed_outputs.borrow_mut().entry(kind).or_default().extend(items);
            } else {
                self.outputs.borrow_mut().extend(items);
            }
            return Ok(());
        }
        if one.len() != 1 { return Err("live removal requires a single recipe selector".into()); }
        if let Some(id) = one.get("id").and_then(Value::as_str) {
            // RecipeFilter.wrap calls ID.mc even for object selectors. The slash
            // in an unqualified path belongs to the path, not the namespace.
            self.ids.borrow_mut().insert(crate::recipes::filter::resource(id)?);
            return Ok(());
        }
        let kind = one.get("type").and_then(Value::as_str)
            .ok_or("expected a literal recipe type")?;
        if !kind.contains(':') || mod_api::Identifier::parse(kind).is_err() {
            return Err(format!("invalid recipe type {kind}"));
        }
        self.types.borrow_mut().insert(kind.to_owned());
        Ok(())
    }
}
