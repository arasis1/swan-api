//! KubeJS 2101.7.2-build.381 KubeRecipe.getOrCreateId and RecipesKubeEvent.takeId.
use super::{BuilderStep, Edit, Error, SchemaCall, SchemaProvider, event::resource_id, filter, remove};
use mod_api::serde_json::Value;
use std::collections::{HashMap, HashSet};

#[path = "json_hash.rs"]
mod json_hash;
#[cfg(test)]
#[path = "id_tests.rs"]
mod tests;

/// js.id can differ from the JSON serializer. For a null/empty unique ID
/// (or ignore_custom_unique_recipe_ids), supply the exact Gson member names
/// in depth-first encounter order, including type, excluding the source marker.
/// For unchanged event.custom JSON, None uses the retained source order.
/// A serde_json map's iteration order is not evidence of Gson insertion order.
pub struct CreateId {
    pub serialization_type: String,
    pub unique: Option<String>,
    pub json_keys: Option<Vec<String>>,
}

/// A provider chooses its own counter scope and key. Nothing survives a reload.
#[derive(Clone, Default)]
pub struct ProviderIdCounters {
    next: HashMap<(String, String), u32>,
}

impl ProviderIdCounters {
    pub fn next_index(&mut self, scope: &str, key: &str) -> Result<u32, String> {
        let next = self.next.entry((scope.to_owned(), key.to_owned())).or_default();
        let index = *next;
        *next = index.checked_add(1).ok_or("provider recipe counter exhausted")?;
        Ok(index)
    }
}

/// Construct once at beforeScriptsLoaded and share across all scripts in that reload.
pub struct ServerRecipeIds {
    outputs_edited: bool,
    globals: std::sync::Arc<super::arrays::Bindings>,
    taken: Option<HashSet<String>>,
    counters: ProviderIdCounters,
    generated: HashSet<String>,
    ignore_custom: bool,
}

impl ServerRecipeIds {
    /// With partial authority, defer takeId to the winning
    /// overlay. Provider overrides and explicit IDs still resolve immediately.
    pub fn delegated_only() -> Self {
        Self {
            taken: None, counters: ProviderIdCounters::default(), generated: HashSet::new(),
            outputs_edited: false,
            ignore_custom: false, globals: Default::default(),
        }
    }

    /// Supply the entire accepted originalRecipes map before ANY script runs.
    /// The owner must have complete server authority for this snapshot.
    pub fn new(originals: &[filter::Candidate<'_>], ignore_custom: bool) -> Result<Self, String> {
        let mut taken = HashSet::new();
        for row in originals {
            if row.state != filter::State::Original || !resource_id(row.original_id)
                || !taken.insert(row.original_id.to_owned())
            {
                return Err(format!("invalid initial originalRecipes entry {}", row.original_id));
            }
        }
        Ok(Self { taken: Some(taken), ignore_custom, ..Self::delegated_only() })
    }

    /// First pass. The caller owns listener admission and must not publish the
    /// recipe side of a script if its other registrations cannot be bound.
    pub fn load_script(&mut self, source: String) -> Result<super::listeners::Script, Error> {
        self.load_script_with_inventory(source, None, None)
    }

    pub(crate) fn load_script_with_inventory(&mut self, mut source: String,
        loaded: Option<&HashSet<String>>, item_ids: Option<&[String]>)
        -> Result<super::listeners::Script, Error>
    {
        let mut cursor = super::Cursor::new(&source);
        cursor.globals = self.globals.clone();
        let mut guarded_tags = cursor.server_declarations(loaded, item_ids)?;
        let offset = cursor.pos;
        let mut globals = cursor.globals;
        let (mut bindings, mixed) = super::listeners::separate(&mut source, offset)?;
        if let Some(declarations) = mixed {
            // Re-evaluate the whole declaration stream from the previous
            // file's snapshot, not from an already-mutated prefix.
            let mut all = super::Cursor::new(&declarations);
            all.globals = self.globals.clone();
            guarded_tags = all.server_declarations(loaded, item_ids)?;
            all.skip()?;
            if !all.remaining().is_empty() {
                return Err(all.error("unsupported statement between server listeners"));
            }
            globals = all.globals;
        }
        if !guarded_tags.is_empty() {
            // The declaration pass preserves byte offsets, even for same-line registrations.
            bindings.extend(guarded_tags);
            bindings.sort_by_key(|binding| binding.start);
        }
        self.globals = globals;
        Ok(super::listeners::Script { source, offset, bindings })
    }

    pub(crate) fn with_startup(globals: super::Globals) -> Self {
        Self { globals: globals.0, ..Self::delegated_only() }
    }

    pub(crate) fn globals(&self) -> super::Globals {
        super::Globals(self.globals.clone())
    }

    pub fn into_globals(self) -> super::Globals {
        super::Globals(self.globals)
    }

    /// Supply surviving originals for filters. The callback must return the
    /// original Rhino SourceLine (source, line) for a given statement, or fail.
    /// It is only consulted for JSON fallback. Commit reservations atomically.
    pub fn compile(&mut self, source: &str, originals: &[filter::Candidate<'_>],
        filters: &impl filter::Provider, schemas: &dyn SchemaProvider,
        info: impl FnMut(usize, &str) -> Result<(), Error>,
        source_line: impl Fn(usize) -> Result<(String, i32), String>,
    ) -> Result<Vec<Edit>, Error> {
        self.compile_callbacks(super::Cursor::new(source), originals, filters, schemas, info, source_line)
    }

    /// Second pass over a loaded script, sharing globals and ID reservations
    /// across the reload. Non-recipe bindings are never executed here.
    pub fn compile_loaded(&mut self, script: &super::listeners::Script,
        originals: &[filter::Candidate<'_>], filters: &impl filter::Provider, schemas: &dyn SchemaProvider,
        info: impl FnMut(usize, &str) -> Result<(), Error>,
        source_line: impl Fn(usize) -> Result<(String, i32), String>,
    ) -> Result<Vec<Edit>, Error> {
        self.compile_loaded_with_inventory(script, None, originals, filters, schemas, info, source_line)
    }

    pub(crate) fn compile_loaded_with_inventory(&mut self, script: &super::listeners::Script,
        item_ids: Option<&[String]>, originals: &[filter::Candidate<'_>],
        filters: &impl filter::Provider, schemas: &dyn SchemaProvider,
        info: impl FnMut(usize, &str) -> Result<(), Error>,
        source_line: impl Fn(usize) -> Result<(String, i32), String>,
    ) -> Result<Vec<Edit>, Error> {
        let mut cursor = super::Cursor::new(&script.source);
        cursor.pos = script.offset;
        cursor.item_ids = item_ids;
        self.compile_callbacks(cursor, originals, filters, schemas, info, source_line)
    }

    fn compile_callbacks(&mut self, mut cursor: super::Cursor<'_>,
        originals: &[filter::Candidate<'_>], filters: &impl filter::Provider, schemas: &dyn SchemaProvider,
        info: impl FnMut(usize, &str) -> Result<(), Error>,
        source_line: impl Fn(usize) -> Result<(String, i32), String>,
    ) -> Result<Vec<Edit>, Error> {
        if originals.iter().any(|r| r.state != filter::State::Original
            || self.taken.as_ref().is_some_and(|taken| !taken.contains(r.original_id))) {
            return Err(Error { line: 1, message: "original outside server recipe snapshot".into() });
        }
        let mut allocation = Allocation {
            outputs_edited: self.outputs_edited,
            server: self, pending: HashSet::new(), counters: self.counters.clone(), source_line: &source_line,
        };
        cursor.globals = self.globals.clone();
        let edits = remove::resolve(&mut cursor, originals, filters, Some(schemas), info, Some(&mut allocation))?;
        // Only takeId reserves names. Keep the entire addition queue until
        // applyChanges, including repeated explicit IDs across callbacks.
        let Allocation { pending, counters, outputs_edited, .. } = allocation;
        self.outputs_edited = outputs_edited;
        self.counters = counters;
        self.globals = cursor.globals;
        self.generated.extend(pending);
        Ok(edits)
    }
}

pub(super) struct Allocation<'a> {
    pub(super) outputs_edited: bool,
    server: &'a ServerRecipeIds,
    counters: ProviderIdCounters,
    pending: HashSet<String>,
    source_line: &'a dyn Fn(usize) -> Result<(String, i32), String>,
}

// RecipesKubeEvent.takeId starts with the unsuffixed name and then _2.
pub(crate) fn available_id(base: &str, occupied: impl Fn(&str) -> bool) -> String {
    let mut id = base.to_owned();
    let mut suffix = 2;
    while occupied(&id) {
        id = format!("{base}_{suffix}");
        suffix += 1;
    }
    id
}

impl Allocation<'_> {
    pub(super) fn crafting(&mut self, serializer: String, json: String, line: usize) -> Result<Edit, String> {
        let body: Value = mod_api::serde_json::from_str(&json).map_err(|e| e.to_string())?;
        let result = body["result"]["id"].as_str().ok_or("missing crafting result id")?;
        // Both crafting schemas use only ItemStackComponent(result). The
        // prefix comes from getSerializationTypeFunction after actions.
        let (ns, path) = result.split_once(':').ok_or("missing result namespace")?;
        let prefix = serializer.split_once(':').ok_or("missing crafting namespace")?.0;
        let mut unique = String::new();
        for part in [ns, path].into_iter().skip(usize::from(matches!(ns, "minecraft" | "kubejs"))) {
            // UniqueIdBuilder.append(ResourceLocation) and build() on ASCII resource IDs.
            for word in part.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
                if !unique.is_empty() { unique.push('_'); }
                unique.push_str(word);
            }
        }
        let base = if self.server.ignore_custom || unique.is_empty() {
            let (source, number) = (self.source_line)(line)?;
            let hash = json_hash::crafting(body, &json, &source, number)?;
            format!("{prefix}:kjs/{hash}")
        } else {
            format!("{prefix}:kjs/{unique}")
        };
        Ok(self.finish(base, serializer, json, line))
    }

    fn finish(&mut self, base: String, serializer: String, json: String, line: usize) -> Edit {
        let Some(taken) = &self.server.taken else {
            return Edit::PendingJson { base, json, line };
        };
        let id = self.take_id(&base, taken);
        Edit::Add(super::Recipe { id, serializer, json, line })
    }

    pub(super) fn custom(&mut self, provider: &dyn SchemaProvider, serializer: &str,
        mut json: String, line: usize) -> Result<Edit, String>
    {
        // RecipesKubeEvent.parseJson deserializes the supplied object directly.
        // Validate schema components without replacing the original object
        // with an encoder's reordered fields or omitted defaults.
        let (body, order) = json_hash::custom_body(&mut json)?;
        let spec = if provider.raw_json_id(serializer) {
            CreateId { serialization_type: serializer.into(), unique: None, json_keys: None }
        } else {
            let call = SchemaCall {
                schema: serializer.into(), id: String::new(), line, deserialize: true,
                fields: body.as_object().ok_or("expected custom recipe object")?.clone(),
            };
            provider.encode(&call)?;
            provider.create_id(&call, &[], &body, self.server.ignore_custom)?
        };
        let base = self.base(spec, &body, Some(order), line)?;
        super::crafting::vanilla_slots(serializer, &mut json)?;
        Ok(self.finish(base, serializer.into(), json, line))
    }

    pub(super) fn allocate(&mut self, provider: &dyn SchemaProvider, call: &SchemaCall,
        steps: &[BuilderStep], body: &Value) -> Result<Edit, String>
    {
        let line = call.line;
        let serializer = body["type"].as_str().ok_or("missing serializer")?.to_owned();
        // An override owns the entire ID. It neither queries nor reserves takeId.
        if let Some(id) = provider.direct_id(call, steps, body, &mut self.counters)? {
            if !resource_id(&id) {
                return Err(format!("invalid provider recipe id {id:?}"));
            }
            return Ok(Edit::Add(super::Recipe { id, serializer, json: body.to_string(), line }));
        }
        let spec = provider.create_id(call, steps, body, self.server.ignore_custom)?;
        let base = self.base(spec, body, None, line)?;
        Ok(self.finish(base, serializer, body.to_string(), line))
    }

    fn base(&self, spec: CreateId, body: &Value, source_keys: Option<Vec<String>>, line: usize)
        -> Result<String, String>
    {
        if !resource_id(&spec.serialization_type) {
            return Err("invalid serialization type function id".into());
        }
        let namespace = spec.serialization_type.split_once(':').unwrap().0;
        let path = match spec.unique.filter(|s| !self.server.ignore_custom && !s.is_empty()) {
            Some(s) => s.replace(':', "_"),
            None => {
                let keys = spec.json_keys.or(source_keys).ok_or("missing original JSON member order")?;
                let (source, line) = (self.source_line)(line)?;
                json_hash::unique(body, keys, &source, line)?
            }
        };
        let base = format!("{namespace}:kjs/{path}");
        if !resource_id(&base) {
            return Err(format!("invalid generated recipe id {base:?}"));
        }
        Ok(base)
    }

    fn take_id(&mut self, base: &str, taken: &HashSet<String>) -> String {
        // The Java parallel stream serializes takeId under a monitor. Use
        // entry order here, without claiming a fixed Java thread schedule.
        let id = available_id(base, |id| taken.contains(id) || self.server.generated.contains(id)
            || self.pending.contains(id));
        self.pending.insert(id.clone());
        id
    }
}
