use super::{InputReplacement, OutputReplacement, filter::resource};
use mod_api::serde_json::Value;
use std::collections::{HashMap, HashSet};

type Tags = HashMap<String, HashSet<String>>;
const SHAPED: &str = "minecraft:crafting_shaped";
const SHAPELESS: &str = "minecraft:crafting_shapeless";

// build.381 data/*/kubejs/recipe_schema: only ingredient components with
// role=input. Never infer a serializer's schema from its JSON field names.
enum Inputs { Pattern, List, Single, Smithing }

pub(super) const SMITHING_INPUTS: [&str; 3] = ["template", "base", "addition"];

// KubeJS 381 uses these three INPUT keys in order. The 1.21.1 codec
// requires each key and can encode Ingredient.EMPTY as []. In the resolved
// Horizon 26.3 station data only omission denotes an empty transform slot.
// Check the shape before short-circuiting a query or mutating any slot.
fn validate_smithing(kind: &str, recipe: &Value) -> Result<(), String> {
    let valid = |value: &Value| {
        value.get("type").and_then(Value::as_str).is_some()
            || entry_id(value).is_some_and(|id| id != "minecraft:air")
    };
    for name in SMITHING_INPUTS {
        match recipe.get(name) {
            None if kind == "minecraft:smithing_transform" && name != "base" => {}
            Some(Value::Array(entries)) if !entries.is_empty() && entries.iter().all(valid) => {}
            Some(value) if valid(value) => {}
            _ => return Err(format!("invalid {kind} input field {name}")),
        }
    }
    Ok(())
}

fn inputs(kind: &str) -> Result<Inputs, String> {
    match kind {
        SHAPED | "kubejs:shaped" | "extendedcrafting:shaped_table" | "dankstorage:upgrade" => Ok(Inputs::Pattern),
        SHAPELESS | "kubejs:shapeless" | "extendedcrafting:shapeless_table" => Ok(Inputs::List),
        "minecraft:smelting" | "minecraft:blasting" | "minecraft:smoking" |
        "minecraft:campfire_cooking" | "minecraft:stonecutting" => Ok(Inputs::Single),
        "minecraft:smithing_transform" | "minecraft:smithing_trim" => Ok(Inputs::Smithing),
        _ => Err(format!("unsupported replaceInput schema {kind}")),
    }
}

fn literal_for(op: &str, text: &str) -> Result<String, String> {
    if text.starts_with('/') {
        return Err(format!("unsupported {op} pattern {text:?}"));
    }
    resource(text)
}

fn literal(text: &str) -> Result<String, String> {
    literal_for("replaceInput", text)
}

pub(crate) fn ingredient_for(op: &str, text: &str) -> Result<String, String> {
    match text.strip_prefix('#') {
        Some(tag) => Ok(format!("#{}", literal_for(op, tag)?)),
        None => literal_for(op, text),
    }
}

fn ingredient(text: &str) -> Result<String, String> {
    ingredient_for("replaceInput", text)
}

fn parse_selector(op: &str, selector: &Value) -> Result<(Option<String>, Option<String>), String> {
    // RecipeFilter.wrap treats a bare string as an ID, except for its
    // two constant filters and regular expressions.
    if let Some(id) = selector.as_str() {
        if matches!(id, "*" | "-") {
            return Err(format!("unsupported constant {op} filter"));
        }
        return Ok((None, Some(literal_for(op, id)?)));
    }
    let fields = selector.as_object().filter(|obj| !obj.is_empty()
        && obj.keys().all(|key| matches!(key.as_str(), "type" | "id")))
        .ok_or_else(|| format!("{op} requires a type or id filter"))?;
    let field = |name: &str| fields.get(name).map(|v| {
        literal_for(op, v.as_str().ok_or_else(|| format!("expected literal {op} filter"))?)
    }).transpose();
    Ok((field("type")?, field("id")?))
}

impl InputReplacement {
    pub(super) fn parse(selector: &Value, from: &str, to: &str) -> Result<Self, String> {
        let (kind, id) = parse_selector("replaceInput", selector)?;
        if let Some(kind) = &kind && let Err(error) = inputs(kind)
            && !crate::recipe_providers::Active::registered_serializer(kind) {
            return Err(error);
        }
        Ok(Self { kind, id, from: ingredient(from)?, to: ingredient(to)? })
    }

    /// Apply one script rule to an original with an explicit provider.
    /// The caller owns row selection, tag resolution and publication order.
    pub fn apply_to_schema(&self, id: &str, recipe: &mut Value, schema: &dyn super::SchemaProvider,
        tags: &Tags, custom: CustomIngredientLookup<'_>) -> Result<bool, String> {
        let kind = recipe["type"].as_str().ok_or("missing recipe type")?;
        if !self.selects(id, kind) || schema.raw_json_id(kind) { return Ok(false); }
        let mut changed = false;
        schema.visit_item_inputs(recipe, &mut |slot| {
            // IngredientKJS and SizedIngredientKJS return the original on equality.
            if entry_id(slot).as_ref() != Some(&self.to)
                && matches_slot_with(slot, &self.from, tags, custom)? {
                *slot = Value::String(self.to.clone());
                changed = true;
            }
            Ok(())
        })?;
        Ok(changed)
    }

    pub(crate) fn selects(&self, id: &str, kind: &str) -> bool {
        self.id.as_deref().is_none_or(|v| v == id)
            && self.kind.as_deref().is_none_or(|v| v == kind)
    }
}

impl OutputReplacement {
    pub(super) fn parse(selector: &Value, from: &str, to: &str) -> Result<Self, String> {
        let (kind, id) = parse_selector("replaceOutput", selector)?;
        let to = literal_for("replaceOutput", to)?;
        if to == "minecraft:air" {
            return Err("replaceOutput requires a nonempty item stack".into());
        }
        Ok(Self {
            kind,
            id,
            from: ingredient_for("replaceOutput", from)?,
            to,
        })
    }

    pub(crate) fn selects(&self, id: &str, kind: &str) -> bool {
        self.id.as_deref().is_none_or(|v| v == id)
            && self.kind.as_deref().is_none_or(|v| v == kind)
    }
}

fn entry_id(entry: &Value) -> Option<String> {
    match entry {
        Value::String(s) => ingredient(s).ok(),
        Value::Object(fields) if fields.len() == 1 => {
            if let Some(item) = fields.get("item") {
                literal(item.as_str()?).ok()
            } else {
                Some(format!("#{}", literal(fields.get("tag")?.as_str()?).ok()?))
            }
        }
        _ => None,
    }
}

// Check changed components of known schemas at each merge boundary. Metadata
// outside a schema is plain JSON, not an ingredient or stack by resemblance.
pub(crate) fn check_merge_step(recipe: &Value, patch: &Value) -> Result<(), String> {
    let kind = recipe["type"].as_str().ok_or("missing recipe type")?;
    let Ok(schema) = inputs(kind) else { return Ok(()) };
    if let Some(stack) = patch.get("result").filter(|_| output_stack(kind)) {
        let id = stack.as_str().or_else(|| stack["id"].as_str()).ok_or("invalid item result")?;
        // 1.21.1 decodes count with intRange(1, 99).fieldOf("count").orElse(1).
        // The separate STRICT_CODEC check depends on the item's actual stack limit.
        if literal_for("merge", id)? == "minecraft:air"
            || stack.get("components").is_some_and(|v| !v.is_object()) {
            return Err("invalid item result".into());
        }
    }
    fn slot(v: &Value) -> bool {
        if let Some(items) = v.as_array() {
            return !items.is_empty() && items.iter().all(slot);
        }
        entry_id(v).is_some() || v["type"].is_string()
    }
    let valid = match schema {
        // build.381 cooking.json marks both experience and ticks (Codec.LONG)
        // optional. KubeRecipe.deserialize logs optional read failures and continues.
        Inputs::Single => patch.get("ingredient").is_none_or(slot),
        Inputs::List => patch.get("ingredients").is_none_or(|v|
            v.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(slot))),
        Inputs::Pattern => patch.get("key").is_none_or(|v|
            v.as_object().is_some_and(|m| m.values().all(slot)))
            && patch.get("pattern").is_none_or(|v|
                v.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))),
        Inputs::Smithing => {
            if SMITHING_INPUTS.iter().any(|k| patch.get(*k).is_some()) {
                validate_smithing(kind, recipe)?;
            }
            true
        }
    };
    if !valid { return Err(format!("invalid {kind} input")); }
    Ok(())
}

// IngredientKJS.matches(exact=false) tests every stack of the selector
// against the slot. Equal tag names alone do not match an empty tag.
pub(crate) fn intersects(a: &str, b: &str, tags: &Tags) -> bool {
    match (a.strip_prefix('#'), b.strip_prefix('#')) {
        (None, None) => a == b,
        (Some(tag), None) => tags.get(tag).is_some_and(|set| set.contains(b)),
        (None, Some(tag)) => tags.get(tag).is_some_and(|set| set.contains(a)),
        (Some(x), Some(y)) => tags.get(x).zip(tags.get(y)).is_some_and(|(x,y)| !x.is_disjoint(y)),
    }
}

pub(crate) type CustomIngredientLookup<'a> =
    &'a dyn Fn(&str) -> Option<crate::recipe_providers::IngredientMatcher>;

#[cfg(test)]
pub(crate) fn matches_slot(slot: &Value, selector: &str, tags: &Tags) -> Result<bool, String> {
    matches_slot_with(slot, selector, tags, &|_| None)
}

pub(crate) fn matches_slot_with(
    slot: &Value,
    selector: &str,
    tags: &Tags,
    custom: CustomIngredientLookup<'_>,
) -> Result<bool, String> {
    if let Some(entries) = slot.as_array() {
        for entry in entries {
            if matches_slot_with(entry, selector, tags, custom)? { return Ok(true); }
        }
        return Ok(false);
    }
    if let Some(kind) = slot.get("type").and_then(Value::as_str) {
        let canonical;
        let kind = if kind.contains(':') { kind } else {
            canonical = format!("minecraft:{kind}");
            &canonical
        };
        match kind {
            "neoforge:components" => {
                let items = slot.get("items").ok_or_else(|| format!("missing neoforge:components items in {slot}"))?;
                return matches_slot_with(items, selector, tags, custom);
            }
            "neoforge:compound" => {
                let children = slot.get("children").and_then(Value::as_array)
                    .ok_or_else(|| format!("missing neoforge:compound children in {slot}"))?;
                for child in children {
                    if matches_slot_with(child, selector, tags, custom)? { return Ok(true); }
                }
                return Ok(false);
            }
            "neoforge:difference" => {
                let base = slot.get("base").ok_or_else(|| format!("missing neoforge:difference base in {slot}"))?;
                let sub = slot.get("subtracted").ok_or_else(|| format!("missing neoforge:difference subtracted in {slot}"))?;
                return match selector.strip_prefix('#') {
                    None => Ok(matches_slot_with(base, selector, tags, custom)?
                        && !matches_slot_with(sub, selector, tags, custom)?),
                    Some(tag) => {
                        for item in tags.get(tag).into_iter().flatten() {
                            if matches_slot_with(base, item, tags, custom)?
                                && !matches_slot_with(sub, item, tags, custom)? {
                                return Ok(true);
                            }
                        }
                        Ok(false)
                    }
                };
            }
            "neoforge:intersection" => {
                let children = slot.get("children").and_then(Value::as_array)
                    .ok_or_else(|| format!("missing neoforge:intersection children in {slot}"))?;
                if children.is_empty() { return Ok(false); }
                let all_match = |item: &str| -> Result<bool, String> {
                    for child in children {
                        if !matches_slot_with(child, item, tags, custom)? { return Ok(false); }
                    }
                    Ok(true)
                };
                return match selector.strip_prefix('#') {
                    None => all_match(selector),
                    Some(tag) => {
                        for item in tags.get(tag).into_iter().flatten() {
                            if all_match(item)? { return Ok(true); }
                        }
                        Ok(false)
                    }
                };
            }
            _ => {
                if let Some(matcher) = custom(kind) {
                    return matcher(slot, selector, tags);
                }
            }
        }
    }
    let key = entry_id(slot).ok_or_else(|| format!("unsupported input ingredient {slot}"))?;
    Ok(intersects(&key, selector, tags))
}

#[cfg(test)]
pub(crate) fn matches_input(
    kind: &str,
    recipe: &Value,
    selector: &str,
    tags: &Tags,
) -> Result<Option<bool>, String> {
    matches_input_with(kind, recipe, selector, tags, &|_| None)
}

pub(crate) fn matches_input_with(
    kind: &str,
    recipe: &Value,
    selector: &str,
    tags: &Tags,
    custom: CustomIngredientLookup<'_>,
) -> Result<Option<bool>, String> {
    // build.381 special.json has only category. Horizon also represents
    // special crafting as data and exposes brewing outside RecipeManager.
    match kind {
        "minecraft:crafting_decorated_pot" |
        "minecraft:crafting_special_armordye" | "minecraft:crafting_special_bannerduplicate" |
        "minecraft:crafting_special_bookcloning" | "minecraft:crafting_special_firework_rocket" |
        "minecraft:crafting_special_firework_star" | "minecraft:crafting_special_firework_star_fade" |
        "minecraft:crafting_special_mapcloning" | "minecraft:crafting_special_mapextending" |
        "minecraft:crafting_special_repairitem" | "minecraft:crafting_special_shielddecoration" |
        "minecraft:crafting_special_shulkerboxcoloring" | "minecraft:crafting_special_suspiciousstew" |
        "minecraft:crafting_special_tippedarrow" | "minecraft:crafting_dye" |
        "minecraft:crafting_imbue" | "minecraft:crafting_transmute" | "minecraft:brewing" =>
            return Ok(Some(false)),
        _ => {}
    }
    let Ok(schema) = inputs(kind) else { return Ok(None); };
    let field = |name: &str| format!("invalid {kind} input field {name}");
    let slot = |name: &str| recipe.get(name).ok_or_else(|| field(name));
    match schema {
        Inputs::Pattern => {
            let keys = slot("key")?.as_object().ok_or_else(|| field("key"))?;
            for value in keys.values() {
                if matches_slot_with(value, selector, tags, custom)? { return Ok(Some(true)); }
            }
        }
        Inputs::List => {
            let values = slot("ingredients")?;
            if !values.is_array() { return Err(field("ingredients")); }
            return matches_slot_with(values, selector, tags, custom).map(Some);
        }
        Inputs::Single => return matches_slot_with(slot("ingredient")?, selector, tags, custom).map(Some),
        Inputs::Smithing => {
            validate_smithing(kind, recipe)?;
            for value in SMITHING_INPUTS.iter().filter_map(|name| recipe.get(*name)) {
                if matches_slot_with(value, selector, tags, custom)? { return Ok(Some(true)); }
            }
        },
    }
    Ok(Some(false))
}

// build.381 recipe_schema: only result is an OUTPUT ItemStack. Cooking
// experience is also OUTPUT but is not Replaceable. Trim has no result key.
pub(crate) fn output_stack(kind: &str) -> bool {
    matches!(kind, SHAPED | SHAPELESS | "kubejs:shaped" | "kubejs:shapeless" |
        "extendedcrafting:shaped_table" | "extendedcrafting:shapeless_table" |
        "dankstorage:upgrade" | "minecraft:smithing_transform" | "minecraft:stonecutting" |
        "minecraft:smelting" | "minecraft:blasting" | "minecraft:smoking" | "minecraft:campfire_cooking")
}

pub(crate) fn apply_output(
    id: &str, recipe: &mut Value, rules: &[OutputReplacement], tags: &Tags,
) -> Result<bool, String> {
    let Some(kind) = recipe["type"].as_str() else { return Ok(false) };
    let kind = resource(kind)?;
    if !output_stack(&kind) { return Ok(false); }
    let mut changed = false;
    for rule in rules.iter().filter(|r| r.selects(id, &kind)) {
        if let Some(stack) = recipe.get_mut("result") {
            changed |= replace_output_stack(&kind, stack, rule, tags)?;
        }
    }
    Ok(changed)
}

pub(crate) fn replace_output_stack(
    kind: &str, stack: &mut Value, rule: &OutputReplacement, tags: &Tags,
) -> Result<bool, String> {
    if stack.is_null() || stack.as_object().is_some_and(|m| m.is_empty()) { return Ok(false); }
    let item = stack.as_str().or_else(|| stack["id"].as_str())
        .ok_or_else(|| format!("unsupported replaceOutput result for {kind}"))?;
    let item = resource(item)?;
    let count = stack.get("count").map(|v| v.as_i64().ok_or("invalid output count")).transpose()?;
    if item == "minecraft:air" || count.is_some_and(|n| n <= 0)
        || !intersects(&item, &rule.from, tags) { return Ok(false); }
    let components = stack.get("components").map(|v| v.as_object().ok_or("invalid output components")).transpose()?;
    if item == rule.to && components.is_none_or(|m| m.is_empty()) { return Ok(false); }
    // ItemStackKJS.replaceThisWith copies only the old count onto the new stack.
    let mut result = mod_api::serde_json::json!({"id":rule.to});
    if let Some(n) = count { result["count"] = n.into(); }
    *stack = result;
    Ok(true)
}

pub(crate) fn builtin_inputs(kind: &str) -> bool {
    inputs(kind).is_ok()
}

pub(crate) fn apply(
    id: &str,
    recipe: &mut Value,
    rules: &[InputReplacement],
    tags: &Tags,
) -> Result<bool, String> {
    let Some(kind) = recipe.get("type").and_then(Value::as_str) else { return Ok(false) };
    let kind = if kind.contains(':') { kind.to_owned() } else { format!("minecraft:{kind}") };
    let mut selected = rules.iter().filter(|rule| rule.selects(id, &kind)).peekable();
    if selected.peek().is_none() { return Ok(false); }
    let schema = inputs(&kind)?;
    if matches!(schema, Inputs::Smithing) { validate_smithing(&kind, recipe)?; }
    let mut changed = false;
    for rule in selected {
        let mut replace = |slot: &mut Value| {
            let matches = |entry: &Value| entry_id(entry).is_some_and(|key| intersects(&key, &rule.from, tags));
            let hit = match slot.as_array() {
                Some(entries) => entries.iter().any(matches),
                None => entry_id(slot).is_some_and(|key| key != rule.to && intersects(&key, &rule.from, tags)),
            };
            if hit {
                *slot = Value::String(rule.to.clone());
                changed = true;
            }
        };
        match schema {
            Inputs::Pattern => if let Some(keys) = recipe.get_mut("key").and_then(Value::as_object_mut) {
                keys.values_mut().for_each(&mut replace);
            },
            Inputs::List => if let Some(slots) = recipe.get_mut("ingredients").and_then(Value::as_array_mut) {
                slots.iter_mut().for_each(&mut replace);
            },
            Inputs::Single => if let Some(slot) = recipe.get_mut("ingredient") { replace(slot); },
            Inputs::Smithing => for name in SMITHING_INPUTS {
                if let Some(slot) = recipe.get_mut(name) { replace(slot); }
            },
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::serde_json::json;

    #[test]
    fn find_recipes_input_only_checks_declared_slots() {
        // server_scripts/recipes/removals.js:431
        let item = "projecte:philosophers_stone";
        let tags = Tags::from([("t:tools".into(), HashSet::from([item.into()]))]);
        let check = |kind, recipe: Value| matches_input(kind, &recipe, item, &tags).unwrap();
        let shaped = json!({"pattern":["AA"],"key":{"A":["stone",{"item":item}]}});
        for kind in [SHAPED, "kubejs:shaped", "extendedcrafting:shaped_table", "dankstorage:upgrade"] {
            assert_eq!(check(kind, shaped.clone()), Some(true));
        }
        let list = json!({"ingredients":["stone",[{"tag":"t:tools"}]]});
        for kind in [SHAPELESS, "kubejs:shapeless", "extendedcrafting:shapeless_table"] {
            assert_eq!(check(kind, list.clone()), Some(true));
        }
        assert_eq!(check("minecraft:crafting_special_mapextending", list.clone()), Some(false));
        assert_eq!(check("minecraft:crafting_special_unknown", list.clone()), None);
        assert_eq!(check("t:owner", list), None);
        let output = json!({"key":{"A":"stone"},"ingredients":["stone"],"ingredient":"stone",
            "template":"stone","base":"stone","addition":"stone","result":{"id":item},"output":{"item":item}});
        for kind in [SHAPED, SHAPELESS, "minecraft:smelting", "minecraft:smithing_transform"] {
            assert_eq!(check(kind, output.clone()), Some(false));
        }
        assert_eq!(check("minecraft:stonecutting", json!({"ingredient":"#t:tools"})), Some(true));
        for name in ["template", "base", "addition"] {
            let mut trim = output.clone();
            trim[name] = json!(item);
            assert_eq!(check("minecraft:smithing_trim", trim), Some(true));
        }
    }

    #[test]
    fn owner_slot_uses_selector_stacks() {
        let tags = Tags::from([
            ("t:a".into(), HashSet::from(["minecraft:stone".into(), "t:other".into()])),
            ("t:b".into(), HashSet::from(["minecraft:stone".into()])),
            ("t:empty".into(), HashSet::new()),
        ]);
        assert!(matches_slot(&json!({"item":"stone"}), "#t:a", &tags).unwrap());
        assert!(matches_slot(&json!(["dirt",{"tag":"t:b"}]), "#t:a", &tags).unwrap());
        assert!(!matches_slot(&json!("#t:empty"), "#t:empty", &tags).unwrap());
        assert!(!matches_slot(&json!("#t:b"), "#t:missing", &tags).unwrap());
        assert!(matches_slot(&json!({"type":"t:custom","item":"stone"}), "#t:a", &tags).is_err());
    }

    fn rule(kind: &str, from: &str, to: &str) -> InputReplacement {
        InputReplacement::parse(&json!({"type":kind}), from, to).unwrap()
    }

    #[test]
    fn shaped_preserves_repeated_keys_and_non_inputs() {
        let mut recipe = json!({
            "type": SHAPED, "pattern": ["ABA", "CDA"],
            "key": {"A":{"item":"water_bucket"}, "B":"minecraft:water_bucket",
                    "C":{"type":"t:custom","item":"minecraft:water_bucket"},
                    "D":{"item":"minecraft:lava_bucket"}},
            "result":{"id":"minecraft:water_bucket"}
        });
        let mut expected = recipe.clone();
        expected["key"]["A"] = json!("#c:buckets/water");
        expected["key"]["B"] = json!("#c:buckets/water");
        let rules = [
            rule(SHAPED, "minecraft:water_bucket", "#c:buckets/water"),
            rule(SHAPELESS, "minecraft:lava_bucket", "#c:buckets/lava"),
        ];
        assert!(apply("t:id", &mut recipe, &rules, &HashMap::new()).unwrap());
        assert_eq!(recipe, expected);
    }

    #[test]
    fn alternatives_and_tags_replace_whole_slots_in_order() {
        let tags = HashMap::from([
            ("t:old".into(), HashSet::from(["t:a".into(), "t:b".into()])),
            ("t:first".into(), HashSet::from(["t:c".into()])),
            ("t:last".into(), HashSet::from(["t:c".into()])),
        ]);
        let mut recipe = json!({"type":SHAPELESS, "ingredients":[
            [{"item":"t:b"},{"tag":"t:old"}], {"item":"t:b"}, {"tag":"t:old"},
            ["t:b","t:a"], "#t:old", "t:a", "t:a", [{"tag":"t:missing"}]
        ]});
        let first = rule(SHAPELESS, "t:a", "#t:first");
        let last = rule(SHAPELESS, "t:c", "#t:last");
        let mut reverse = recipe.clone();
        let rules = [first.clone(), last.clone()];
        assert!(apply("t:id", &mut recipe, &rules, &tags).unwrap());
        assert_eq!(recipe["ingredients"], json!([
            "#t:last", {"item":"t:b"}, "#t:last", "#t:last", "#t:last",
            "#t:last", "#t:last", [{"tag":"t:missing"}]
        ]));
        assert!(!apply("t:id", &mut recipe, &rules, &tags).unwrap());
        assert!(apply("t:id", &mut reverse, &[last, first], &tags).unwrap());
        assert_eq!(reverse["ingredients"][0], "#t:first");
    }

    #[test]
    fn unrelated_serializers_and_processing_inputs_are_untouched() {
        let rules = [rule(SHAPELESS, "t:a", "#t:group")];
        for mut recipe in [
            json!({"type":"t:crafting_shapeless","ingredients":["t:a"]}),
            json!({"type":"minecraft:smelting","ingredient":{"item":"t:a"}}),
            json!({"type":SHAPELESS,"ingredient":"t:a","result":{"id":"t:a"}}),
        ] {
            let original = recipe.clone();
            assert!(!apply("t:id", &mut recipe, &rules, &HashMap::new()).unwrap());
            assert_eq!(recipe, original);
        }
    }

    #[test]
    fn id_filter_uses_current_tag_intersection_and_whole_alternatives() {
        let tags = Tags::from([
            ("t:from".into(), ["t:a".into(), "t:b".into()].into()),
            ("t:other".into(), ["t:b".into(), "t:c".into()].into()),
        ]);
        let rules = [
            InputReplacement::parse(&json!({"id":"one"}), "#t:from", "#t:other").unwrap(),
            rule(SHAPELESS, "t:c", "t:final"),
        ];
        let mut recipe = json!({"type":SHAPELESS, "ingredients":[
            "t:a", {"tag":"t:from"}, ["t:z",{"item":"t:b"}], "#t:missing", ["t:z","t:y"]
        ]});
        assert!(!apply("minecraft:one", &mut recipe, &rules, &Tags::new()).unwrap());
        assert!(!apply("minecraft:two", &mut recipe, &rules, &tags).unwrap());
        assert!(apply("minecraft:one", &mut recipe, &rules, &tags).unwrap());
        assert_eq!(recipe["ingredients"], json!(["t:final","t:final","t:final","#t:missing",["t:z","t:y"]]));
        let mut overlap = json!({"type":SHAPELESS, "ingredients":[{"tag":"t:other"}]});
        let rule = InputReplacement::parse(&json!({"id":"t:id"}), "#t:from", "t:new").unwrap();
        assert!(apply("t:id", &mut overlap, &[rule], &tags).unwrap());
        assert_eq!(overlap["ingredients"][0], "t:new");
    }

    #[test]
    fn id_does_not_infer_a_schema_from_field_names() {
        let rules = [InputReplacement::parse(&json!({"id":"t:id"}), "t:a", "t:b").unwrap()];
        let mut recipe = json!({"type":"t:crafting_shaped","key":{"X":"t:a"}});
        assert!(!apply("t:other", &mut recipe, &rules, &Tags::new()).unwrap());
        assert!(apply("t:id", &mut recipe, &rules, &Tags::new()).unwrap_err().contains("t:crafting_shaped"));
        assert_eq!(recipe["key"]["X"], "t:a");
    }

    #[test]
    fn transform_empty_slots_stay_absent_in_search_and_replacement() {
        let kind = "minecraft:smithing_transform";
        let tags = Tags::from([("t:bases".into(), HashSet::from(["t:a".into()]))]);
        for template in [false, true] {
            for addition in [false, true] {
                let mut recipe = json!({"type":kind,"base":"#t:bases","result":{"id":"t:out"}});
                if template { recipe["template"] = json!("t:pattern"); }
                if addition { recipe["addition"] = json!("t:extra"); }
                for (item, hit) in [("t:a", true), ("t:pattern", template), ("t:extra", addition),
                                    ("t:out", false), ("minecraft:air", false)] {
                    assert_eq!(matches_input(kind, &recipe, item, &tags).unwrap(), Some(hit));
                }
                let mut expected = recipe.clone();
                expected["base"] = json!("t:b");
                assert!(apply("t:id", &mut recipe, &[rule(kind,"t:a","t:b")], &tags).unwrap());
                assert_eq!(recipe, expected);
            }
        }
    }

    #[test]
    fn invalid_smithing_slots_fail_before_matching_or_editing() {
        for kind in ["minecraft:smithing_transform", "minecraft:smithing_trim"] {
            let rules = [rule(kind, "t:a", "t:b")];
            for name in SMITHING_INPUTS {
                for invalid in [None, Some(Value::Null), Some(json!([])), Some(json!("air")),
                                Some(json!({"item":"minecraft:air"})), Some(json!({}))] {
                    let mut recipe = json!({"type":kind,"template":"t:a","base":"t:a","addition":"t:a"});
                    if let Some(value) = invalid {
                        recipe[name] = value;
                    } else if kind == "minecraft:smithing_trim" || name == "base" {
                        recipe.as_object_mut().unwrap().remove(name);
                    } else { continue; }
                    let before = recipe.clone();
                    let error = format!("invalid {kind} input field {name}");
                    assert_eq!(matches_input(kind, &recipe, "t:a", &Tags::new()), Err(error.clone()));
                    assert_eq!(apply("t:id", &mut recipe, &rules, &Tags::new()), Err(error));
                    assert_eq!(recipe, before);
                }
            }
        }
    }

    #[test]
    fn scalar_schema_inputs_only_and_combined_filters() {
        let mut recipe = json!({"type":"minecraft:smithing_transform","template":"t:a",
            "base":{"item":"t:a"},"addition":"t:a","result":{"id":"t:a"}});
        let rules = [InputReplacement::parse(&json!({"id":"t:id","type":"smithing_transform"}), "t:a", "t:b").unwrap()];
        assert!(!apply("t:other", &mut recipe, &rules, &Tags::new()).unwrap());
        assert!(apply("t:id", &mut recipe, &rules, &Tags::new()).unwrap());
        for key in ["template","base","addition"] { assert_eq!(recipe[key], "t:b"); }
        assert_eq!(recipe["result"]["id"], "t:a");
        let mut cooking = json!({"type":"minecraft:smelting","ingredient":"t:a","result":"t:a"});
        assert!(!apply("t:id", &mut cooking, &rules, &Tags::new()).unwrap());
        assert!(apply("t:id", &mut cooking, &[rule("smelting","t:a","t:b")], &Tags::new()).unwrap());
        assert_eq!(cooking["ingredient"], "t:b");
        assert_eq!(cooking["result"], "t:a");
    }

    #[test]
    fn custom_and_neoforge_ingredients_match_or_fail_closed() {
        let tags = Tags::from([
            ("c:chests".into(), HashSet::from(["minecraft:chest".into(), "t:special_chest".into()])),
            ("t:potions".into(), HashSet::from(["minecraft:potion".into()])),
            ("t:special".into(), HashSet::from(["t:special_chest".into()])),
        ]);
        let comp = json!({"type":"neoforge:components","items":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:regeneration"}}});
        assert!(matches_slot(&comp, "minecraft:potion", &tags).unwrap());
        assert!(matches_slot(&comp, "#t:potions", &tags).unwrap());
        assert!(!matches_slot(&comp, "minecraft:stone", &tags).unwrap());

        let diff = json!({"type":"neoforge:difference","base":{"tag":"c:chests"},"subtracted":{"item":"t:special_chest"}});
        assert!(matches_slot(&diff, "minecraft:chest", &tags).unwrap());
        assert!(!matches_slot(&diff, "t:special_chest", &tags).unwrap());
        assert!(matches_slot(&diff, "#c:chests", &tags).unwrap());
        assert!(!matches_slot(&diff, "#t:special", &tags).unwrap());

        let inter = json!({"type":"neoforge:intersection","children":[{"tag":"c:chests"},{"tag":"t:special"}]});
        assert!(matches_slot(&inter, "t:special_chest", &tags).unwrap());
        assert!(!matches_slot(&inter, "minecraft:chest", &tags).unwrap());

        let custom = json!({"type":"t:registered"});
        assert!(matches_slot(&custom, "minecraft:chest", &tags).is_err());
        let lookup = |k: &str| -> Option<crate::recipe_providers::IngredientMatcher> {
            (k == "t:registered").then_some(|_, sel, tags| Ok(intersects("#c:chests", sel, tags)))
        };
        assert!(matches_slot_with(&custom, "minecraft:chest", &tags, &lookup).unwrap());
        assert!(!matches_slot_with(&custom, "minecraft:stone", &tags, &lookup).unwrap());
    }

    #[test]
    fn output_replacement_skips_unknown_empty_and_unchanged_results() {
        let rule = OutputReplacement::parse(&json!("one"), "stone", "stone").unwrap();
        for mut recipe in [
            json!({"type":"t:unknown","result":{"id":"stone","components":{"x:y":1}}}),
            json!({"type":SHAPED,"result":{"id":"stone","count":0,"components":{"x:y":1}}}),
            json!({"type":SHAPED,"result":"stone"}),
        ] {
            let before = recipe.clone();
            assert!(!apply_output("minecraft:one", &mut recipe, std::slice::from_ref(&rule), &Tags::new()).unwrap());
            assert_eq!(recipe, before);
        }
    }

    #[test]
    fn output_replacement_parses_id_custom_type_and_selects() {
        let by_id = OutputReplacement::parse(&json!("one"), "#c:ingots/iron", "iron_ingot").unwrap();
        assert_eq!(by_id, OutputReplacement {
            kind: None,
            id: Some("minecraft:one".into()),
            from: "#c:ingots/iron".into(),
            to: "minecraft:iron_ingot".into(),
        });
        assert!(by_id.selects("minecraft:one", "t:custom_machine"));
        assert!(!by_id.selects("minecraft:two", "t:custom_machine"));

        let custom = OutputReplacement::parse(&json!({"type":"t:custom_machine"}), "stone", "t:out").unwrap();
        assert_eq!(custom, OutputReplacement {
            kind: Some("t:custom_machine".into()),
            id: None,
            from: "minecraft:stone".into(),
            to: "t:out".into(),
        });
        assert!(custom.selects("t:any", "t:custom_machine"));
        assert!(!custom.selects("t:any", SHAPED));
        assert!(InputReplacement::parse(&json!({"type":"t:custom_machine"}), "stone", "t:out").is_err());

        let both = OutputReplacement::parse(&json!({"id":"one","type":"smelting"}), "#planks", "t:plank").unwrap();
        assert_eq!(both, OutputReplacement {
            kind: Some("minecraft:smelting".into()),
            id: Some("minecraft:one".into()),
            from: "#minecraft:planks".into(),
            to: "t:plank".into(),
        });
        assert!(both.selects("minecraft:one", "minecraft:smelting"));
        assert!(!both.selects("minecraft:two", "minecraft:smelting"));
        assert!(!both.selects("minecraft:one", SHAPED));
    }

    #[test]
    fn output_replacement_rejects_tag_target_and_invalid_selectors() {
        for target in ["#c:ingots/iron", "#planks", "/stone/", "air"] {
            assert!(OutputReplacement::parse(&json!({"id":"t:id"}), "stone", target).is_err());
        }
        for bad_selector in [
            json!("*"),
            json!("-"),
            json!("/t:id/"),
            json!({}),
            json!({"mod":"t"}),
            json!({"type":1}),
            json!({"id":"/t:id/"}),
        ] {
            assert!(OutputReplacement::parse(&bad_selector, "stone", "dirt").is_err());
        }
        assert!(OutputReplacement::parse(&json!({"id":"t:id"}), "/stone/", "dirt").is_err());
    }
}
