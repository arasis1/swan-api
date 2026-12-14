use super::{InputReplacement, filter::resource};
use mod_api::serde_json::Value;
use std::collections::{HashMap, HashSet};

type Tags = HashMap<String, HashSet<String>>;
const SHAPED: &str = "minecraft:crafting_shaped";
const SHAPELESS: &str = "minecraft:crafting_shapeless";

// build.381 data/*/kubejs/recipe_schema: only ingredient components with
// role=input. Never infer a serializer's schema from its JSON field names.
enum Inputs { Pattern, List, Single, Smithing }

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

fn literal(text: &str) -> Result<String, String> {
    if text.starts_with('/') {
        return Err(format!("unsupported replaceInput pattern {text:?}"));
    }
    resource(text)
}

fn ingredient(text: &str) -> Result<String, String> {
    match text.strip_prefix('#') {
        Some(tag) => Ok(format!("#{}", literal(tag)?)),
        None => literal(text),
    }
}

impl InputReplacement {
    pub(super) fn parse(selector: &Value, from: &str, to: &str) -> Result<Self, String> {
        // RecipeFilter.wrap treats a bare string as an ID, except for its
        // two constant filters and regular expressions.
        if let Some(id) = selector.as_str() {
            if matches!(id, "*" | "-") {
                return Err("unsupported constant replaceInput filter".into());
            }
            return Ok(Self {
                kind: None, id: Some(literal(id)?), from: ingredient(from)?, to: ingredient(to)?,
            });
        }
        let fields = selector.as_object().filter(|obj| !obj.is_empty()
            && obj.keys().all(|key| matches!(key.as_str(), "type" | "id")))
            .ok_or("replaceInput requires a type or id filter")?;
        let field = |name: &str| fields.get(name).map(|v| {
            literal(v.as_str().ok_or("expected literal replaceInput filter")?)
        }).transpose();
        let kind = field("type")?;
        if let Some(kind) = &kind { inputs(kind)?; }
        Ok(Self { kind, id: field("id")?, from: ingredient(from)?, to: ingredient(to)? })
    }

    fn selects(&self, id: &str, kind: &str) -> bool {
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

// IngredientKJS.matches(exact=false) tests every stack of the selector
// against the slot. Equal tag names alone do not match an empty tag.
fn intersects(a: &str, b: &str, tags: &Tags) -> bool {
    match (a.strip_prefix('#'), b.strip_prefix('#')) {
        (None, None) => a == b,
        (Some(tag), None) => tags.get(tag).is_some_and(|set| set.contains(b)),
        (None, Some(tag)) => tags.get(tag).is_some_and(|set| set.contains(a)),
        (Some(x), Some(y)) => tags.get(x).zip(tags.get(y)).is_some_and(|(x,y)| !x.is_disjoint(y)),
    }
}

pub(crate) fn matches_slot(slot: &Value, selector: &str, tags: &Tags) -> Result<bool, String> {
    if let Some(entries) = slot.as_array() {
        for entry in entries {
            if matches_slot(entry, selector, tags)? { return Ok(true); }
        }
        return Ok(false);
    }
    let key = entry_id(slot).ok_or_else(|| format!("unsupported input ingredient {slot}"))?;
    Ok(intersects(&key, selector, tags))
}

pub(crate) fn matches_input(
    kind: &str,
    recipe: &Value,
    selector: &str,
    tags: &Tags,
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
                if matches_slot(value, selector, tags)? { return Ok(Some(true)); }
            }
        }
        Inputs::List => {
            let values = slot("ingredients")?;
            if !values.is_array() { return Err(field("ingredients")); }
            return matches_slot(values, selector, tags).map(Some);
        }
        Inputs::Single => return matches_slot(slot("ingredient")?, selector, tags).map(Some),
        Inputs::Smithing => for name in ["template", "base", "addition"] {
            if matches_slot(slot(name)?, selector, tags)? { return Ok(Some(true)); }
        },
    }
    Ok(Some(false))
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
            Inputs::Smithing => for name in ["template", "base", "addition"] {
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
}
