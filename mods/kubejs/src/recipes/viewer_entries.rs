//! RecipeViewerEvents.removeEntries("item") selections shared by server and client.
use super::{Cursor, Error, Globals, arrays::Element, event::resource_id, filter::IdPattern, listeners::Function};
use mod_api::serde_json::{self, Value};
use mod_api::{PayloadCodec, PayloadDecodeError, PayloadReader, PayloadWriter, payload_schema_leaf};
use std::collections::BTreeMap;

const MAX_COMPONENT_DEPTH: usize = 32;

pub struct ItemFilter {
    pub id: String,
    pub components: BTreeMap<String, Value>,
    pattern: Option<IdPattern>,
}

// ItemData.removedEntries is an ordered list. Its owner frames the list and
// the rest of the packet. Each entry stores the original selector and a
// canonical component map, never a registry expansion or a compiled pattern.
impl PayloadCodec for ItemFilter {
    fn encode(&self, out: &mut PayloadWriter) {
        out.string(&self.id);
        // String keys and JSON values are always serializable.
        out.string(&serde_json::to_string(&self.components).expect("JSON component map"));
    }

    fn decode(input: &mut PayloadReader<'_>) -> Result<Self, PayloadDecodeError> {
        use PayloadDecodeError::InvalidValue;
        let selector = input.string()?;
        // The wire selector is never a script or an inline component patch.
        let mut filter = Self::selector(&selector).map_err(|_| InvalidValue)?;
        let json = input.string()?;
        let components: BTreeMap<String, Value> =
            serde_json::from_str(&json).map_err(|_| InvalidValue)?;
        if (!components.is_empty() && !resource_id(&selector))
            || components.iter().any(|(key, value)| !resource_id(key) || !component_value(value, 0))
            // Reject duplicate keys, including inside nested compounds.
            || serde_json::to_string(&components).map_err(|_| InvalidValue)? != json
        {
            return Err(InvalidValue);
        }
        filter.components = components;
        Ok(filter)
    }

    fn schema(_: &mut Vec<std::any::TypeId>) -> u64 {
        payload_schema_leaf("kubejs:viewer_item_filter/1")
    }
}

// Match viewer_value's domain without interpreting received strings as JS or SNBT.
fn component_value(value: &Value, depth: usize) -> bool {
    if depth >= MAX_COMPONENT_DEPTH { return false; }
    match value {
        Value::Null => false,
        Value::Bool(_) | Value::String(_) => true,
        Value::Number(n) => n.as_i64().is_some_and(|i| i32::try_from(i).is_ok()),
        Value::Object(map) => map.values().all(|v| component_value(v, depth + 1)),
        Value::Array(items) => items.first().is_none_or(|first| items.iter().all(|v| {
            std::mem::discriminant(v) == std::mem::discriminant(first) && component_value(v, depth + 1)
        })),
    }
}

// The compiled expression is derived from the original selector.
impl PartialEq for ItemFilter {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.components == other.components
    }
}

impl std::fmt::Debug for ItemFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ItemFilter").field("id", &self.id).field("components", &self.components).finish()
    }
}

impl ItemFilter {
    // IngredientWrapper.read calls DataComponentIngredient.of(false, ...).
    // Compare required components on a resolved stack, leaving other components alone.
    pub fn matches(&self, id: &str, components: &Value) -> bool {
        if let Some(pattern) = &self.pattern { return pattern.matches(id); }
        if let Some(namespace) = self.id.strip_prefix('@') {
            return id.split_once(':').is_some_and(|(ns, _)| ns == namespace);
        }
        self.id == "*" || (self.id == id
            && self.components.iter().all(|(key, value)| components.get(key) == Some(value)))
    }

    fn selector(text: &str) -> Result<Self, &'static str> {
        if let Some(body) = text.strip_prefix('/').and_then(|s| s.strip_suffix('/')) {
            // RegExIngredient uses Matcher.find on the whole stack ID. An
            // unanchored trailing .* cannot change whether a match exists.
            let body = body.strip_suffix(".*").unwrap_or(body);
            let pattern = IdPattern::parse(&format!("/{body}/"))
                .map_err(|_| "unsupported viewer item regex")?;
            return Ok(Self { id: text.into(), components: BTreeMap::new(), pattern: Some(pattern) });
        }
        if text == "*" || text.strip_prefix('@').is_some_and(|ns| resource_id(&format!("{ns}:x")))
            || (resource_id(text) && text != "minecraft:air") {
            return Ok(Self { id: text.into(), components: BTreeMap::new(), pattern: None });
        }
        Err("expected viewer item selector")
    }

    fn parse(text: &str) -> Result<Self, &'static str> {
        let text = text.trim();
        if text.starts_with(['@', '*']) || (text.starts_with('/') && text.ends_with('/')) {
            return Self::selector(text);
        }
        let end = text.find(['[', '{']).unwrap_or(text.len());
        let id = qualified(&text[..end])?;
        if id == "minecraft:air" { return Err("expected viewer item ID"); }
        let mut components = BTreeMap::new();
        let mut c = Cursor::new(&text[end..]);
        if c.eat("[").map_err(|_| "invalid viewer components")? {
            while !c.eat("]").map_err(|_| "unterminated viewer components")? {
                let (key, _) = c.remaining().split_once('=').ok_or("expected viewer component assignment")?;
                c.pos += key.len() + 1;
                let value = c.viewer_value(0).map_err(|_| "invalid viewer component value")?;
                components.insert(qualified(key.trim())?, value);
                if !c.eat(",").map_err(|_| "invalid viewer components")? {
                    c.expect("]").map_err(|_| "unterminated viewer components")?;
                    break;
                }
            }
        }
        // A trailing compound is CUSTOM_DATA, even when its keys happen to be
        // component IDs.
        if c.remaining().starts_with('{') {
            let value = c.viewer_value(0).map_err(|_| "invalid viewer custom data")?;
            components.insert("minecraft:custom_data".into(), value);
        }
        if !c.remaining().is_empty() { return Err("unexpected viewer component suffix"); }
        Ok(Self { id, components, pattern: None })
    }
}

fn qualified(text: &str) -> Result<String, &'static str> {
    let id = if text.contains(':') { text.to_owned() } else { format!("minecraft:{text}") };
    resource_id(&id).then_some(id).ok_or("invalid viewer resource ID")
}

pub(crate) fn compile(callback: &Function, globals: &Globals) -> Result<Vec<ItemFilter>, Error> {
    let mut c = Cursor::new(&callback.body);
    c.globals = globals.0.clone();
    c.viewer_items(&callback.parameters[0]).map_err(|mut e| {
        e.line += callback.first_line - 1;
        e
    })
}

impl Cursor<'_> {
    // DataComponentWrapper.readMap consumes one TagParser value at a time.
    // Commas and brackets inside quoted strings or compounds belong to it.
    fn viewer_value(&mut self, depth: usize) -> Result<Value, Error> {
        if depth >= MAX_COMPONENT_DEPTH { return Err(self.error("viewer compound nesting limit exceeded")); }
        if self.eat("[")? {
            let mut values = Vec::new();
            while !self.eat("]")? {
                let value = self.viewer_value(depth + 1)?;
                if values.first().is_some_and(|first| std::mem::discriminant(first) != std::mem::discriminant(&value)) {
                    return Err(self.error("mixed viewer list types"));
                }
                values.push(value);
                if !self.eat(",")? {
                    self.expect("]")?;
                    break;
                }
            }
            return Ok(Value::Array(values));
        }
        if self.eat("{")? {
            let mut map = serde_json::Map::new();
            while !self.eat("}")? {
                let key = if self.remaining().starts_with(['"', '\'']) {
                    self.string()?
                } else { self.ident()? };
                self.expect(":")?;
                map.insert(key, self.viewer_value(depth + 1)?);
                if !self.eat(",")? {
                    self.expect("}")?;
                    break;
                }
            }
            return Ok(Value::Object(map));
        }
        if self.remaining().starts_with(['"', '\'']) { return self.string().map(Value::String); }
        if self.eat("true")? { return Ok(Value::Bool(true)); }
        if self.eat("false")? { return Ok(Value::Bool(false)); }
        self.number()?.parse::<i32>().map(Value::from).map_err(|_| self.error("expected viewer integer"))
    }

    fn viewer_filter(&self, value: Element, filters: &mut Vec<ItemFilter>) -> Result<(), Error> {
        match value {
            Element::Array(items) => {
                for item in items { self.viewer_filter(item, filters)?; }
            }
            Element::Null => {}
            Element::Text(s) | Element::Regex(s) => {
                if matches!(s.trim(), "" | "-" | "air" | "minecraft:air") { return Ok(()); }
                if filters.len() >= 4096 { return Err(self.error("viewer list limit exceeded")); }
                filters.push(ItemFilter::parse(&s).map_err(|msg| self.error(msg))?);
            }
            _ => return Err(self.error("unsupported viewer ingredient")),
        }
        Ok(())
    }

    fn viewer_remove(&mut self, filters: &mut Vec<ItemFilter>) -> Result<(), Error> {
        self.parts(&[".", "remove", "("])?;
        let wrapped = self.eat("Ingredient")?;
        if wrapped { self.parts(&[".", "of", "("])?; }
        let value = self.static_element(true, 0)?;
        if wrapped { self.expect(")")?; }
        self.expect(")")?;
        self.viewer_filter(value, filters)
    }

    fn viewer_items(&mut self, event: &str) -> Result<Vec<ItemFilter>, Error> {
        let mut filters = Vec::new();
        self.declarations(true)?;
        loop {
            self.skip()?;
            if self.remaining().is_empty() { return Ok(filters); }
            let name = self.ident()?;
            if name == event {
                self.viewer_remove(&mut filters)?;
                loop {
                    let end = self.pos;
                    if !self.eat(",")? {
                        self.pos = end;
                        break;
                    }
                    if self.ident()? != event { return Err(self.error("expected viewer event receiver")); }
                    self.viewer_remove(&mut filters)?;
                }
                self.statement_end()?;
            } else if name == "for" {
                self.viewer_rows(event, &mut filters)?;
            } else {
                return Err(self.error(format!("unsupported viewer item statement {name}")));
            }
        }
    }

    fn viewer_rows(&mut self, event: &str, filters: &mut Vec<ItemFilter>) -> Result<(), Error> {
        self.parts(&["(", "const", "["])?;
        let key = self.local_name(event, &Default::default())?;
        self.expect(",")?;
        let list = self.local_name(event, &Default::default())?;
        self.parts(&["]", "of", "Object", ".", "entries", "("])?;
        let source = self.ident()?;
        let Element::Object(groups) = self.copy_member(&source, 0)? else {
            return Err(self.error("expected viewer entry table"));
        };
        self.parts(&[")", ")", "{", &list, ".", "forEach", "("])?;
        let row = self.callback_receiver()?;
        self.parts(&["{", "let"])?;
        let id = self.local_name(event, &Default::default())?;
        if [key.as_str(), &list, &row, &id, event].into_iter().collect::<std::collections::HashSet<_>>().len() != 5 {
            return Err(self.error("shadowed viewer binding"));
        }
        self.statement_end()?;
        self.parts(&["if", "(", "typeof", &row, "==="])?;
        if self.string()? != "string" { return Err(self.error("expected viewer string branch")); }
        self.parts(&[")", "{", &id, "=", &row])?;
        self.statement_end()?;
        self.parts(&["}", "else", "if", "(", &row, "."])?;
        let field = self.ident()?;
        self.parts(&[")", "{", &id, "=", &row, ".", &field])?;
        self.statement_end()?;
        self.parts(&["}", "else", "{", &id, "="])?;
        let template = self.pos;
        for (group, values) in groups {
            let Element::Array(values) = values else { return Err(self.error("expected viewer list")); };
            for value in values {
                let text = match value {
                    Element::Text(s) => s,
                    Element::Object(fields) => {
                        if let Some((_, special)) = fields.iter().find(|(k, _)| k == &field)
                            && special.truthy() {
                            let Element::Text(s) = special else { return Err(self.error("expected viewer string")); };
                            s.clone()
                        } else {
                            self.binding = Some([(key.clone(), Element::Text(group.clone())),
                                (row.clone(), Element::Object(fields))].into());
                            self.pos = template;
                            let text = self.string()?;
                            self.statement_end()?;
                            self.expect("}")?;
                            self.binding = None;
                            text
                        }
                    }
                    _ => return Err(self.error("expected viewer string or object")),
                };
                self.viewer_filter(Element::Text(text), filters)?;
            }
        }
        if self.pos == template { super::function_decls::scan(self, Some('}'))?; }
        self.parts(&[event, ".", "remove", "("])?;
        if self.eat("Ingredient")? {
            self.parts(&[".", "of", "(", &id, ")"])?;
        } else if self.ident()? != id {
            return Err(self.error("expected viewer row binding"));
        }
        self.expect(")")?;
        self.statement_end()?;
        self.parts(&["}", ")"])?;
        self.statement_end()?;
        self.expect("}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::listeners::{Registration, separate};
    use mod_api::serde_json::json;

    fn entries(body: &str) -> Result<Vec<ItemFilter>, Error> {
        let mut source = format!("RecipeViewerEvents.removeEntries('item', e => {{ {body} }})");
        let (bindings, _) = separate(&mut source, 0)?;
        let Registration::RemoveItemEntries(callback) = &bindings[0].registration else { panic!() };
        compile(callback, &Globals::default())
    }

    #[test]
    fn viewer_payload_preserves_order_selectors_and_stack_tests() {
        use mod_api::{encode_payload, decode_payload, PAYLOAD_DECODE_BUDGET};
        let filters = entries(r#"
            e.remove('@example')
            e.remove(/.*part.*/)
            e.remove(Ingredient.of(/^example:.*(red|blue)$/))
            e.remove('example:box[m:color=-123,m:flat=true,m:data={name:"한글,]",ids:[1,2]}]{"m:wood":"oak"}')
            e.remove('*')
            e.remove('@example')
        "#).unwrap();
        let bytes = encode_payload(&filters, PAYLOAD_DECODE_BUDGET).unwrap();
        let decoded = decode_payload::<Vec<ItemFilter>>(&bytes).unwrap();
        assert_eq!(decoded, filters);
        assert_eq!(decoded[1].id, "/.*part.*/");
        assert_eq!(encode_payload(&decoded, bytes.len()).unwrap(), bytes);
        let stack = json!({"m:color":-123, "m:flat":true, "m:extra":7,
            "m:data":{"ids":[1,2],"name":"한글,]"}, "minecraft:custom_data":{"m:wood":"oak"}});
        for (id, expected) in [
            ("example:box", [true,false,false,true,true,true]),
            ("example:part_red", [true,true,true,false,true,true]),
            ("examples:part_blue", [false,true,false,false,true,false]),
            ("example:blue_x", [true,false,false,false,true,true]),
        ] {
            for list in [&filters, &decoded] {
                assert_eq!(list.iter().map(|f| f.matches(id, &stack)).collect::<Vec<_>>(), expected);
            }
        }
        let mut changed = stack;
        changed["m:data"]["ids"][1] = json!(3);
        assert!(!decoded[3].matches("example:box", &changed));
        assert!(decode_payload::<Vec<ItemFilter>>(&bytes[..bytes.len()-1]).is_err());
        assert!(encode_payload(&filters, bytes.len()-1).is_err());
    }

    #[test]
    fn viewer_payload_refuses_ambiguous_or_invalid_predicates() {
        for (id, data) in [
            ("m:a[m:x=true]", "{}"), ("stone", "{}"), ("/bad+/", "{}"), ("@bad:id", "{}"),
            ("@m", r#"{"m:x":1}"#), ("*", r#"{"m:x":true}"#), ("/m/", r#"{"m:x":2}"#),
            ("m:a", r#"{"x":1}"#), ("m:a", r#"{"m:x":null}"#), ("m:a", r#"{"m:x":2147483648}"#),
            ("m:a", r#"{"m:x":[1,false]}"#), ("m:a", r#"{"m:x":1,"m:x":2}"#), ("m:a", "{"),
        ] {
            let mut out = PayloadWriter::new(512);
            out.string(id);
            out.string(data);
            let bytes = out.finish().unwrap();
            assert_eq!(ItemFilter::decode(&mut PayloadReader::new(&bytes)),
                Err(PayloadDecodeError::InvalidValue), "{id} {data}");
        }
    }

    #[test]
    fn viewer_predicates_find_ids_and_preserve_list_alternatives() {
        let filters = entries(r#"
            const choices = ["stone", /.*hidden_part.*/, ["@extra", null]]
            e.remove(choices)
            e.remove(Ingredient.of(/^test:.*_end$/))
            e.remove(Ingredient.of("-"))
        "#).unwrap();
        assert_eq!(filters.len(), 4);
        let hides = |id| filters.iter().any(|f| f.matches(id, &Value::Null));
        assert!(hides("minecraft:stone") && hides("mod:a_hidden_part_b"));
        assert!(hides("extra:thing") && hides("test:one_end"));
        assert!(!hides("mod:stone") && !hides("extras:thing") && !hides("test:one_end_x"));
        assert!(!hides("other:test_end"));
        assert!(entries("e.remove('*')").unwrap()[0].matches("mod:a", &Value::Null));
    }

    #[test]
    fn viewer_direct_compounds_match_whole_values_and_allow_other_components() {
        let filters = entries(r#"
            e.remove('m:a'),
            e.remove('m:b[m:data={kind:"x:y",label:"a,]b"},m:t=true]'),
            e.remove('m:c{"nested":[{"key":"value"}]}')
        "#).unwrap();
        assert_eq!(filters.len(), 3);
        let data = json!({"minecraft:custom_data":{"nested":[{"key":"value"}]}});
        assert!(filters[2].matches("m:c", &data));
        assert!(!filters[2].matches("m:c", &json!({"nested":[{"key":"value"}]})));
        let stack = json!({"m:data":{"label":"a,]b","kind":"x:y"},"m:t":true,"other":5});
        assert!(filters[1].matches("m:b", &stack));
        assert!(!filters[1].matches("m:c", &stack));
        let mut changed = stack;
        changed["m:data"]["kind"] = json!("x:z");
        assert!(!filters[1].matches("m:b", &changed));
        changed["m:data"]["kind"] = json!("x:y");
        changed["m:data"]["extra"] = json!(1);
        assert!(!filters[1].matches("m:b", &changed));
        for bad in ["e.remove(/abc/i)", "e.remove(/a+b/)", "e.remove('m:a','m:b')",
            "e.remove('m:a[m:k={bad:}]')", "e.remove('m:a'),", "e.remove(['m:a', '#m:tag'])"] {
            assert!(entries(bad).is_err(), "{bad}");
        }
    }
}
