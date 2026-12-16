//! Finalize original-recipe filters and automatic custom recipe IDs
//! against the same condition-approved overlay, before the tables are built.
use super::{Active, HashSet, Table, Value, Arc};
use crate::recipe_files::publish::{Addition, Winners};
use crate::recipes::filter::{Candidate, Provider, Role};

fn item_selector(value: &Value) -> Result<HashSet<String>, String> {
    let entries = value.as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(value));
    if entries.is_empty() { return Err("empty item selector".into()); }
    entries.iter().map(|v| {
        let text = v.as_str().ok_or("expected a literal item or item tag")?;
        crate::recipes::replacement::ingredient_for("recipe filter", text)
    }).collect()
}

type OutputTags<'a> = dyn Fn(&str) -> Result<Vec<String>, String> + 'a;

fn unavailable_tag(id: &str) -> Result<Vec<String>, String> {
    Err(format!("ordered item tag lookup unavailable for {id}"))
}

impl Active {
    // The parser has no host. Only recognize registered names here, then
    // resolve the enabled schema against the actual overlay at execution.
    pub(crate) fn registered_serializer(kind: &str) -> bool {
        super::REGISTERED.lock().unwrap_or_else(|p| p.into_inner()).contains_key(kind)
    }

    // Only UnknownKubeRecipe consults matchJsonRecipes. Explicit component
    // schemas still match, even when the raw codec owns the original row.
    fn match_component(&self, kind: &str, match_json: bool,
        matches: impl FnOnce(&dyn super::SchemaProvider) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let schema = self.schema(kind)?;
        if !match_json && schema.raw_json_id(kind) { return Ok(false); }
        matches(schema)
    }
}

impl Provider for Table<'_> {
    type Selector = HashSet<String>;

    fn bind(&self, _: Role, value: &Value) -> Result<Self::Selector, String> {
        item_selector(value)
    }

    fn matches(&self, recipe: &Candidate<'_>, role: Role, items: &Self::Selector) -> Result<bool, String> {
        self.active.match_component(recipe.serializer, self.match_json, |schema| {
            if role == Role::Input || items.iter().any(|id| id.starts_with('#')) {
                return Err("ingredient matching requires the current recipe overlay".into());
            }
            // Delegated originals run before pack selection. Never use the
            // previous reload's tags or turn an unavailable lookup into a miss.
            schema.matches_output_with_tags(recipe.json, items, &unavailable_tag)
        })
    }
}

// One view per surviving original, shared by ordered filters and renames.
struct RowRoles<'a> {
    plan: &'a OutputPlan,
    output_tags: &'a OutputTags<'a>,
    tags: &'a std::collections::HashMap<String, HashSet<String>>,
    original: std::cell::OnceCell<Value>,
}

impl RowRoles<'_> {
    fn source<'a>(&'a self, recipe: &'a Value) -> &'a Value {
        // UnknownKubeRecipe caches the first getOriginalRecipe codec read.
        let kind = recipe["type"].as_str().unwrap();
        if self.plan.match_json && self.plan.active.0.contains_key(kind)
            && self.plan.active.schema(kind).is_ok_and(|s| s.raw_json_id(kind)) {
            self.original.get_or_init(|| recipe.clone())
        } else { recipe }
    }

    fn input(&self, recipe: &Value, item: &str) -> Result<bool, String> {
        self.plan.matches_input(self.source(recipe), item, self.tags)
    }

    fn output(&self, recipe: &Value, items: &HashSet<String>) -> Result<bool, String> {
        if items.is_empty() { return Ok(false); }
        self.plan.matches(recipe["type"].as_str().unwrap(), self.source(recipe), items, self.output_tags)
    }
}

impl Provider for RowRoles<'_> {
    type Selector = HashSet<String>;

    fn bind(&self, _: Role, value: &Value) -> Result<Self::Selector, String> {
        item_selector(value)
    }

    fn matches(&self, row: &Candidate<'_>, role: Role, items: &Self::Selector) -> Result<bool, String> {
        match role {
            Role::Input => {
                for item in items {
                    if self.input(row.json, item)? { return Ok(true); }
                }
                Ok(false)
            }
            Role::Output if items.iter().any(|id| id.starts_with('#')) => {
                let mut expanded = HashSet::new();
                for item in items {
                    if let Some(tag) = item.strip_prefix('#') {
                        if let Some(ids) = self.tags.get(tag) { expanded.extend(ids.iter().cloned()); }
                    } else { expanded.insert(item.clone()); }
                }
                self.output(row.json, &expanded)
            }
            Role::Output => self.output(row.json, items),
        }
    }
}

pub(crate) enum Mutation {
    Remove(crate::recipes::filter::Filter<std::convert::Infallible>),
    RemoveOutput(Option<String>, HashSet<String>),
    Replace(Vec<crate::recipes::InputReplacement>),
    ReplaceOutput(Vec<crate::recipes::OutputReplacement>),
    Rename { line: usize, input: String, suffix: String },
    Merge {
        line: usize,
        filter: crate::recipes::filter::Filter<HashSet<String>>,
        patch: mod_api::serde_json::Value,
    },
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
        self.replacements.iter().any(|op| match op {
            Mutation::Remove(_) | Mutation::RemoveOutput(..) => false,
            Mutation::Replace(_) | Mutation::ReplaceOutput(_) | Mutation::Rename { .. }
            | Mutation::Merge { .. } => true,
        })
    }

    fn needs_replacement_tags(&self) -> bool {
        self.replacements.iter().any(|op| match op {
            Mutation::Remove(_) | Mutation::RemoveOutput(..) => false,
            Mutation::Merge { filter, .. } => filter.any_component(|role, items|
                role == Role::Input || items.iter().any(|id| id.starts_with('#'))),
            Mutation::Replace(_) | Mutation::ReplaceOutput(_) | Mutation::Rename { .. } => true,
        })
    }

    pub fn needs_item_tags(&self) -> bool {
        self.needs_replacement_tags()
            || self.deferred.iter().any(|a| matches!(a, Addition::Guarded(g) if g.is_tag))
    }

    pub fn resolve_with_registry(&self, rows: impl IntoIterator<Item=(String, Value)>,
        tags: Option<&std::collections::HashMap<String, HashSet<String>>>,
        registered: impl Fn(&str) -> bool, warn: impl FnMut(&str))
        -> Result<Vec<(String, Vec<u8>)>, String>
    {
        let mut changes = Vec::new();
        let mut files = self.collect_files(rows, tags, &unavailable_tag, registered, warn, &mut changes, &mut Vec::new())?;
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
        self.apply_to_layers_with_tags(rows, tags, registered, warn, layers, validate, None,
            |_| Err("missing item tag loader".into()))
    }

    /// Only the staging helper has both the edited pack stack and registry order.
    pub fn apply_to_layers_with_tags(&self, rows: impl IntoIterator<Item=(String, Value)>,
        tags: Option<&std::collections::HashMap<String, HashSet<String>>>,
        registered: impl Fn(&str) -> bool, warn: impl FnMut(&str),
        layers: &mut Vec<(String, Vec<Vec<u8>>)>,
        validate: impl Fn(&str, Value) -> Result<(), String>,
        order: Option<&[Arc<str>]>,
        load: impl Fn(&[(String, Vec<Vec<u8>>)]) -> Result<std::collections::HashMap<String, HashSet<String>>, String>,
    ) -> Result<(), String> {
        // Share an existing input snapshot or load on first actual output tag.
        // Cache only requested tags for this pass, before publishing any edits.
        let loaded = std::cell::OnceCell::new();
        let cache = std::cell::RefCell::new(std::collections::HashMap::<String, Vec<String>>::new());
        let output_tags = |id: &str| {
            let Some(order) = order else { return unavailable_tag(id) };
            if let Some(ids) = cache.borrow().get(id) { return Ok(ids.clone()); }
            let current = match tags {
                Some(tags) => tags,
                None => loaded.get_or_init(|| load(layers)).as_ref().map_err(Clone::clone)?,
            };
            let ids: Vec<String> = match current.get(id) {
                None => Vec::new(),
                Some(members) => order.iter().filter(|item| members.contains(item.as_ref()))
                    .map(|item| item.to_string()).collect(),
            };
            cache.borrow_mut().insert(id.to_owned(), ids.clone());
            Ok(ids)
        };
        let mut changes = Vec::new();
        let mut resolved = Vec::with_capacity(self.deferred.len());
        let extra = self.collect_files(rows, tags, &output_tags, registered, warn, &mut changes, &mut resolved)?;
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
        output_tags: &OutputTags<'_>,
        registered: impl Fn(&str) -> bool, mut warn: impl FnMut(&str),
        changes: &mut Vec<(String, Vec<u8>)>, resolved: &mut Vec<Option<String>>)
        -> Result<Vec<(String, Vec<u8>)>, String>
    {
        if self.needs_replacement_tags() && tags.is_none() {
            return Err("missing current item tags for recipe edits".into());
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
        for op in &self.replacements {
            if let Mutation::ReplaceOutput(rules) = op {
                if let Some(rule) = rules.iter().find(|rule| !item_exists(&rule.to)) {
                    return Err(format!("invalid replaceOutput target {}", rule.to));
                }
            }
        }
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
        let last_merge = self.replacements.iter().rposition(|op| matches!(op, Mutation::Merge { .. }));
        let mut published = std::collections::HashMap::new();
        for (id, mut recipe) in rows {
            let Some((_, path)) = id.split_once(':') else { unreachable!() };
            if path.starts_with('_') || self.added.contains_key(&id) { continue; }
            let Some(kind) = recipe.get("type").and_then(Value::as_str) else { continue };
            let roles = RowRoles { plan: self, tags: tags_for_inputs, output_tags, original: Default::default() };
            if !self.remove_all && !self.ids.contains(&id) && !self.types.contains(kind)
                && !roles.output(&recipe, self.typed_outputs.get(kind).unwrap_or(&self.items))
                    .map_err(|e| format!("{id}: {e}"))? {
                if self.replacements.is_empty() { continue; }
                let tags = tags_for_inputs;
                let mut output = id.clone();
                let mut changed = false;
                let mut removed = false;
                let mut base: Option<Value> = None;
                for (op_idx, op) in self.replacements.iter().enumerate() {
                    // Replacements edit component values. merge rereads the last JSON,
                    // including earlier merges, without resetting the recipe's ID.
                    if base.is_none() && last_merge.is_some_and(|end| op_idx < end) {
                        let kind = recipe["type"].as_str().unwrap();
                        let selected = match op {
                            Mutation::Replace(rules) => rules.iter().any(|r| r.selects(&id, kind)),
                            Mutation::ReplaceOutput(rules) => rules.iter().any(|r| r.selects(&id, kind)),
                            _ => false,
                        };
                        if selected { base = Some(recipe.clone()); }
                    }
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
                        Mutation::RemoveOutput(scope, items) => {
                            let kind = recipe["type"].as_str().unwrap();
                            if scope.as_deref().is_none_or(|s| s == kind)
                                && roles.output(&recipe, items).map_err(|e| format!("{id}: {e}"))? {
                                removed = true;
                                break;
                            }
                        }
                        Mutation::Replace(rules) => {
                            use crate::recipes::replacement;
                            let kind = recipe["type"].as_str().unwrap();
                            let Some((&kind, _)) = self.active.0.get_key_value(kind)
                                .filter(|_| !replacement::builtin_inputs(kind)) else {
                                changed |= replacement::apply(&id, &mut recipe, rules, tags)
                                    .map_err(|e| format!("{id}: {e}"))?;
                                continue;
                            };
                            let schema = self.active.schema(kind)?;
                            let custom = |k: &str| self.active.ingredient(k);
                            for rule in rules {
                                changed |= rule.apply_to_schema(&id, &mut recipe, schema, tags, &custom)
                                    .map_err(|e| format!("{id}: {e}"))?;
                            }
                        }
                        Mutation::ReplaceOutput(rules) => {
                            use crate::recipes::replacement;
                            let kind = recipe["type"].as_str().unwrap();
                            let Some((&kind, _)) = self.active.0.get_key_value(kind)
                                .filter(|_| !replacement::output_stack(kind)) else {
                                changed |= replacement::apply_output(&id, &mut recipe, rules, tags)
                                    .map_err(|e| format!("{id}: {e}"))?;
                                continue;
                            };
                            let schema = self.active.schema(kind)?;
                            if schema.raw_json_id(kind) { continue; }
                            for rule in rules.iter().filter(|r| r.selects(&id, kind)) {
                                schema.visit_item_outputs(&mut recipe, &mut |stack| {
                                    changed |= replacement::replace_output_stack(kind, stack, rule, tags)?;
                                    Ok(())
                                }).map_err(|e| format!("{id}: {e}"))?;
                            }
                        }
                        Mutation::Rename { line, input, suffix } => {
                            if roles.input(&recipe, input)
                                .map_err(|e| format!("findRecipes line {line}, {id}: {e}"))? {
                                output.push_str(suffix);
                            }
                        }
                        Mutation::Merge { line, filter, patch } => {
                            let kind = recipe["type"].as_str().unwrap();
                            let row = Candidate {
                                state: crate::recipes::filter::State::Original,
                                original_id: &id, id: &output, json: &recipe,
                                serializer: kind,
                            };
                            if filter.matches(&row, &roles).map_err(|e| format!("merge line {line}, {id}: {e}"))? {
                                if let Some(original) = base.take() {
                                    recipe = original;
                                }
                                // One Consumer invocation. Re-reading the components may fail
                                // before a later merge can overwrite the offending field.
                                let steps = patch.as_array().map(Vec::as_slice)
                                    .unwrap_or_else(|| std::slice::from_ref(patch));
                                for (i, step) in steps.iter().enumerate() {
                                    let map = step.as_object().ok_or("expected merge object")?;
                                    recipe.as_object_mut().unwrap().extend(map.clone());
                                    crate::recipes::replacement::check_merge_step(&recipe, step)
                                        .map_err(|e| format!("merge line {line}, {id}, step {}: {e}", i + 1))?;
                                }
                                changed = true;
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
        let custom = |k: &str| self.active.ingredient(k);
        if self.active.0.contains_key(kind) {
            return self.active.match_component(kind, self.match_json, |schema| {
                schema.matches_input(recipe, &|slot| replacement::matches_slot_with(slot, input, tags, &custom))
            });
        }
        match replacement::matches_input_with(kind, recipe, input, tags, &custom)? {
            Some(hit) => Ok(hit),
            None if !self.match_json => Ok(false),
            None => Ok(JSON_INPUT_FIELDS.iter().filter_map(|key| recipe.get(*key))
                .any(|val| json_input_matches(val, input, tags, &custom))),
        }
    }

    fn matches(&self, kind: &str, recipe: &Value, items: &HashSet<String>, tags: &OutputTags<'_>) -> Result<bool, String> {
        if items.is_empty() { return Ok(false); }
        if self.active.0.contains_key(kind) {
            return self.active.match_component(kind, self.match_json, |schema| schema.matches_output_with_tags(recipe, items, tags));
        }
        match kind {
            // KubeJS minecraft schemas: a single ItemStackComponent output.
            _ if crate::recipes::replacement::output_stack(kind) => {}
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
            // UnknownKubeRecipe only inspects JSON outputs when match_json is enabled.
            _ if !self.match_json => return Ok(false),
            _ => return Ok(JSON_OUTPUT_FIELDS.iter().filter_map(|key| recipe.get(*key))
                .any(|val| json_output_matches(val, items))),
        }
        let stack = &recipe["result"];
        let item = stack["id"].as_str().or_else(|| stack.as_str()).ok_or("invalid item result")?;
        if item == "minecraft:air" || stack["count"].as_i64() == Some(0) { return Ok(false); }
        Ok(if item.contains(':') { items.contains(item) }
           else { items.contains(&format!("minecraft:{item}")) })
    }
}

const JSON_OUTPUT_FIELDS: &[&str] = &["result", "output", "results", "outputs"];

const JSON_INPUT_FIELDS: &[&str] = &[
    "ingredient", "ingredients", "input", "inputs", "item_input",
    "mainhand_input", "offhand_input", "reagent", "pedestalItems",
    "tool", "activation_item", "base", "addition", "template", "key",
];

fn item_id_matches(raw: &str, items: &HashSet<String>) -> bool {
    if raw.is_empty() { return false; }
    if raw.contains(':') {
        raw != "minecraft:air" && items.contains(raw)
    } else {
        raw != "air" && items.contains(&format!("minecraft:{raw}"))
    }
}

fn json_output_matches(val: &Value, items: &HashSet<String>) -> bool {
    match val {
        Value::String(s) => item_id_matches(s, items),
        Value::Array(arr) => arr.iter().any(|elem| json_output_matches(elem, items)),
        Value::Object(obj) => {
            if obj.get("count").and_then(Value::as_i64) == Some(0) {
                return false;
            }
            if obj.contains_key("fluid") && !obj.contains_key("item") && !obj.contains_key("count") {
                return false;
            }
            if (obj.get("amount").is_none() || obj.contains_key("count"))
                && obj.get("id").and_then(Value::as_str).is_some_and(|s| item_id_matches(s, items))
            {
                return true;
            }
            ["item", "stack", "result", "output"].iter()
                .filter_map(|key| obj.get(*key))
                .any(|nested| json_output_matches(nested, items))
        }
        _ => false,
    }
}

fn json_input_matches(
    val: &Value,
    input: &str,
    tags: &std::collections::HashMap<String, HashSet<String>>,
    custom: crate::recipes::replacement::CustomIngredientLookup<'_>,
) -> bool {
    use crate::recipes::replacement::matches_slot_with;
    match val {
        Value::String(_) => matches_slot_with(val, input, tags, custom).unwrap_or(false),
        Value::Array(arr) => arr.iter().any(|elem| json_input_matches(elem, input, tags, custom)),
        Value::Object(obj) => {
            if matches_slot_with(val, input, tags, custom).unwrap_or(false) {
                return true;
            }
            if obj.get("count").and_then(Value::as_i64) == Some(0) {
                return false;
            }
            if obj.contains_key("fluid")
                && !obj.contains_key("item")
                && !obj.contains_key("ingredient")
                && !obj.contains_key("count")
            {
                return false;
            }
            if obj.get("item").is_some_and(|item| json_input_matches(item, input, tags, custom)) {
                return true;
            }
            if obj.get("tag").and_then(Value::as_str)
                .is_some_and(|tag| matches_slot_with(&Value::String(format!("#{tag}")), input, tags, custom).unwrap_or(false))
            {
                return true;
            }
            if (obj.get("amount").is_none() || obj.contains_key("count"))
                && !obj.contains_key("fluid")
                && obj.get("id").is_some_and(|id| id.is_string() && matches_slot_with(id, input, tags, custom).unwrap_or(false))
            {
                return true;
            }
            if ["ingredient", "ingredients", "basePredicate", "input", "stack", "value"].iter()
                .filter_map(|key| obj.get(*key))
                .any(|nested| json_input_matches(nested, input, tags, custom))
            {
                return true;
            }
            if !obj.contains_key("type")
                && !obj.contains_key("fluid")
                && !obj.contains_key("fluidTag")
                && !obj.contains_key("item")
                && !obj.contains_key("tag")
                && !obj.contains_key("id")
                && !obj.contains_key("ingredient")
                && !obj.contains_key("basePredicate")
            {
                return obj.values().any(|nested| json_input_matches(nested, input, tags, custom));
            }
            false
        }
        _ => false,
    }
}

#[test]
fn typed_removal_uses_the_same_output_role_for_delegated_and_external_originals() {
    use crate::recipes::{Edit, SchemaCall, SchemaProvider, ServerRecipeIds, filter::State};
    use mod_api::serde_json::{from_slice, json};
    struct Machine;
    impl SchemaProvider for Machine {
        fn raw_json_id(&self, serializer: &str) -> bool { serializer == "test:raw" }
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
    active.0.insert(OWNER.serializer, super::Selected { source: &OWNER, schema: OWNER.schema, dynamic: None });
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

    // A delegated raw codec observes its first decoded JSON for this original;
    // the schema-backed machine reads the newly deserialized component.
    static RAW: super::Provider = super::Provider {
        owner: "test", serializer: "test:raw", schema: &Machine, originals: Vec::new,
    };
    active.0.insert(RAW.serializer, super::Selected { source: &RAW, schema: RAW.schema, dynamic: None });
    let table = active.table(None).unwrap();
    let merge = |patch| Mutation::Merge {
        line: 1, filter: crate::recipes::filter::Filter::parse(&json!({"output":"a:out"}), &table).unwrap(), patch,
    };
    let ops = vec![merge(json!({"product":"a:new"})), merge(json!({"group":"cached"}))];
    let plan = table.output_plan(Arc::default(), vec![], vec![], ops).unwrap();
    let files = plan.resolve(["test:machine", "test:raw"].map(|kind|
        (kind.to_owned(), json!({"type":kind,"product":"a:out"})))).unwrap();
    assert_eq!(files.len(), 2);
    assert!(from_slice::<Value>(&files[0].1).unwrap().get("group").is_none());
    assert_eq!(from_slice::<Value>(&files[1].1).unwrap()["group"], "cached");
}

#[test]
fn fallback_owns_originals_while_enabled_schema_controls_matching() {
    use super::{Provider as Owner, register, register_dynamic, register_fallback};
    use crate::recipes::{SchemaCall, SchemaProvider};
    use mod_api::serde_json::json;

    struct Roles(&'static str, &'static str);
    impl SchemaProvider for Roles {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> { Ok(None) }
        fn encode(&self, _: &SchemaCall) -> Result<Value, String> { unreachable!() }
        fn raw_json_id(&self, _: &str) -> bool { self.0 == "ingredient" }
        fn matches_input(&self, recipe: &Value, matches: &dyn Fn(&Value) -> Result<bool, String>)
            -> Result<bool, String> {
            matches(recipe.get(self.0).ok_or("missing input")?)
        }
        fn matches_output(&self, recipe: &Value, items: &HashSet<String>) -> Result<bool, String> {
            Ok(items.contains(recipe[self.1].as_str().ok_or("missing output")?))
        }
    }
    const KIND: &str = "test:dual";
    static BASE: Owner = Owner {
        owner: "base_test", serializer: KIND, schema: &Roles("ingredient", "result"),
        originals: || vec![("test:original".into(), json!({
            "type": KIND, "ingredient": "test:first", "result": "test:first",
            "slot": "test:second", "product": "test:second"
        }))],
    };
    static ADDON: Owner = Owner {
        owner: "addon_test", serializer: KIND, schema: &Roles("slot", "product"),
        originals: || panic!("addon must not republish the machine table"),
    };
    static OTHER: Owner = Owner { serializer: "test:reverse", originals: Vec::new, ..BASE };
    static DYNAMIC: Owner = Owner { serializer: "test:reverse", originals: Vec::new, ..ADDON };
    register_fallback(&BASE).unwrap();
    register(&ADDON).unwrap();
    register_fallback(&BASE).unwrap();
    register(&ADDON).unwrap();
    assert!(register(&BASE).is_err());
    assert!(register_fallback(&ADDON).is_err());
    register_dynamic(&DYNAMIC, |enabled| {
        assert!(enabled("addon_test"));
        Arc::new(Roles("slot", "byproduct"))
    }).unwrap();
    register_fallback(&OTHER).unwrap();
    assert!(register(&DYNAMIC).is_err());

    for addon in [false, true] {
        let active = Active::for_enabled(&|id| id == BASE.owner || (addon && id == ADDON.owner));
        let mut table = active.table(None).unwrap();
        assert_eq!(table.rows.len(), 1);
        let row = &table.rows["test:original"];
        assert_eq!(table.raw_json_id(KIND), !addon);
        let reverse = active.schema(OTHER.serializer).unwrap();
        assert_eq!(reverse.matches_output(&json!({"byproduct":"test:x","result":"test:y"}),
            &HashSet::from(["test:x".into()])).unwrap(), addon);
        for match_json in [true, false] {
            table.match_json = match_json;
            table.check_removal(&json!({"output":"test:first"})).unwrap();
            let plan = table.output_plan(Arc::default(), vec![], vec![], vec![]).unwrap();
            for (item, expected) in [("test:first", !addon && match_json), ("test:second", addon)] {
                assert_eq!(plan.matches_input(row, item, &Default::default()).unwrap(), expected);
                assert_eq!(plan.matches(KIND, row, &HashSet::from([item.into()]), &unavailable_tag).unwrap(), expected);
                let candidate = Candidate {
                    original_id: "test:original", id: "test:original", json: row, serializer: KIND,
                    state: crate::recipes::filter::State::Original,
                };
                assert_eq!(table.matches(&candidate, Role::Output, &HashSet::from([item.into()])).unwrap(),
                    expected, "immediate output addon={addon} match_json={match_json} item={item}");
                let input = table.matches(&candidate, Role::Input, &HashSet::from([item.into()]));
                if !addon && !match_json {
                    assert_eq!(input, Ok(false));
                } else {
                    assert_eq!(input.unwrap_err(), "ingredient matching requires the current recipe overlay");
                }
            }
            if addon {
                assert_eq!(plan.matches(KIND, &json!({"result":"test:first"}),
                    &HashSet::from(["test:first".into()]), &unavailable_tag).unwrap_err(), "missing output");
            }
        }
    }
}

#[test]
fn ordered_output_tags_are_lazy_and_scoped_to_the_winning_layers() {
    use crate::recipes::{SchemaCall, SchemaProvider, filter::State};
    use mod_api::serde_json::json;
    struct Tagged;
    impl SchemaProvider for Tagged {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> { Ok(None) }
        fn encode(&self, _: &SchemaCall) -> Result<Value, String> { unreachable!() }
        fn raw_json_id(&self, _: &str) -> bool { true }
        fn matches_output_with_tags(&self, row: &Value, items: &HashSet<String>,
            tags: &dyn Fn(&str) -> Result<Vec<String>, String>) -> Result<bool, String> {
            let Some(tag) = row["tag"].as_str() else { return Ok(false) };
            Ok(tags(tag)?.first().is_some_and(|id| items.contains(id)))
        }
    }
    static SOURCE: super::Provider = super::Provider {
        owner: "test", serializer: "test:tagged", schema: &Tagged, originals: Vec::new,
    };
    let mut active = Active::default();
    active.0.insert(SOURCE.serializer, super::Selected { source: &SOURCE, schema: SOURCE.schema, dynamic: None });
    let table = active.table(None).unwrap();
    let row = json!({"type":SOURCE.serializer,"tag":"test:ores"});
    let immediate = Candidate { original_id:"test:a", id:"test:a", json:&row,
        serializer:SOURCE.serializer, state:State::Original };
    assert!(table.matches(&immediate, Role::Output, &HashSet::from(["test:z".into()]))
        .unwrap_err().contains("unavailable"));
    table.check_removal(&json!({"output":"test:z"})).unwrap();
    let plan = table.output_plan(Arc::default(), vec![], vec![], vec![]).unwrap();
    let rows = [("test:a".into(), row.clone()), ("test:b".into(), row),
        ("test:c".into(), json!({"type":SOURCE.serializer,"tag":"test:missing"}))];
    assert!(plan.resolve(rows.clone()).unwrap_err().contains("unavailable"));
    let order = [Arc::<str>::from("test:z"), Arc::from("test:a")];
    let load_count = std::cell::Cell::new(0);
    let mut layers = vec![("tags/item/test:ores".into(), vec![vec![1]])];
    plan.apply_to_layers_with_tags(rows.clone(), None, |_| true, |_| {}, &mut layers, |_,_| Ok(()),
        Some(&order), |files| {
            assert_eq!(files[0].1, [vec![1]]);
            load_count.set(load_count.get()+1);
            Ok(std::collections::HashMap::from([("test:ores".into(),
                HashSet::from(["test:a".into(), "test:z".into(), "test:absent".into()]))]))
        }).unwrap();
    assert_eq!(load_count.get(), 1);
    assert_eq!(mod_api::serde_json::from_slice::<Value>(&layers[1].1[0]).unwrap(),
        json!({"filters":[{"id":"test:a","remove":true},{"id":"test:b","remove":true}]}));
    let mut next = Vec::new();
    plan.apply_to_layers_with_tags(rows, Some(&Default::default()), |_| true, |_| {},
        &mut next, |_,_| Ok(()), Some(&order), |_| panic!("reuse the edited input tags")).unwrap();
    assert!(next.is_empty());
    plan.apply_to_layers_with_tags([("test:d".into(), json!({"type":SOURCE.serializer}))], None,
        |_| true, |_| {}, &mut next, |_,_| Ok(()), Some(&order), |_| panic!("no tag requested")).unwrap();
    let mut explicit = json!({"type":"test:unknown_slots"});
    assert!(Tagged.visit_item_outputs(&mut explicit, &mut |_| panic!("unsupported schema"))
        .unwrap_err().contains("unsupported replaceOutput"));
}

#[test]
fn schema_output_visits_follow_rule_order_and_preserve_non_outputs() {
    use crate::recipes::{SchemaCall, SchemaProvider, OutputReplacement};
    use mod_api::serde_json::json;
    struct Slots;
    impl SchemaProvider for Slots {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> { Ok(None) }
        fn encode(&self, _: &SchemaCall) -> Result<Value, String> { unreachable!() }
        fn raw_json_id(&self, kind: &str) -> bool { kind == "test:raw_slots" }
        fn visit_item_outputs(&self, recipe: &mut Value,
            visit: &mut dyn FnMut(&mut Value) -> Result<(), String>) -> Result<(), String> {
            for slot in recipe["products"].as_array_mut().ok_or("invalid products")? { visit(slot)?; }
            Ok(())
        }
    }
    static SOURCE: super::Provider = super::Provider {
        owner: "test", serializer: "test:slots", schema: &Slots, originals: Vec::new,
    };
    let mut active = Active::default();
    for kind in [SOURCE.serializer, "test:raw_slots"] {
        active.0.insert(kind, super::Selected { source: &SOURCE, schema: SOURCE.schema, dynamic: None });
    }
    let rule = |from: &str, to: &str| OutputReplacement {
        id:None, kind:None, from:from.into(), to:to.into(),
    };
    let mut excluded = rule("test:done", "test:bad");
    excluded.id = Some("test:other".into());
    let ops = vec![Mutation::ReplaceOutput(vec![rule("#test:ores", "test:middle"),
        rule("test:middle", "test:done"), excluded])];
    let plan = active.table(None).unwrap().output_plan(Arc::default(), vec![], vec![], ops).unwrap();
    let tags = std::collections::HashMap::from([("test:ores".into(), HashSet::from(["test:ore".into()]))]);
    let rows = [
        ("test:one".into(), json!({"type":"test:slots","input":"test:ore","result":"test:ore",
            "products":[{"id":"test:ore","count":3,"components":{"test:x":1}},"test:middle"]})),
        ("test:two".into(), json!({"type":"test:raw_slots","result":"test:ore"})),
    ];
    let files = plan.resolve_with_registry(rows, Some(&tags), |_| true, |_| {}).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(mod_api::serde_json::from_slice::<Value>(&files[0].1).unwrap(),
        json!({"type":"test:slots","input":"test:ore","result":"test:ore",
            "_kubejs_changed_marker":{"source":"","line":0},
            "products":[{"id":"test:done","count":3},{"id":"test:done"}]}));
    let bad = [("test:bad".into(), json!({"type":"test:slots"}))];
    assert!(plan.resolve_with_registry(bad, Some(&tags), |_| true, |_| {}).unwrap_err()
        .contains("test:bad: invalid products"));
}

#[test]
fn registered_input_rules_visit_only_declared_slots_in_order() {
    use crate::recipes::{Edit, SchemaCall, SchemaProvider, compile_with_originals};
    use mod_api::serde_json::{from_slice, json};
    struct Slots;
    impl SchemaProvider for Slots {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> { Ok(None) }
        fn encode(&self, _: &SchemaCall) -> Result<Value, String> { unreachable!() }
        fn raw_json_id(&self, kind: &str) -> bool { kind == "test:raw_inputs" }
        fn visit_item_inputs(&self, recipe: &mut Value,
            visit: &mut dyn FnMut(&mut Value) -> Result<(), String>) -> Result<(), String> {
            for slot in recipe["slots"].as_array_mut().ok_or("invalid slots")? { visit(slot)?; }
            Ok(())
        }
    }
    static SOURCE: super::Provider = super::Provider {
        owner: "input_test", serializer: "test:inputs", schema: &Slots, originals: Vec::new,
    };
    static RAW: super::Provider = super::Provider {
        owner: "input_test", serializer: "test:raw_inputs", schema: &Slots, originals: Vec::new,
    };
    super::register(&SOURCE).unwrap();
    super::register_fallback(&RAW).unwrap();
    let active = Active::for_enabled(&|owner| owner == "input_test");
    let source = r#"ServerEvents.recipes(e => {
        e.replaceInput({type:'test:inputs'}, '#test:ores', 'test:middle');
        e.replaceInput({type:'test:inputs', id:'test:one'}, 'test:middle', '#test:end');
        e.replaceInput('test:raw', 'test:ore', 'test:bad');
    })"#;
    let rules = compile_with_originals(source, &[], &()).unwrap().into_iter().map(|edit| {
        let Edit::ReplaceInput(rule) = edit else { panic!("unexpected edit") };
        rule
    }).collect();
    let plan = active.table(None).unwrap().output_plan(Arc::default(), vec![], vec![],
        vec![Mutation::Replace(rules)]).unwrap();
    let tags = std::collections::HashMap::from([
        ("test:ores".into(), HashSet::from(["test:ore".into()])),
        ("test:slot".into(), HashSet::from(["test:ore".into()])),
    ]);
    let rows = [
        ("test:one".into(), json!({"type":"test:inputs","result":"test:ore","input":"test:ore",
            "slots":[{"tag":"test:slot"},["test:x","test:ore"],{"item":"test:other"}]})),
        ("test:two".into(), json!({"type":"test:inputs","slots":[{"item":"test:middle"}]})),
        ("test:raw".into(), json!({"type":"test:raw_inputs","input":"test:ore"})),
    ];
    let files = plan.resolve_with_registry(rows, Some(&tags), |_| true, |_| {}).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap(), json!({
        "type":"test:inputs","result":"test:ore","input":"test:ore",
        "slots":["#test:end","#test:end",{"item":"test:other"}],
        "_kubejs_changed_marker":{"source":"","line":0}
    }));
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

#[test]
fn unknown_kube_recipe_json_input_and_output_matching() {
    use crate::recipes::SchemaProvider;
    use mod_api::serde_json::json;
    let make_plan = |match_json: bool| {
        let active = Active::default();
        let mut table = active.table(None).unwrap();
        table.match_json = match_json;
        table.check_removal(&json!({"output":"a:b"})).unwrap();
        table.output_plan(Arc::default(), vec![], vec![], vec![]).unwrap()
    };
    let on = make_plan(true);
    let off = make_plan(false);
    let out_items = HashSet::from(["a:b".to_owned()]);
    let tags = std::collections::HashMap::from([("a:ores".to_owned(), HashSet::from(["a:in".to_owned()]))]);

    // Output matching across standard NeoForge 1.21.1 JSON output fields.
    for recipe in [
        json!({"type":"t:unknown","result":{"id":"a:b"}}),
        json!({"type":"t:unknown","output":{"id":"a:b","count":1}}),
        json!({"type":"t:unknown","results":[{"id":"a:b"}]}),
        json!({"type":"t:unknown","outputs":[{"stack":{"id":"a:b","count":2}}]}),
    ] {
        assert_eq!(on.matches("t:unknown", &recipe, &out_items, &unavailable_tag).unwrap(), true);
        assert_eq!(off.matches("t:unknown", &recipe, &out_items, &unavailable_tag).unwrap(), false);
    }

    // Non-item, zero-count, air, and fluid-only outputs safely return Ok(false).
    for recipe in [
        json!({"type":"t:breeding","input_entity":"minecraft:cow"}),
        json!({"type":"t:unknown","result":{"id":"a:b","count":0}}),
        json!({"type":"t:unknown","result":{"id":"minecraft:air"}}),
        json!({"type":"t:unknown","result":{"id":"a:b","amount":100}}),
        json!({"type":"t:unknown","output":{"fluid":"a:b","amount":100}}),
    ] {
        assert_eq!(on.matches(recipe["type"].as_str().unwrap(), &recipe, &out_items, &unavailable_tag).unwrap(), false);
    }

    // Input matching across arrays, named slot maps, and wrapped ingredient objects.
    for recipe in [
        json!({"type":"t:unknown","inputs":[{"fluid":"a:water","amount":100},{"item":"a:in"}]}),
        json!({"type":"t:unknown","ingredients":{"top":{"item":"a:top"},"middle":{"item":"a:in"}}}),
        json!({"type":"t:unknown","input":{"ingredient":{"item":"a:in"},"count":2}}),
        json!({"type":"t:unknown","input":{"basePredicate":{"tag":"a:ores"},"count":2}}),
    ] {
        assert_eq!(on.matches_input(&recipe, "a:in", &tags).unwrap(), true);
        assert_eq!(off.matches_input(&recipe, "a:in", &tags).unwrap(), false);
    }

    // Non-item and fluid-only inputs safely return Ok(false).
    for recipe in [
        json!({"type":"t:breeding","input_entity":"minecraft:cow"}),
        json!({"type":"t:unknown","inputs":[{"fluid":"a:in","amount":100}]}),
        json!({"type":"t:unknown","input":{"id":"a:in","amount":100}}),
    ] {
        assert_eq!(on.matches_input(&recipe, "a:in", &tags).unwrap(), false);
    }
}
