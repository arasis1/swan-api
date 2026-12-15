use super::{Cursor, Error, arrays::Element, event::resource_id, literal::quoted};
use mod_api::serde_json::{self, Value};

fn output_count(token: &str) -> Option<usize> {
    if !token.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    token.parse().ok().filter(|n| (1..=99).contains(n))
}

// SizedIngredientWrapper reads the count before the ingredient and rounds up.
fn spread(value: &str) -> Option<(usize, &str)> {
    let end = value
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b'.')
        .count();
    if end == 0 {
        return Some((1, value));
    }
    let count = value[..end].parse::<f64>().ok()?.ceil();
    if !(1.0..=9.0).contains(&count) {
        return None;
    }
    let id = value[end..].trim_start().strip_prefix('x')?.trim_start();
    Some((count as usize, id))
}

// Select the result type at compile time. Recipe callers build only JSON.
// TagParser.type falls back to StringTag for unrecognized or overflowing
// integers. Keep the existing JSON reader's stricter errors and finite floats.
trait SnbtOutput: Sized {
    const NBT: bool;
    type Fields: Default;
    fn insert(fields: &mut Self::Fields, key: String, value: Self);
    fn compound(fields: Self::Fields) -> Self;
    fn list(array: Option<u8>, values: Vec<Self>) -> Self;
    fn string(v: String) -> Self;
    fn boolean(v: bool) -> Self;
    fn byte(v: i8) -> Self;
    fn short(v: i16) -> Self;
    fn int(v: i32) -> Self;
    fn long(v: i64) -> Self;
    fn float(v: f32) -> Self;
    fn double(v: f64) -> Self;
}

impl SnbtOutput for Value {
    const NBT: bool = false;
    type Fields = serde_json::Map<String, Value>;
    fn insert(fields: &mut Self::Fields, key: String, value: Self) {
        fields.insert(key, value);
    }
    fn compound(fields: Self::Fields) -> Self { Self::Object(fields) }
    fn list(_: Option<u8>, values: Vec<Self>) -> Self { Self::Array(values) }
    fn string(v: String) -> Self { Self::String(v) }
    fn boolean(v: bool) -> Self { Self::Bool(v) }
    fn byte(v: i8) -> Self { v.into() }
    fn short(v: i16) -> Self { v.into() }
    fn int(v: i32) -> Self { v.into() }
    fn long(v: i64) -> Self { v.into() }
    fn float(v: f32) -> Self { v.into() }
    fn double(v: f64) -> Self { v.into() }
}

impl SnbtOutput for mod_api::Tag {
    const NBT: bool = true;
    type Fields = mod_api::Compound;
    fn insert(fields: &mut Self::Fields, key: String, value: Self) {
        fields.insert(key.as_str().into(), value);
    }
    fn compound(fields: Self::Fields) -> Self { Self::Compound(fields) }
    fn list(array: Option<u8>, values: Vec<Self>) -> Self {
        // The parser enforces the declared element type before pushing.
        match array {
            Some(b'B') => Self::ByteArray(values.into_iter().map(|v| match v {
                Self::Byte(n) => n as u8, _ => unreachable!(),
            }).collect()),
            Some(b'I') => Self::IntArray(values.into_iter().map(|v| match v {
                Self::Int(n) => n, _ => unreachable!(),
            }).collect()),
            Some(b'L') => Self::LongArray(values.into_iter().map(|v| match v {
                Self::Long(n) => n, _ => unreachable!(),
            }).collect()),
            _ => Self::List(values),
        }
    }
    fn string(v: String) -> Self { Self::String(v.as_str().into()) }
    fn boolean(v: bool) -> Self { Self::Byte(i8::from(v)) }
    fn byte(v: i8) -> Self { Self::Byte(v) }
    fn short(v: i16) -> Self { Self::Short(v) }
    fn int(v: i32) -> Self { Self::Int(v) }
    fn long(v: i64) -> Self { Self::Long(v) }
    fn float(v: f32) -> Self { Self::Float(if v == 0.0 { 0 } else { v.to_bits() }) }
    fn double(v: f64) -> Self { Self::Double(if v == 0.0 { 0 } else { v.to_bits() }) }
}

// DataComponentWrapper.readPatch reads one TagParser value per assignment.
// Parse the decoded string separately from JavaScript (different escapes,
// delimiters and numeric suffixes). Component codecs stay with their owners.
struct Snbt<'a>(&'a str);

impl Snbt<'_> {
    fn eat(&mut self, token: char) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else { false }
    }

    fn word(&mut self) -> Result<String, &'static str> {
        self.0 = self.0.trim_start();
        if let Some(quote @ ('\'' | '"')) = self.0.chars().next() {
            let mut s = String::new();
            let mut escaped = false;
            for (i, c) in self.0.char_indices().skip(1) {
                if escaped {
                    if c != quote && c != '\\' { return Err("invalid SNBT escape"); }
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                    continue;
                } else if c == quote {
                    self.0 = &self.0[i+1..];
                    return Ok(s);
                }
                s.push(c);
            }
            return Err("unterminated SNBT string");
        }
        let n = self.0.bytes().take_while(|b| b.is_ascii_alphanumeric() || b"._+-".contains(b)).count();
        if n == 0 { return Err("expected SNBT token"); }
        let (token, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(token.into())
    }

    fn value<T: SnbtOutput>(&mut self, depth: usize) -> Result<(u8, T), &'static str> {
        if depth >= 48 { return Err("component nesting limit exceeded"); }
        if self.eat('{') {
            let mut fields = T::Fields::default();
            while !self.eat('}') {
                let key = self.word()?;
                if key.is_empty() || !self.eat(':') { return Err("invalid SNBT field"); }
                T::insert(&mut fields, key, self.value::<T>(depth + 1)?.1);
                if !self.eat(',') && !self.0.starts_with('}') { return Err("expected end of compound"); }
            }
            return Ok((b'{', T::compound(fields)));
        }
        if self.eat('[') {
            // TagParser typed arrays require the matching numeric tag on every element.
            let array = match self.0.as_bytes() {
                [kind @ (b'B' | b'I' | b'L'), b';', ..] => Some(*kind),
                _ => None,
            };
            if array.is_some() { self.0 = &self.0[2..]; }
            let mut list = Vec::new();
            let mut kind = array.map(|k| k.to_ascii_lowercase());
            while !self.eat(']') {
                let (ty, val) = self.value::<T>(depth + 1)?;
                if kind.replace(ty).is_some_and(|k| k != ty) { return Err("mixed SNBT list types"); }
                list.push(val);
                if !self.eat(',') && !self.0.starts_with(']') { return Err("unsupported or malformed SNBT list"); }
            }
            return Ok((array.unwrap_or(b'['), T::list(array, list)));
        }
        let string = self.0.starts_with(['"', '\'']);
        let token = self.word()?;
        if string { return Ok((b'S', T::string(token))); }
        if token.eq_ignore_ascii_case("true") || token.eq_ignore_ascii_case("false") {
            return Ok((b'b', T::boolean(token.eq_ignore_ascii_case("true"))));
        }
        let last = token.as_bytes().last().unwrap().to_ascii_lowercase();
        let (num, ty) = match last {
            b'd' | b'f' | b'b' | b'l' | b's' => (&token[..token.len()-1], last),
            _ if token.contains('.') => (token.as_str(), b'd'),
            _ => (token.as_str(), b'i'),
        };
        if !num.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
            return Ok((b'S', T::string(token)));
        }
        if T::NBT {
            let digits = num.strip_prefix(['+', '-']).unwrap_or(num);
            let integer = !matches!(ty, b'd' | b'f');
            if (integer && digits.len() > 1 && digits.starts_with('0'))
                || (!integer && !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.'))
            {
                return Ok((b'S', T::string(token)));
            }
        }
        let value = match ty {
            b'd' => num.parse::<f64>().ok().filter(|x| T::NBT || x.is_finite()).map(T::double),
            b'f' => num.parse::<f32>().ok().filter(|x| T::NBT || x.is_finite()).map(T::float),
            b'l' => num.parse::<i64>().ok().map(T::long),
            b'b' => num.parse::<i8>().ok().map(T::byte),
            b's' => num.parse::<i16>().ok().map(T::short),
            _ => num.parse::<i32>().ok().map(T::int),
        };
        match value {
            Some(v) => Ok((ty, v)),
            None if T::NBT => Ok((b'S', T::string(token))),
            None => Err("unsupported SNBT number"),
        }
    }
}

/// Read decoded bracket assignments in source order. Consumers retain their
/// own duplicate policy, ingredient strictness and component codecs.
pub fn component_assignments(patch: &str) -> Result<Vec<(String, Value)>, &'static str> {
    assignments(patch)
}

/// Read the same ordered assignments as NBT, before component codecs run.
pub fn component_tag_assignments(patch: &str) -> Result<Vec<(String, mod_api::Tag)>, &'static str> {
    assignments(patch)
}

fn assignments<T: SnbtOutput>(patch: &str) -> Result<Vec<(String, T)>, &'static str> {
    let mut reader = Snbt(patch);
    let mut entries = Vec::new();
    if reader.eat('[') {
        while !reader.eat(']') {
            let (key, rest) = reader.0.split_once('=').ok_or("expected output component assignment")?;
            let key = super::filter::resource(key.trim()).map_err(|_| "invalid output component ID")?;
            reader.0 = rest;
            let value = reader.value::<T>(0)?.1;
            entries.push((key, value));
            if !reader.eat(',') && !reader.0.starts_with(']') { return Err("expected end of output patch"); }
        }
    }
    if reader.0.starts_with('{') {
        entries.push(("minecraft:custom_data".to_owned(), reader.value::<T>(0)?.1));
    }
    if !reader.0.trim().is_empty() { return Err("unexpected output component suffix"); }
    Ok(entries)
}

// IngredientWrapper.read and ItemStackKJS.kjs$asIngredient both use non-strict matching.
fn item_ingredient(item: &str, components: Option<&Value>) -> String {
    match components {
        Some(patch) if patch.as_object().is_some_and(|m| !m.is_empty()) =>
            serde_json::json!({"type":"neoforge:components","items":item,"components":patch}).to_string(),
        _ => Value::String(item.into()).to_string(),
    }
}

fn output_components(patch: &str) -> Result<String, &'static str> {
    let entries: std::collections::BTreeMap<_, _> = component_assignments(patch)?.into_iter().collect();
    if entries.is_empty() { return Ok(String::new()); }
    Ok(format!(",\"components\":{}", serde_json::to_string(&entries).map_err(|_| "invalid components")?))
}

impl Cursor<'_> {
    // FluidWrapper.of(FluidStack, int) sets the amount in mB. Keep the
    // stack intact for the schema owner, including amounts above item limits.
    pub(super) fn fluid_stack(&mut self, out: &mut String) -> Result<(), Error> {
        self.used_global_fluid = true;
        self.expect(".")?;
        self.expect("of")?;
        self.expect("(")?;
        let id = self.string_value()?;
        if !resource_id(&id) {
            return Err(self.error("expected a plain fluid resource id"));
        }
        self.expect(",")?;
        let amount = self.count_value()?.parse::<i32>().ok().filter(|n| *n > 0)
            .ok_or_else(|| self.error("invalid Fluid.of amount"))?;
        self.eat(",")?;
        self.expect(")")?;
        out.push_str(r#"{"id":"#);
        quoted(out, &id);
        out.push_str(r#","amount":"#);
        out.push_str(&amount.to_string());
        out.push('}');
        Ok(())
    }

    pub(super) fn result_stack(&mut self) -> Result<String, Error> {
        if let Some(stack) = self.stack_expression()? { return Ok(stack); }
        let value = self.string_value()?;
        self.stack_json(&value, None)
    }

    pub(super) fn stack_expression(&mut self) -> Result<Option<String>, Error> {
        self.stack_operand(0).map(|v| v.map(|(json, _)| json))
    }

    // Count-only Item.of copies its input. The component overloads instead
    // mutate it, so do not silently copy a referenced stack in that case.
    fn stack_operand(&mut self, depth: usize) -> Result<Option<(String, bool)>, Error> {
        if depth >= 16 { return Err(self.error("Item.of nesting limit exceeded")); }
        self.skip()?;
        let start = self.pos;
        if !self.remaining().starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '$')) {
            return Ok(None);
        }
        let name = self.ident()?;
        if name != "Item" {
            if matches!(self.binding.as_ref().and_then(|b| b.get(&name)), Some(Element::ItemStack(_))) {
                let Element::ItemStack(stack) = self.copy_member(&name, depth)? else {
                    return Err(self.error("expected a bound item stack"));
                };
                return Ok(Some((stack, true)));
            }
            self.pos = start;
            return Ok(None);
        }
        if self.globals.contains_key("Item") || self.binding.as_ref().is_some_and(|b| b.contains_key("Item")) {
            return Err(self.error("shadowed Item in recipe"));
        }
        self.parts(&[".", "of", "("])?;
        self.skip()?;
        let (json, borrowed) = if self.remaining().starts_with('{') {
            let mut stack = self.stack_object()?;
            if stack.keys().any(|k| !matches!(k.as_str(), "id" | "count" | "components"))
                || !stack.get("id").and_then(Value::as_str).is_some_and(|id| resource_id(id) && id != "minecraft:air")
                || stack.get("count").is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=99).contains(&n)))
            {
                return Err(self.error("invalid Item.of stack object"));
            }
            if let Some(components) = stack.get("components") {
                self.check_component_map(components)?;
            }
            if stack.get("count").and_then(Value::as_u64) == Some(1) { stack.remove("count"); }
            (Value::Object(stack).to_string(), false)
        } else if let Some(stack) = self.stack_operand(depth + 1)? {
            stack
        } else {
            let text = self.string_value()?;
            (self.stack_json(&text, None)?, false)
        };
        if self.eat(")")? {
            return Ok(Some((json, borrowed)));
        }
        self.expect(",")?;
        if self.eat(")")? { return Ok(Some((json, borrowed))); }
        let mut count = None;
        if !self.remaining().starts_with('{') {
            count = Some(output_count(&self.count_value()?).ok_or_else(|| self.error("invalid Item.of count"))?);
            if !self.eat(",")? && !self.remaining().starts_with(')') {
                return Err(self.error("expected end of Item.of arguments"));
            }
        }
        self.skip()?;
        let mut stack: Value = serde_json::from_str(&json).map_err(|_| self.error("invalid bound stack"))?;
        if let Some(n) = count {
            if n == 1 { stack.as_object_mut().unwrap().remove("count"); }
            else { stack["count"] = Value::from(n); }
        }
        if self.remaining().starts_with('{') {
            if borrowed { return Err(self.error("unsupported mutation of a bound ItemStack")); }
            let components = self.stack_object()?;
            let mut patch = stack.get("components").cloned().unwrap_or_else(|| Value::Object(Default::default()));
            patch.as_object_mut().unwrap().extend(components);
            self.check_component_map(&patch)?;
            stack["components"] = patch;
            self.eat(",")?;
        }
        self.expect(")")?;
        let mut json = String::from("{\"id\":");
        json.push_str(&stack["id"].to_string());
        for key in ["count", "components"] {
            if let Some(v) = stack.get(key) {
                json.push_str(&format!(",\"{key}\":{v}"));
            }
        }
        json.push('}');
        Ok(Some((json, false)))
    }

    fn stack_object(&mut self) -> Result<serde_json::Map<String, Value>, Error> {
        let mut json = String::new();
        self.static_element(false, 0)?.write(&mut json, false).map_err(|msg| self.error(msg))?;
        serde_json::from_str(&json).map_err(|_| self.error("expected static stack object"))
    }

    fn check_component_map(&self, value: &Value) -> Result<(), Error> {
        if !value.as_object().is_some_and(|map| map.iter().all(|(key,v)| resource_id(key) && !v.is_null())) {
            return Err(self.error("expected qualified Item.of components"));
        }
        Ok(())
    }

    pub(super) fn stack_json(&self, value: &str, override_count: Option<usize>) -> Result<String, Error> {
        let value = value.trim_matches(|c| c <= ' ');
        let (value, patch) = value.split_at(value.find(['[', '{']).unwrap_or(value.len()));
        let (mut count, id) = match value.split_once("x ") {
            Some((n, id)) => (
                output_count(n).ok_or_else(|| self.error("invalid output count"))?,
                id.trim_start(),
            ),
            None => (1, value),
        };
        if id.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '.'))
        {
            return Err(self.error("expected output item id"));
        }
        let id = super::filter::resource(id).map_err(|_| self.error("expected output item id"))?;
        if id == "minecraft:air" { return Err(self.error("empty output item")); }
        if let Some(n) = override_count { count = n; }
        let mut json = String::from("{\"id\":");
        quoted(&mut json, &id);
        if count != 1 {
            json.push_str(&format!(",\"count\":{count}"));
        }
        if !patch.is_empty() {
            json.push_str(&output_components(patch).map_err(|msg| self.error(msg))?);
        }
        json.push('}');
        Ok(json)
    }

    pub(super) fn crafting_ingredient(&mut self, sized: bool) -> Result<(usize, String), Error> {
        // IngredientWrapper treats a list as alternatives in one unsized slot.
        let mut choices = if self.eat("[")? {
            let mut choices = vec![self.crafting_atom(false)?.1];
            while !self.eat("]")? {
                self.expect(",")?;
                if self.eat("]")? { break; }
                choices.push(self.crafting_atom(false)?.1);
            }
            choices
        } else {
            let start = self.pos;
            if let Ok(name) = self.ident()
                && matches!(self.binding.as_ref().and_then(|b| b.get(&name)), Some(Element::Array(_)))
                && !self.eat("[")?
            {
                let Element::Array(values) = self.copy_member(&name, 0)? else {
                    return Err(self.error("expected ingredient alternatives"));
                };
                if values.is_empty() { return Err(self.error("empty ingredient alternatives")); }
                values.iter().map(|value| match value {
                    Element::Text(text) => self.string_ingredient(text, false).map(|(_, json)| json),
                    _ => Err(self.error("expected item or tag in ingredient alternatives")),
                }).collect::<Result<Vec<_>, _>>()?
            } else {
                self.pos = start;
                return self.crafting_atom(sized);
            }
        };
        let input = if choices.len() == 1 {
            choices.pop().unwrap()
        } else {
            format!("[{}]", choices.join(","))
        };
        Ok((1, input))
    }

    fn crafting_atom(&mut self, sized: bool) -> Result<(usize, String), Error> {
        if let Some(json) = self.stack_expression()? {
            let stack: Value = serde_json::from_str(&json).map_err(|_| self.error("invalid stack ingredient"))?;
            let count = if sized { stack["count"].as_u64().unwrap_or(1) as usize } else { 1 };
            let item = stack["id"].as_str().ok_or_else(|| self.error("missing stack item"))?;
            let input = item_ingredient(item, stack.get("components"));
            return Ok((count, input));
        }
        let value = self.string_value()?;
        self.string_ingredient(&value, sized)
    }

    pub(super) fn string_ingredient(&self, value: &str, sized: bool) -> Result<(usize, String), Error> {
        let (count, item) = if sized {
            spread(value).ok_or_else(|| self.error("invalid shapeless ingredient count"))?
        } else {
            (1, value)
        };
        if let Some(tag) = item.strip_prefix('#') {
            if !resource_id(tag) { return Err(self.error("invalid item tag")); }
            return Ok((count, item_ingredient(item, None)));
        }
        let (id, patch) = item.split_at(item.find(['[', '{']).unwrap_or(item.len()));
        let id = super::filter::resource(id).map_err(|_| self.error("invalid ingredient item"))?;
        if id == "minecraft:air" || item.starts_with('-') {
            return Err(self.error("invalid ingredient item"));
        }
        if patch.is_empty() { return Ok((count, item_ingredient(&id, None))); }
        let entries = component_assignments(patch).map_err(|msg| self.error(msg))?;
        let components = Value::Object(entries.into_iter().collect());
        Ok((count, item_ingredient(&id, Some(&components))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(source: &str) -> Cursor<'_> {
        Cursor::new(source)
    }

    #[test]
    fn reads_sfm_and_minecraft_outputs() {
        let mut c = cursor(r#"Item.of("sfm:cable", 8), ["DDD", "PMP", "DDD"]"#);
        assert_eq!(c.result_stack().unwrap(), r#"{"id":"sfm:cable","count":8}"#);
        assert!(c.remaining().starts_with(','));
        assert_eq!(
            cursor(r#"Item.of("minecraft:crafting_table")"#).result_stack().unwrap(),
            r#"{"id":"minecraft:crafting_table"}"#
        );
        assert_eq!(
            cursor(r##""#c:gravels""##).crafting_ingredient(false).unwrap(),
            (1, r##""#c:gravels""##.into())
        );
    }

    #[test]
    fn spreads_rs2_binding_slots_and_unwraps_single_alternative() {
        let mut c = cursor(
            r#""4x refinedstorage:processor_binding", ["2x minecraft:slime_ball", "minecraft:clay_ball", ["minecraft:redstone"]]"#,
        );
        assert_eq!(
            c.result_stack().unwrap(),
            r#"{"id":"refinedstorage:processor_binding","count":4}"#
        );
        c.expect(",").unwrap();
        c.expect("[").unwrap();
        for (n, id) in [(2, "slime_ball"), (1, "clay_ball"), (1, "redstone")] {
            assert_eq!(
                c.crafting_ingredient(true).unwrap(),
                (n, format!("\"minecraft:{id}\""))
            );
            if id != "redstone" {
                c.expect(",").unwrap();
            }
        }
        assert_eq!(c.remaining(), "]");
    }

    #[test]
    fn item_of_defaults_component_namespace_and_preserves_nested_ids() {
        for (source, expected) in [
            (r#"Item.of('minecraft:enchanted_book[stored_enchantments={levels:{"minecraft:looting":3}}]', 1)"#,
             serde_json::json!({"id":"minecraft:enchanted_book","components":{"minecraft:stored_enchantments":{"levels":{"minecraft:looting":3}}}})),
            (r#"Item.of('minecraft:potion[potion_contents={potion:"apothic_attributes:strong_knowledge"}]', 1)"#,
             serde_json::json!({"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"apothic_attributes:strong_knowledge"}}})),
        ] {
            let stack = cursor(source).result_stack().unwrap();
            assert_eq!(serde_json::from_str::<Value>(&stack).unwrap(), expected);
        }
    }

    #[test]
    fn component_tags_preserve_nested_types_and_assignment_order() {
        use mod_api::Tag;
        let patch = r#"[x:a=1b,x:b=1s,x:a=1,x:c=1L,x:d=1F,x:e=1d,x:f='1b']{n:[{b:[B;-1B,true],i:[I;],l:[L;9007199254740993L]}]}"#;
        let entries = component_tag_assignments(patch).unwrap();
        assert_eq!(entries, vec![
            ("x:a".into(), Tag::Byte(1)),
            ("x:b".into(), Tag::Short(1)),
            ("x:a".into(), Tag::Int(1)),
            ("x:c".into(), Tag::Long(1)),
            ("x:d".into(), Tag::Float(1f32.to_bits())),
            ("x:e".into(), Tag::Double(1f64.to_bits())),
            ("x:f".into(), Tag::String("1b".into())),
            ("minecraft:custom_data".into(), Tag::Compound(mod_api::Compound::from([
                ("n".into(), Tag::List(vec![Tag::Compound(mod_api::Compound::from([
                    ("b".into(), Tag::ByteArray(vec![255, 1])),
                    ("i".into(), Tag::IntArray(vec![])),
                    ("l".into(), Tag::LongArray(vec![9007199254740993])),
                ]))])),
            ]))),
        ]);
        let json = component_assignments(patch).unwrap();
        assert_eq!(json[7].1["n"][0]["b"], serde_json::json!([-1, true]));
        for invalid in ["[x:a=[I;1b]]", "[x:a=[1,1L]]", "[x:a=[L;2]]", "[x:a=[B;1]]"] {
            assert!(component_tag_assignments(invalid).is_err());
            assert!(component_assignments(invalid).is_err());
        }
    }

    #[test]
    fn tag_parser_numeric_fallback_does_not_change_json_policy() {
        use mod_api::Tag;
        for word in ["01", "128b", "1e2", "2147483648"] {
            let patch = format!("[a={word}]");
            assert_eq!(component_tag_assignments(&patch).unwrap()[0].1, Tag::String(word.into()));
        }
        assert_eq!(component_assignments("[a=01]").unwrap()[0].1, Value::from(1));
        assert!(component_assignments("[a=128b]").is_err());
    }

    #[test]
    fn preserves_resource_components_and_rejects_partial_patches() {
        let mut c = cursor(r#"`2x a:b[a:x = 'm:first', a:y="m:path/id", a:x="m:last"]`"#);
        assert_eq!(c.result_stack().unwrap(),
            r#"{"id":"a:b","count":2,"components":{"a:x":"m:last","a:y":"m:path/id"}}"#);
        let stack = cursor(r#"'a:b[a:x="id",a:y=2]{data:"a,b]"}'"#).result_stack().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&stack).unwrap()["components"],
            serde_json::json!({"a:x":"id","a:y":2,"minecraft:custom_data":{"data":"a,b]"}}));
        for bad in [
            r#"'a:b[a:x="m:id",a:y=]'"#, r#"'a:b[a:x="m:id",!a:y]'"#,
            r#"'a:b[a:x=[1d,2b]]'"#, r#"'a:b[Bad="m:id"]'"#,
            r#"'a:b[a:x="m:id"]{}junk'"#, r#"'a:b[a:x="m:id"'"#,
            r#"'a:b[a:x={data:[I;1,2L]}]'"#, r#"'a:b[a:x={data:[{n:1d]}]'"#,
        ] {
            assert!(cursor(bad).result_stack().is_err(), "{bad}");
        }
    }

    #[test]
    fn component_strings_preserve_predicates_in_slots_and_alternatives() {
        let parse = |s: &str, sized| {
            let (n, json) = cursor(s).crafting_ingredient(sized).unwrap();
            (n, serde_json::from_str::<Value>(&json).unwrap())
        };
        let predicate = serde_json::json!({"type":"neoforge:components","items":"m:a",
            "components":{"m:b":{"values":[1000000]},"minecraft:damage":2}});
        assert_eq!(parse("'2x m:a[m:b={values:[L;1000000L]},damage=2]'", true), (2, predicate.clone()));
        assert_eq!(parse("['m:a[damage=1,m:b={values:[L;1000000L]},damage=2]','#c:tools']", false),
            (1, serde_json::json!([predicate,"#c:tools"])));
        assert_eq!(parse("'m:a[]'", false), parse("'m:a'", false));
        assert_eq!(parse("'m:a[m:b=[B;1b],m:c=[I;2]]'", false).1["components"],
            serde_json::json!({"m:b":[1],"m:c":[2]}));
        for bad in ["'m:a[m:b=[L;1]]'", "'m:a[m:b=[L;1L]'", "'m:a[m:b=1]junk'",
                    "'m:a[!m:b]'", "'2x m:a[m:b=1]'", "['m:a','m:b[m:c=]']"] {
            assert!(cursor(bad).crafting_ingredient(false).is_err(), "{bad}");
        }
    }

    #[test]
    fn bound_shapeless_strings_expand_the_same_as_literal_slots() {
        let rows = super::super::compile(r#"ServerEvents.recipes(e => {
            const slots = ['2x m:a[m:b=1]', '#c:tools'];
            e.shapeless('m:out', slots).id('m:bound');
            e.shapeless('m:out', ['2x m:a[m:b=1]', '#c:tools']).id('m:literal');
        })"#).unwrap();
        let inputs = |i: usize| serde_json::from_str::<Value>(&rows[i].json).unwrap()["ingredients"].clone();
        let predicate = serde_json::json!({"type":"neoforge:components","items":"m:a","components":{"m:b":1}});
        assert_eq!(inputs(0), serde_json::json!([predicate,predicate,"#c:tools"]));
        assert_eq!(inputs(0), inputs(1));
    }

    #[test]
    fn rejects_ambiguous_stacks_and_slot_counts() {
        for bad in ["'0x m:a'", "Item.of('m:a', 100)", "'m:a[m:b=1e999d]'", "'#c:a'", "Item.of(x)"] {
            assert_eq!(cursor(&format!("\n{bad}")).result_stack().unwrap_err().line, 2);
        }
        for bad in ["'10x m:a'", "'0x m:a'", "['m:a',,'m:b']", "['2x m:a']", "'m:a[m:b=]'"] {
            assert!(cursor(bad).crafting_ingredient(true).is_err());
        }
        assert!(cursor("'2x m:a'").crafting_ingredient(false).is_err());
    }

    #[test]
    fn bound_stack_keeps_nested_patch_and_count_across_recipes() {
        let source = r#"ServerEvents.recipes(e => {
            const original = Item.of('2x test:tool[extra:attributes={modifiers:[{amount:0.05000000074505806d,id:"x:a"},{amount:4.0d,id:"x:b"}]}]')
            const amount = 3;
            let copy = Item.of(original, amount);
            e.custom({type:'test:machine', input:copy, result:original.toJson()}).id('test:first');
            e.shaped(copy, ['AA'], {A: original}).id('test:second');
            e.shapeless(original, [copy, Item.of('test:other', 2)]).id('test:third');
        })"#;
        let rows = super::super::compile(source).unwrap();
        let parsed = |i: usize| serde_json::from_str::<Value>(&rows[i].json).unwrap();
        let first = parsed(0);
        let patch = &first["result"]["components"];
        assert_eq!(patch["extra:attributes"]["modifiers"], serde_json::json!([
            {"amount":0.05000000074505806,"id":"x:a"},{"amount":4.0,"id":"x:b"}
        ]));
        assert_eq!(first["result"]["count"], 2);
        assert_eq!(first["input"]["count"], 3);
        assert_eq!(first["input"]["components"], *patch);
        let second = parsed(1);
        assert_eq!(second["result"], first["input"]);
        let ingredient = serde_json::json!({"type":"neoforge:components","items":"test:tool","components":patch});
        assert_eq!(second["key"]["A"], ingredient);
        let third = parsed(2);
        assert_eq!(third["result"], first["result"]);
        assert_eq!(third["ingredients"], serde_json::json!([ingredient,ingredient,ingredient,"test:other","test:other"]));
    }

    #[test]
    fn stack_bindings_are_local_and_unknown_operations_fail_closed() {
        let compile = super::super::compile;
        let good = r#"ServerEvents.recipes(e => {
            const ore = 'iron_ore';
            const rows = ['test:a', 'test:b'];
            rows.forEach(id => {
                const output = Item.of(id, 2, {'test:cfg':{enabled:true}});
                e.smelting(output, Item.of(ore)).id(id);
            });
        })"#;
        let rows = compile(good).unwrap();
        for (row, id) in rows.iter().zip(["test:a","test:b"]) {
            let json: Value = serde_json::from_str(&row.json).unwrap();
            assert_eq!(json["result"], serde_json::json!({"id":id,"count":2,"components":{"test:cfg":{"enabled":true}}}));
            assert_eq!(json["ingredient"], "minecraft:iron_ore");
        }
        for body in [
            "const s = Item.of('t:b')",
            "e.custom({type:'t:x', result:s.toJson(1)}).id('t:r')",
            "e.custom({type:'t:x', result:s.unsupported()}).id('t:r')",
            "e.shapeless(s, [Item.of('t:b', 10)]).id('t:r')",
            "const x = Item.of(s, {'t:data':true})",
            "const x = Item.of({id:'t:b', unknown:1})",
            "}); ServerEvents.recipes(e => { e.shapeless(s,['t:a']).id('t:r')",
        ] {
            let source = format!("ServerEvents.recipes(e => {{const s=Item.of('t:a'); {body};}});");
            assert!(compile(&source).is_err(), "{body}");
        }
    }
}
