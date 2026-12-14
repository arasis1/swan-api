//! Finalize original-recipe filters and automatic custom recipe IDs
//! against the same condition-approved overlay, before the tables are built.
use super::{Active, HashSet, Table, Value, Arc};
use crate::recipe_files::publish::{Addition, Winners};
use crate::recipes::filter::{Candidate, Provider, Role};

impl Provider for Table<'_> {
    type Selector = HashSet<String>;

    fn bind(&self, role: Role, value: &Value) -> Result<Self::Selector, String> {
        if role != Role::Output { return Err("unbound input selector".into()); }
        let entries = value.as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(value));
        if entries.is_empty() { return Err("empty item output selector".into()); }
        let mut ids = HashSet::new();
        for entry in entries {
            let id = entry.as_str().ok_or("expected literal item output")?;
            if !id.contains(':') || mod_api::Identifier::parse(id).is_err() {
                return Err(format!("expected qualified item output, got {id}"));
            }
            ids.insert(id.to_owned());
        }
        Ok(ids)
    }

    fn matches(&self, recipe: &Candidate<'_>, _: Role, items: &Self::Selector) -> Result<bool, String> {
        self.active.schema(recipe.serializer)?.matches_output(recipe.json, items)
    }
}

pub(crate) enum Mutation {
    Remove(crate::recipes::filter::Filter<std::convert::Infallible>),
    Replace(Vec<crate::recipes::InputReplacement>),
    Rename { line: usize, input: String, suffix: String },
}

impl Table<'_> {
    pub(crate) fn output_plan(&self, immediate: Arc<Vec<(String, Vec<u8>)>>,
        deferred: Vec<Addition>, removed: Vec<String>,
        replacements: Vec<Mutation>) -> Option<Arc<OutputPlan>> {
        let items = self.outputs.take();
        let mut typed_outputs = self.typed_outputs.take();
        for scoped in typed_outputs.values_mut() {
            scoped.extend(items.iter().cloned());
        }
        let types = self.types.take();
        let ids = self.ids.take();
        let remove_all = self.remove_all.take();
        if !remove_all && items.is_empty() && typed_outputs.is_empty() && types.is_empty() && ids.is_empty()
            && immediate.is_empty() && deferred.is_empty() && replacements.is_empty() {
            return None;
        }
        Some(Arc::new(OutputPlan {
            active: self.active.clone(), items, typed_outputs, types, ids, remove_all, deferred, removed, replacements,
            added: immediate.iter().enumerate().map(|(i, (key, _))|
                (key.trim_start_matches("recipe/").to_owned(), i)).collect(),
            immediate, match_json: self.match_json, resolved: Default::default(),
        }))
    }
}

pub struct OutputPlan {
    active: Active,
    items: HashSet<String>,
    typed_outputs: std::collections::BTreeMap<String, HashSet<String>>,
    types: HashSet<String>,
    ids: HashSet<String>,
    remove_all: bool,
    deferred: Vec<Addition>,
    // Filled only after the complete overlay passed validation.
    resolved: std::sync::Mutex<Vec<Option<String>>>,
    removed: Vec<String>,
    replacements: Vec<Mutation>,
    added: std::collections::HashMap<String, usize>,
    immediate: Arc<Vec<(String, Vec<u8>)>>,
    match_json: bool,
}

impl OutputPlan {
    pub(crate) fn log_entries(&self) -> Vec<Option<(String, &[u8])>> {
        let resolved = self.resolved.lock().unwrap_or_else(|p| p.into_inner());
        self.deferred.iter().zip(resolved.iter()).map(|(entry, id)| {
            let bytes = match entry {
                Addition::Fixed(_, bytes) | Addition::Automatic(_, bytes) => bytes.as_slice(),
                Addition::Guarded(g) => g.recipe.json.as_bytes(),
            };
            id.as_ref().map(|id| (format!("recipe/{id}"), bytes))
        }).collect()
    }

    /// Consume only condition-approved, winning source files. The loader
    /// uses bare names for Minecraft. Never target an addition reusing an ID.
    pub fn resolve(&self, rows: impl IntoIterator<Item=(String, Value)>)
        -> Result<Vec<(String, Vec<u8>)>, String>
    {
        if self.deferred.iter().any(|a| matches!(a, Addition::Guarded(_))) {
            return Err("guarded output requires the current registry".into());
        }
        self.resolve_with_registry(rows, None, |_| false, |_| {})
    }

    pub fn has_replacements(&self) -> bool {
        self.replacements.iter().any(|op| !matches!(op, Mutation::Remove(_)))
    }

    pub fn needs_item_tags(&self) -> bool {
        self.has_replacements() || self.deferred.iter().any(|a| matches!(a, Addition::Guarded(g) if g.is_tag))
    }

    pub fn resolve_with_registry(&self, rows: impl IntoIterator<Item=(String, Value)>,
        tags: Option<&std::collections::HashMap<String, HashSet<String>>>,
        registered: impl Fn(&str) -> bool, warn: impl FnMut(&str))
        -> Result<Vec<(String, Vec<u8>)>, String>
    {
        let mut changes = Vec::new();
        let mut files = self.collect_files(rows, tags, registered, warn, &mut changes, &mut Vec::new())?;
        files.extend(changes);
        Ok(files)
    }

    /// Validate original mutations before appending the winning recipe layers.
    pub fn apply_to_layers(&self, rows: impl IntoIterator<Item=(String, Value)>,
        tags: Option<&std::collections::HashMap<String, HashSet<String>>>,
        registered: impl Fn(&str) -> bool, warn: impl FnMut(&str),
        layers: &mut Vec<(String, Vec<Vec<u8>>)>,
        validate: impl Fn(&str, Value) -> Result<(), String>) -> Result<(), String>
    {
        let mut changes = Vec::new();
        let mut resolved = Vec::with_capacity(self.deferred.len());
        let extra = self.collect_files(rows, tags, registered, warn, &mut changes, &mut resolved)?;
        for (key, _) in &extra {
            if !key.starts_with("recipe/") && layers.iter().any(|(id, _)| id == key) {
                return Err(format!("conflicting recipe overlay file {key}"));
            }
        }
        for (key, body) in &changes {
            let entry = mod_api::serde_json::from_slice(body).map_err(|e| e.to_string())?;
            validate(key.trim_start_matches("recipe/"), entry)?;
        }
        let updates: Vec<_> = changes.into_iter().chain(extra).collect();
        let mut positions: std::collections::HashMap<_, _> = updates.iter().enumerate()
            .map(|(i, (key, _))| (key.as_str(), i)).collect();
        let mut existing = vec![None; updates.len()];
        for (i, (key, stack)) in layers.iter_mut().enumerate() {
            if let Some(index) = positions.remove(key.as_str()) { existing[index] = Some(i); }
            // Horizon puts selected packs above native contributions. KubeJS
            // applies its added map after the winning originals are known.
            if let Some(&index) = key.strip_prefix("recipe/").and_then(|id| self.added.get(id)) {
                let body = &self.immediate[index].1;
                if stack.last() != Some(body) { stack.push(body.clone()); }
            }
        }
        for ((key, body), index) in updates.into_iter().zip(existing) {
            if let Some(i) = index { layers[i].1.push(body); }
            else { layers.push((key, vec![body])); }
        }
        *self.resolved.lock().unwrap_or_else(|p| p.into_inner()) = resolved;
        Ok(())
    }

    fn collect_files(&self, rows: impl IntoIterator<Item=(String, Value)>,
        tags: Option<&std::collections::HashMap<String, HashSet<String>>>,
        registered: impl Fn(&str) -> bool, mut warn: impl FnMut(&str),
        changes: &mut Vec<(String, Vec<u8>)>, resolved: &mut Vec<Option<String>>)
        -> Result<Vec<(String, Vec<u8>)>, String>
    {
        if self.has_replacements() && tags.is_none() {
            return Err("missing current item tags for replaceInput or findRecipes".into());
        }
        if self.deferred.is_empty() && self.replacements.is_empty() && !self.remove_all
            && self.ids.is_empty() && self.types.is_empty() && self.items.is_empty() && self.typed_outputs.is_empty() {
            return Ok(Vec::new());
        }
        let empty = std::collections::HashMap::new();
        let tags_for_inputs = tags.unwrap_or(&empty);
        // takeId sees all accepted originals, including removed and renamed
        // ones, but never a newly assigned explicit ID or rename destination.
        let rows = rows.into_iter().map(|(name, value)| {
            let id = if name.contains(':') { name } else { format!("minecraft:{name}") };
            (id, value)
        }).collect::<Vec<_>>();
        let mut taken = HashSet::new();
        if self.deferred.iter().any(|a| matches!(a, Addition::Automatic(..))) {
            taken.extend(self.removed.iter().cloned());
            for (id, value) in &rows {
                if !self.added.contains_key(id) && !id.split_once(':').unwrap().1.starts_with('_')
                    && value["type"].is_string() {
                    taken.insert(id.clone());
                }
            }
        }
        let mut winners = Winners::default();
        let item_exists = |id: &str| id != "minecraft:air" && registered(id);
        for addition in &self.deferred {
            let guard = match addition {
                Addition::Fixed(id, body) => {
                    resolved.push(Some(id.clone()));
                    winners.insert(id.clone(), body.clone(), &mut warn);
                    continue;
                }
                Addition::Automatic(base, body) => {
                    let id = crate::recipes::available_id(base, |id| taken.contains(id));
                    taken.insert(id.clone());
                    resolved.push(Some(id.clone()));
                    winners.insert(id, body.clone(), &mut warn);
                    continue;
                }
                Addition::Guarded(g) => g,
            };
            let exists = if guard.is_tag {
                let tags = tags.ok_or("missing current item tags for guarded output")?;
                tags.get(&guard.key).is_some_and(|ids| ids.iter().any(|id| item_exists(id)))
            } else { item_exists(&guard.key) };
            if !exists {
                resolved.push(None);
                warn(&guard.warning);
                continue;
            }
            let recipe = &guard.recipe;
            resolved.push(Some(recipe.id.clone()));
            winners.insert(recipe.id.clone(), recipe.json.as_bytes().to_vec(), &mut warn);
        }
        let added = |id: &str| self.added.contains_key(id) || winners.positions.contains_key(id);
        let mut remove = Vec::new();
        let renaming = self.replacements.iter().any(|op| matches!(op, Mutation::Rename { .. }));
        let mut published = std::collections::HashMap::new();
        for (id, mut recipe) in rows {
            let Some((_, path)) = id.split_once(':') else { unreachable!() };
            if path.starts_with('_') || self.added.contains_key(&id) { continue; }
            let Some(kind) = recipe.get("type").and_then(Value::as_str) else { continue };
            if !self.remove_all && !self.ids.contains(&id) && !self.types.contains(kind)
                && !self.matches(kind, &recipe).map_err(|e| format!("{id}: {e}"))? {
                if self.replacements.is_empty() { continue; }
                let tags = tags_for_inputs;
                let mut output = id.clone();
                let mut changed = false;
                let mut removed = false;
                for op in &self.replacements {
                    match op {
                        Mutation::Remove(filter) => {
                            let row = Candidate {
                                state: crate::recipes::filter::State::Original,
                                original_id: &id, id: &output, json: &recipe,
                                serializer: recipe["type"].as_str().unwrap(),
                            };
                            if filter.matches(&row, &())? {
                                removed = true;
                                break;
                            }
                        }
                        Mutation::Replace(rules) => {
                            changed |= crate::recipes::replacement::apply(&id, &mut recipe, rules, tags)
                                .map_err(|e| format!("{id}: {e}"))?;
                        }
                        Mutation::Rename { line, input, suffix } => {
                            if self.matches_input(&recipe, input, tags)
                                .map_err(|e| format!("findRecipes line {line}, {id}: {e}"))? {
                                output.push_str(suffix);
                            }
                        }
                    }
                }
                if !removed && renaming {
                    // Original-original merges are silent. A later unchanged
                    // original can also supersede an earlier renamed entry.
                    published.insert(output.clone(), changes.len());
                }
                if !removed && !added(&output) && (changed || output != id) {
                    // KubeRecipe.save on an existing recipe uses SourceLine.UNKNOWN.
                    recipe["_kubejs_changed_marker"] = mod_api::serde_json::json!({"source":"", "line":0});
                    let mut json = recipe.to_string();
                    crate::recipes::vanilla_slots(recipe["type"].as_str().unwrap(), &mut json)?;
                    changes.push((format!("recipe/{output}"), json.into_bytes()));
                }
                if !removed && output == id { continue; }
                // A new key alone would leave the old recipe visible.
            }
            // RecipeFilters interprets '*' as a glob. Only exact identifiers are legal here.
            if mod_api::Identifier::parse(&id).is_err() || id.contains('*') {
                return Err(format!("invalid source recipe ID {id}"));
            }
            if !added(&id) { remove.push(id); }
        }
        if renaming {
            let mut i = 0;
            changes.retain(|(key, _)| {
                let keep = published.get(key.trim_start_matches("recipe/")) == Some(&i);
                i += 1;
                keep
            });
            remove.retain(|id| !published.contains_key(id));
        }
        let mut files = winners.files;
        if !remove.is_empty() {
            let remove: Vec<_> = remove.into_iter().map(|id| mod_api::serde_json::json!({"id":id, "remove":true})).collect();
            let bytes = mod_api::serde_json::json!({"filters":remove}).to_string().into_bytes();
            files.push(("recipe_filter/kubejs:removed_originals".into(), bytes));
        }
        Ok(files)
    }

    fn matches_input(&self, recipe: &Value, input: &str,
        tags: &std::collections::HashMap<String, HashSet<String>>) -> Result<bool, String> {
        use crate::recipes::replacement;
        let raw = recipe["type"].as_str().ok_or("missing recipe type")?;
        let canonical;
        let kind = if raw.contains(':') { raw } else {
            canonical = format!("minecraft:{raw}");
            &canonical
        };
        if self.active.0.contains_key(kind) {
            let schema = self.active.schema(kind)?;
            if !self.match_json && schema.raw_json_id(kind) { return Ok(false); }
            return schema.matches_input(recipe, &|slot| replacement::matches_slot(slot, input, tags));
        }
        match replacement::matches_input(kind, recipe, input, tags)? {
            Some(hit) => Ok(hit),
            None if !self.match_json => Ok(false),
            None => Err(format!("missing schema or getIngredients for {kind}")),
        }
    }

    fn matches(&self, kind: &str, recipe: &Value) -> Result<bool, String> {
        let items = self.typed_outputs.get(kind).unwrap_or(&self.items);
        if items.is_empty() { return Ok(false); }
        if self.active.0.contains_key(kind) {
            let schema = self.active.schema(kind)?;
            if !self.match_json && schema.raw_json_id(kind) { return Ok(false); }
            return schema.matches_output(recipe, items);
        }
        match kind {
            // KubeJS minecraft schemas: a single ItemStackComponent output.
            "minecraft:crafting_shaped" | "minecraft:crafting_shapeless" |
            "minecraft:smelting" | "minecraft:blasting" | "minecraft:smoking" |
            "minecraft:campfire_cooking" | "minecraft:stonecutting" |
            "minecraft:smithing_transform" => {}
            // The 1.21.1 special schemas have no OUTPUT keys. Horizon also
            // represents dyes, tipped arrows and shulker recoloring as data.
            // Its brewing rules were not RecipeManager recipes in 1.21.1.
            "minecraft:smithing_trim" | "minecraft:crafting_decorated_pot" |
            "minecraft:crafting_special_armordye" | "minecraft:crafting_special_bannerduplicate" |
            "minecraft:crafting_special_bookcloning" | "minecraft:crafting_special_firework_rocket" |
            "minecraft:crafting_special_firework_star" | "minecraft:crafting_special_firework_star_fade" |
            "minecraft:crafting_special_mapcloning" | "minecraft:crafting_special_mapextending" |
            "minecraft:crafting_special_repairitem" | "minecraft:crafting_special_shielddecoration" |
            "minecraft:crafting_special_shulkerboxcoloring" | "minecraft:crafting_special_suspiciousstew" |
            "minecraft:crafting_special_tippedarrow" | "minecraft:crafting_dye" |
            "minecraft:crafting_imbue" | "minecraft:crafting_transmute" | "minecraft:brewing" => return Ok(false),
            // UnknownKubeRecipe only asks for getResultItem when enabled.
            _ if !self.match_json => return Ok(false),
            _ => return Err(format!("missing schema or getResultItem for {kind}")),
        }
        let stack = &recipe["result"];
        let item = stack["id"].as_str().or_else(|| stack.as_str()).ok_or("invalid item result")?;
        if item == "minecraft:air" || stack["count"].as_i64() == Some(0) { return Ok(false); }
        Ok(if item.contains(':') { items.contains(item) }
           else { items.contains(&format!("minecraft:{item}")) })
    }
}

#[test]
fn typed_removal_uses_the_same_output_role_for_delegated_and_external_originals() {
    use crate::recipes::{Edit, SchemaCall, SchemaProvider, ServerRecipeIds, filter::State};
    use mod_api::serde_json::{from_slice, json};
    struct Machine;
    impl SchemaProvider for Machine {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> { Ok(None) }
        fn encode(&self, _: &SchemaCall) -> Result<Value, String> { unreachable!() }
        fn matches_output(&self, recipe: &Value, items: &HashSet<String>) -> Result<bool, String> {
            Ok(items.contains(recipe["product"].as_str().ok_or("missing product")?))
        }
    }
    static OWNER: super::Provider = super::Provider {
        owner: "test", serializer: "test:machine", schema: &Machine, originals: Vec::new,
    };
    let mut active = Active::default();
    active.0.insert(OWNER.serializer, (&OWNER, None));
    let table = active.table(None).unwrap();
    let rows = [
        ("addon:hit", json!({"type":"test:machine","product":"a:out"})),
        ("test:keep", json!({"type":"test:machine","product":"a:other","result":{"id":"a:out"}})),
        ("test:unrelated", json!({"type":"test:unknown","product":"a:out"})),
    ];
    let originals = rows.iter().map(|(id, json)| Candidate {
        original_id: id, id, json, serializer: json["type"].as_str().unwrap(), state: State::Original,
    }).collect::<Vec<_>>();
    let edits = ServerRecipeIds::delegated_only().compile(
        "ServerEvents.recipes(e=>{e.remove({output:'a:out',type:'test:machine'})})",
        &originals, &table, &table, |_, _| Ok(()), |_| unreachable!(),
    ).unwrap();
    let [Edit::Remove { original_ids, .. }] = edits.as_slice() else { panic!("{edits:?}") };
    assert_eq!(original_ids, &["addon:hit"]);
    let plan = table.output_plan(Arc::default(), vec![], vec![], vec![]).unwrap();
    let files = plan.resolve(rows.map(|(id, json)| (id.to_owned(), json))).unwrap();
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap(),
        json!({"filters":[{"id":"addon:hit","remove":true}]}));
}

#[test]
fn replace_input_expands_ids_and_resolves_against_each_reload() {
    use crate::recipes::{Edit, compile_with_originals};
    use mod_api::serde_json::{from_slice, json};
    let source = r#"ServerEvents.recipes(e => {
        const ids = ['one', 't:two', 't:added'];
        ids.forEach(id => {
            e.replaceInput({id: id}, '#t:source', 't:middle');
        });
        e.replaceInput('one', 't:middle', '#t:end');
    })"#;
    let rules = compile_with_originals(source, &[], &()).unwrap().into_iter().map(|edit| {
        let Edit::ReplaceInput(rule) = edit else { panic!("unexpected edit") };
        Mutation::Replace(vec![rule])
    }).collect::<Vec<_>>();
    assert_eq!(rules.len(), 4);
    let active = Active::default();
    let added = Arc::new(vec![("recipe/t:added".to_owned(), br#"{"type":"t:added"}"#.to_vec())]);
    let plan = active.table(None).unwrap().output_plan(added, vec![], vec![], rules).unwrap();
    let rows = ["one", "t:two", "t:added", "t:other"].map(|id| {
        (id.to_owned(), json!({"type":"minecraft:crafting_shaped", "key":{"X":{"tag":"t:slot"}}}))
    });
    let mut tags = std::collections::HashMap::from([("t:slot".into(), HashSet::from(["t:item".into()]))]);
    assert!(plan.resolve_with_registry(rows.clone(), Some(&tags), |_| true, |_| {}).unwrap().is_empty());
    tags.insert("t:source".into(), HashSet::from(["t:item".into()]));
    let files = plan.resolve_with_registry(rows, Some(&tags), |_| true, |_| {}).unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].0, "recipe/minecraft:one");
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap()["key"]["X"], "#t:end");
    assert_eq!(files[1].0, "recipe/t:two");
    assert_eq!(from_slice::<Value>(&files[1].1).unwrap()["key"]["X"], "t:middle");
}
