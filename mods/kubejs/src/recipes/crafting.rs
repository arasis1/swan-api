use super::{Cursor, Error, arrays::{Arrays, Element}, literal::quoted};
use std::collections::HashSet;
use mod_api::serde_json::{self, Value};

// The 1.21.1 pack uses single-key ingredient objects. Horizon walks a
// string as an item or tag and treats objects as typed ingredients.
// Never rewrite a mod serializer, a component predicate or a result stack.
pub(crate) fn vanilla_slots(kind: &str, json: &mut String) -> Result<(), &'static str> {
    if !matches!(kind, "minecraft:crafting_shaped" | "minecraft:crafting_shapeless" |
        "minecraft:smelting" | "minecraft:blasting" | "minecraft:smoking" |
        "minecraft:campfire_cooking" | "minecraft:stonecutting" | "minecraft:smithing_transform")
        || !(json.contains(r#""tag":"#) || json.contains(r#""item":"#))
    {
        return Ok(());
    }
    let mut recipe: Value = serde_json::from_str(json).map_err(|_| "invalid vanilla recipe JSON")?;
    let mut changed = false;
    let mut convert = |slot: &mut Value| {
        let Some(fields) = slot.as_object().filter(|o| o.len() == 1) else { return; };
        let tag = fields.contains_key("tag");
        let Some(id) = fields.get(if tag { "tag" } else { "item" }).and_then(Value::as_str) else { return; };
        if !super::event::resource_id(id) { return; }
        *slot = Value::String(if tag { format!("#{id}") } else { id.to_owned() });
        changed = true;
    };
    match kind {
        "minecraft:crafting_shaped" => {
            if let Some(keys) = recipe.get_mut("key").and_then(Value::as_object_mut) {
                keys.values_mut().for_each(&mut convert);
            }
        }
        "minecraft:crafting_shapeless" => {
            if let Some(inputs) = recipe.get_mut("ingredients").and_then(Value::as_array_mut) {
                inputs.iter_mut().for_each(&mut convert);
            }
        }
        // Only absent transform slots are empty. Trim needs a separate pattern
        // holder in 26.3 which the 1.21.1 schema does not supply.
        "minecraft:smithing_transform" => {
            for name in super::replacement::SMITHING_INPUTS {
                if let Some(slot) = recipe.get_mut(name) { convert(slot); }
            }
        }
        _ => if let Some(slot) = recipe.get_mut("ingredient") { convert(slot); },
    }
    if changed { *json = recipe.to_string(); }
    Ok(())
}

impl Cursor<'_> {
    pub(super) fn crafting(&mut self, shaped: bool, arrays: &Arrays) -> Result<(String, String), Error> {
        let result = self.result_stack()?;
        self.expect(",")?;
        let serializer = if shaped {
            "minecraft:crafting_shaped"
        } else {
            "minecraft:crafting_shapeless"
        };
        let mut json = format!(r#"{{"type":"{serializer}","result":{result}"#);
        if shaped {
            self.shaped_inputs(&mut json)?;
        } else {
            self.shapeless_inputs(&mut json, arrays)?;
        }
        self.eat(",")?;
        self.skip()?;
        if !self.remaining().starts_with(')') {
            return Err(self.error("expected end of crafting arguments"));
        }
        json.push('}');
        Ok((serializer.into(), json))
    }

    fn shaped_inputs(&mut self, json: &mut String) -> Result<(), Error> {
        self.expect("[")?;
        json.push_str(r#","pattern":["#);
        let mut symbols = HashSet::new();
        let mut width = 0;
        let mut height = 0;
        while !self.eat("]")? {
            let row = self.string_value()?;
            let cells = row.encode_utf16().count();
            if height == 3 || !(1..=3).contains(&cells) || (height != 0 && width != cells) {
                return Err(self.error("expected a rectangular pattern within 3x3"));
            }
            if height != 0 {
                json.push(',');
            }
            height += 1;
            width = cells;
            // Horizon trims the outer spaces when loading the recipe.
            quoted(json, &row);
            symbols.extend(row.chars().filter(|&c| c != ' '));
            if !self.eat(",")? {
                self.expect("]")?;
                break;
            }
        }
        if symbols.is_empty() {
            return Err(self.error("empty crafting pattern"));
        }
        self.expect(",")?;
        self.expect("{")?;
        json.push_str(r#"],"key":{"#);
        let mut seen = HashSet::new();
        while !self.eat("}")? {
            let key = match self.remaining().as_bytes().first() {
                Some(b'\'' | b'"') => self.string()?,
                Some(b'0'..=b'9') => {
                    let digit = self.remaining()[..1].to_owned();
                    self.pos += 1;
                    digit
                }
                _ => self.ident()?,
            };
            let Some(symbol) = key.chars().next() else {
                return Err(self.error("empty crafting key"));
            };
            if key.encode_utf16().count() != 1 || symbol == '\0' || !symbols.contains(&symbol) {
                return Err(self.error(format!("invalid or unused crafting key {key:?}")));
            }
            if !seen.insert(symbol) {
                return Err(self.error(format!("duplicate crafting key {key:?}")));
            }
            self.expect(":")?;
            let (count, ingredient) = self.crafting_ingredient(false)?;
            if count != 1 {
                return Err(self.error("expected one ingredient per pattern key"));
            }
            if seen.len() > 1 {
                json.push(',');
            }
            quoted(json, &key);
            json.push(':');
            json.push_str(&ingredient);
            if !self.eat(",")? {
                self.expect("}")?;
                break;
            }
        }
        if seen != symbols {
            return Err(self.error("missing crafting key for pattern"));
        }
        json.push('}');
        Ok(())
    }

    fn shapeless_inputs(&mut self, json: &mut String, arrays: &Arrays) -> Result<(), Error> {
        json.push_str(r#","ingredients":["#);
        if !self.eat("[")? {
            let name = self.ident()?;
            let values = match self.binding.as_ref().and_then(|b| b.get(&name)) {
                Some(Element::Array(values)) => values,
                None => arrays.get(&name).ok_or_else(|| self.error("expected a bound ingredient list"))?,
                _ => return Err(self.error("expected a bound ingredient list")),
            };
            if !(1..=9).contains(&values.len()) { return Err(self.error("invalid ingredient list length")); }
            let mut slots = 0;
            for value in values {
                let Element::Text(s) = value else {
                    return Err(self.error("expected an ingredient string"));
                };
                let (count, ingredient) = self.string_ingredient(s, true)?;
                if count > 9 - slots {
                    return Err(self.error("shapeless ingredients must fit in 1 to 9 slots"));
                }
                for _ in 0..count {
                    if slots != 0 { json.push(','); }
                    json.push_str(&ingredient);
                    slots += 1;
                }
            }
            json.push(']');
            return Ok(());
        }
        let mut slots = 0;
        while !self.eat("]")? {
            let (count, ingredient) = self.crafting_ingredient(true)?;
            if count == 0 || count > 9 - slots {
                return Err(self.error("shapeless ingredients must fit in 1 to 9 slots"));
            }
            for _ in 0..count {
                if slots != 0 {
                    json.push(',');
                }
                json.push_str(&ingredient);
                slots += 1;
            }
            if !self.eat(",")? {
                self.expect("]")?;
                break;
            }
        }
        if slots == 0 {
            return Err(self.error("empty shapeless ingredients"));
        }
        json.push(']');
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smithing_preserves_non_plain_inputs_and_absent_slots() {
        use serde_json::json;
        for base in [json!({"item":"t:one","components":{}}), json!({"tag":"#t:bad"}),
            json!({"item":42}), json!({"type":"t:custom","item":"t:one"}),
            json!([{"item":"t:one"},{"tag":"t:two"}]), json!([]), Value::Null] {
            let original = json!({"base":base,"addition":{"tag":"t:ores"},"result":{"item":"t:out"}});
            let mut body = original.to_string();
            for kind in ["minecraft:smithing_trim", "t:smithing_transform"] {
                vanilla_slots(kind, &mut body).unwrap();
                assert_eq!(body, original.to_string());
            }
            vanilla_slots("minecraft:smithing_transform", &mut body).unwrap();
            let mut expected = original;
            expected["addition"] = json!("#t:ores");
            assert_eq!(body, expected.to_string());
        }
    }

    #[test]
    fn converts_only_plain_vanilla_ingredient_slots() {
        let mut body = String::from(r#"{"ingredients":[{"tag":"t:ores"},{"item":"t:tool"},{"type":"t:custom","item":"t:other"}],"result":{"item":"t:raw"}}"#);
        let original = body.clone();
        vanilla_slots("t:crafting_shapeless", &mut body).unwrap();
        assert_eq!(body, original);
        vanilla_slots("minecraft:crafting_shapeless", &mut body).unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value["ingredients"], serde_json::json!(["#t:ores","t:tool",{"type":"t:custom","item":"t:other"}]));
        assert_eq!(value["result"], serde_json::json!({"item":"t:raw"}));
    }

    #[test]
    fn shaped_alternatives_share_one_pattern_key() {
        let mut cursor = Cursor::new(r##""ftbstuff:stone_hammer", ["RSR"," S "," S "], {
            R: "#c:cobblestones", S: ["ftbstuff:stone_rod", "minecraft:stick", ],
        })"##);
        let (_, json) = cursor.crafting(true, &Default::default()).unwrap();
        let recipe: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(recipe["key"], serde_json::json!({
            "R":"#c:cobblestones", "S":["ftbstuff:stone_rod","minecraft:stick"]
        }));
        assert_eq!(cursor.remaining(), ")");
    }

    #[test]
    fn oritech_door_preserves_padding_and_keys() {
        // oritech.js:105
        let source = r##"Item.of("oritech:tech_door", 1), ["SS ", "CC ", "SS "], {
            C: "#c:ingots/copper", S: "#c:ingots/steel",
        }).id("ftb:oritech/crafting/techdoor")"##;
        let mut cursor = Cursor::new(source);
        let (serializer, json) = cursor.crafting(true, &Default::default()).unwrap();
        assert_eq!(serializer, "minecraft:crafting_shaped");
        assert_eq!(json, concat!(
            r#"{"type":"minecraft:crafting_shaped","result":{"id":"oritech:tech_door"},"#,
            r#""pattern":["SS ","CC ","SS "],"#,
            r##""key":{"C":"#c:ingots/copper","S":"#c:ingots/steel"}}"##,
        ));
        assert!(cursor.remaining().starts_with(").id("));
    }

    #[test]
    fn rs2_binding_spreads_counts_but_keeps_single_alternative() {
        // rs2.js:52
        let source = r#""4x refinedstorage:processor_binding",
            ["2x minecraft:slime_ball", "minecraft:clay_ball", ["minecraft:redstone"]])"#;
        let mut cursor = Cursor::new(source);
        let (serializer, json) = cursor.crafting(false, &Default::default()).unwrap();
        assert_eq!(serializer, "minecraft:crafting_shapeless");
        assert_eq!(json, concat!(
            r#"{"type":"minecraft:crafting_shapeless","#,
            r#""result":{"id":"refinedstorage:processor_binding","count":4},"#,
            r#""ingredients":["minecraft:slime_ball","minecraft:slime_ball","#,
            r#""minecraft:clay_ball","minecraft:redstone"]}"#,
        ));
        assert_eq!(cursor.remaining(), ")");
    }

    #[test]
    fn rejects_invalid_patterns_keys_and_slot_counts() {
        for args in [
            "[' '], {}",
            "['AA','A'], {A:'minecraft:stone'}",
            "['AAAA'], {A:'minecraft:stone'}",
            "['A','A','A','A'], {A:'minecraft:stone'}",
            "['AB'], {A:'minecraft:stone'}",
            "['A'], {A:'minecraft:stone', B:'minecraft:dirt'}",
            "['A'], {A:'minecraft:stone', 'A':'minecraft:dirt'}",
            "['1'], {1:'minecraft:stone', '1':'minecraft:dirt'}",
            "[]",
            "['9x minecraft:stone','minecraft:dirt']",
        ] {
            let source = format!("'minecraft:stone', {args})");
            let mut cursor = Cursor::new(&source);
            assert!(cursor.crafting(args.contains('{'), &Default::default()).is_err(), "{args}");
        }
    }
}
