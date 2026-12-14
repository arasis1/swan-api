//! KubeRecipe.ingredientAction appends holders. The first matching action
//! wins per slot at craft time, so never combine or deduplicate these calls.
use super::{Arrays, Cursor, Error, Output, filter::resource, resource_id};
use mod_api::serde_json::{self, Value, json};

const ACTIONS: &str = "kubejs:ingredient_actions";

fn int(value: &Value) -> Result<i32, String> {
    value.as_i64().and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| "expected an integer slot index or damage".into())
}

fn ingredient(value: &Value) -> Result<Value, String> {
    match value {
        Value::String(s) if s == "*" => Ok(json!({"type":"kubejs:wildcard"})),
        Value::String(s) if s.starts_with('#') => Ok(json!({"tag":resource(&s[1..])?})),
        Value::String(s) if !s.starts_with(['/', '-']) => {
            let id = resource(s)?;
            if id == "minecraft:air" { return Err("empty item in action ingredient".into()); }
            Ok(json!({"item":id}))
        }
        Value::Object(obj) if obj.len() == 1 => {
            if let Some(id) = value["item"].as_str() {
                return Ok(json!({"item":resource(id)?}));
            }
            if let Some(tag) = value["tag"].as_str() {
                return Ok(json!({"tag":resource(tag)?}));
            }
            Err("expected an item or tag in action ingredient".into())
        }
        Value::Array(options) if !options.is_empty() => {
            if options.iter().any(Value::is_array) {
                return Err("nested action ingredient alternatives are unsupported".into());
            }
            let mut entries = options.iter().map(ingredient).collect::<Result<Vec<_>,_>>()?;
            Ok(if entries.len() == 1 { entries.remove(0) } else { Value::Array(entries) })
        }
        _ => Err("unsupported ingredient in crafting slot filter".into()),
    }
}

// SlotFilter.wrap accepts a slot number, an ingredient string or a record.
// The holder codec omits the empty filter and the default index (-1).
fn slot_filter(value: &Value) -> Result<Option<Value>, String> {
    let (item, index) = match value {
        Value::Number(_) => (None, int(value)?),
        Value::String(_) => (Some(value), -1),
        Value::Object(fields) if fields.keys().all(|k| matches!(k.as_str(), "item" | "index")) =>
            (fields.get("item"), fields.get("index").map(int).transpose()?.unwrap_or(-1)),
        _ => return Err("expected an item, index or {item, index} slot filter".into()),
    };
    let mut filter = json!({});
    if let Some(item) = item
        && !matches!(item.as_str(), Some("" | "-" | "air" | "minecraft:air"))
    {
        filter["item"] = ingredient(item)?;
    }
    if index != -1 { filter["index"] = index.into(); }
    Ok((filter != json!({})).then_some(filter))
}

impl Cursor<'_> {
    fn action_stack(&self, arg: &Value) -> Result<Value, String> {
        if let Some(text) = arg.as_str() {
            let stack = self.stack_json(text, None).map_err(|e| e.message)?;
            return serde_json::from_str(&stack).map_err(|e| e.to_string());
        }
        // Item.of and local ItemStacks are already encoded by literal_value.
        let fields = arg.as_object().ok_or("expected replacement ItemStack")?;
        if fields.keys().any(|k| !matches!(k.as_str(), "id" | "count" | "components"))
            || !arg["id"].as_str().is_some_and(|id| resource_id(id) && id != "minecraft:air")
            || fields.get("count").is_some_and(|n| !n.as_u64().is_some_and(|n| (1..=99).contains(&n)))
            || fields.get("components").is_some_and(|v| !v.as_object().is_some_and(|map|
                map.iter().all(|(key, v)| resource_id(key) && !v.is_null())))
        {
            return Err("invalid replacement ItemStack".into());
        }
        Ok(arg.clone())
    }

    fn action_holder(&self, method: &str, args: &[Value]) -> Result<Value, String> {
        let action = match (method, args) {
            ("keepIngredient", [_]) => json!({"type":"kubejs:keep"}),
            ("consumeIngredient", [_]) => json!({"type":"kubejs:consume"}),
            ("damageIngredient", [_]) => json!({"type":"kubejs:damage","damage":1}),
            ("damageIngredient", [_, n]) => json!({"type":"kubejs:damage","damage":int(n)?}),
            ("replaceIngredient", [_, item]) => json!({"type":"kubejs:replace","item":self.action_stack(item)?}),
            ("customIngredientAction", [_, Value::String(id)]) => json!({"type":"kubejs:custom","id":id}),
            _ => return Err(format!("unsupported crafting action or arguments .{method}")),
        };
        let mut holder = json!({"action":action});
        if let Some(filter) = slot_filter(&args[0])? { holder["filter"] = filter; }
        Ok(holder)
    }

    pub(super) fn crafting_chain(&mut self, method: &str, arrays: &Arrays, out: &mut Output,
        serializer: &mut String, body: &mut String) -> Result<Option<String>, Error>
    {
        let mut id = None;
        let mut actions = Vec::new();
        loop {
            let end = self.pos;
            if !self.eat(".")? {
                self.pos = end;
                break;
            }
            self.skip()?;
            let line = self.line();
            let step = self.ident()?;
            if step == "id" {
                if id.is_some() { return Err(self.error("duplicate crafting recipe id call")); }
                id = Some(self.read_recipe_id(out)?);
            } else {
                let (args, bytes) = self.schema_args(&step, arrays)?;
                out.account(self, step.len() + bytes)?;
                actions.push(self.action_holder(&step, &args).map_err(|message| Error { line, message })?);
            }
        }
        self.statement_end()?;
        if !actions.is_empty() {
            // ShapedKubeRecipe and ShapelessKubeRecipe only fall back to the
            // vanilla serializer when the extra crafting fields are absent.
            let mut recipe: Value = serde_json::from_str(body).map_err(|e| self.error(e.to_string()))?;
            *serializer = format!("kubejs:{method}");
            recipe["type"] = Value::String(serializer.clone());
            recipe[ACTIONS] = Value::Array(actions);
            *body = recipe.to_string();
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::compile;

    #[test]
    fn preserves_first_match_order_and_stack_fields_on_either_side_of_id() {
        let rows = compile(r#"ServerEvents.recipes(e => {
            const returned = Item.of('t:tool[t:mode="t:new"]', 2);
            e.shaped('2x t:out', ['AA',' B'], {A:'t:tool', B:'#t:parts'})
                .keepIngredient({item:'#t:parts',index:2})
                .id('t:pattern')
                .replaceIngredient('t:tool', returned)
                .damageIngredient('t:tool')
                .consumeIngredient(-1)
                .customIngredientAction(0, 'after slot');
            e.shapeless('t:out', ['t:tool','t:tool']).id('t:ordinary');
        })"#).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "t:pattern");
        assert_eq!(rows[0].serializer, "kubejs:shaped");
        let body: Value = serde_json::from_str(&rows[0].json).unwrap();
        assert_eq!(body["type"], rows[0].serializer);
        assert_eq!(body["pattern"], json!(["AA"," B"]));
        assert_eq!(body["key"], json!({"A":"t:tool","B":"#t:parts"}));
        assert_eq!(body["result"], json!({"id":"t:out","count":2}));
        assert_eq!(body[ACTIONS], json!([
            {"action":{"type":"kubejs:keep"},"filter":{"item":{"tag":"t:parts"},"index":2}},
            {"action":{"type":"kubejs:replace","item":{"id":"t:tool","count":2,"components":{"t:mode":"t:new"}}},
             "filter":{"item":{"item":"t:tool"}}},
            {"action":{"type":"kubejs:damage","damage":1},"filter":{"item":{"item":"t:tool"}}},
            {"action":{"type":"kubejs:consume"}},
            {"action":{"type":"kubejs:custom","id":"after slot"},"filter":{"index":0}}
        ]));
        assert_eq!(rows[1].serializer, "minecraft:crafting_shapeless");
        assert!(!rows[1].json.contains(ACTIONS));
    }

    #[test]
    fn bound_filters_and_explicit_damage_preserve_duplicate_slots() {
        let rows = compile(r#"ServerEvents.recipes(e => {
            const tools = ['t:first','t:second'];
            tools.forEach(tool => {
                e.shapeless('t:out', ['2x t:base', Item.of(tool)])
                    .damageIngredient(tool, 3).keepIngredient({index: 0})
                    .replaceIngredient({item:['stone','#t:parts']},'bucket').id(tool)
            });
        })"#).unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            let body: Value = serde_json::from_str(&row.json).unwrap();
            assert_eq!(body["type"], "kubejs:shapeless");
            assert_eq!(body["ingredients"], json!(["t:base","t:base",row.id]));
            assert_eq!(body[ACTIONS], json!([
                {"action":{"type":"kubejs:damage","damage":3},"filter":{"item":{"item":row.id}}},
                {"action":{"type":"kubejs:keep"},"filter":{"index":0}},
                {"action":{"type":"kubejs:replace","item":{"id":"minecraft:bucket"}},
                 "filter":{"item":[{"item":"minecraft:stone"},{"tag":"t:parts"}]}}
            ]));
        }
    }

    #[test]
    fn rejects_unknown_actions_filters_and_partial_chains() {
        for chain in [
            ".keepIngredient()", ".keepIngredient({slot:0})", ".damageIngredient(1,1.5)",
            ".consumeIngredient('t:x',2)", ".replaceIngredient('t:x','#t:tag')",
            ".keepIngredient('/x/')", ".keepIngredient({item:{type:'x:unknown'}})",
            ".damageIngredient('t:a').unhandled(1)", ".id('t:already')",
            ".customIngredientAction(1, () => {})",
        ] {
            let script = format!("ServerEvents.recipes(e=>{{e.shapeless('t:z',['t:y']).id('t:z');
                e.shapeless('t:x',['t:a']){chain}.id('t:x')}})");
            assert!(compile(&script).is_err(), "{chain}");
        }
        assert!(compile("ServerEvents.recipes(e=>{e.smelting('t:a','t:b').keepIngredient(0).id('t:r')})").is_err());
    }
}
