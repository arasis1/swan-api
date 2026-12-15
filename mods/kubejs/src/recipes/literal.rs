use super::{Cursor, Error, arrays::{Element, Parameters}, event::Arrays};
use std::collections::HashSet;
use std::fmt::Write;

const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Mode<'a> {
    Merge,
    Recipe,
    Filter(&'a Arrays),
    Schema(&'a Arrays),
}

impl<'a> Mode<'a> {
    fn arrays(self) -> Option<&'a Arrays> {
        match self {
            Mode::Recipe | Mode::Merge => None,
            Mode::Filter(a) | Mode::Schema(a) => Some(a),
        }
    }
}

pub(super) fn quoted(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0'..='\x1f' => write!(out, "\\u{:04x}", ch as u32).unwrap(),
            _ => out.push(ch),
        }
    }
    out.push('"');
}

fn valid_serializer(value: &str) -> bool {
    let common = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b);
    let Some((ns, path)) = value.split_once(':') else {
        return false;
    };
    !ns.is_empty()
        && ns.bytes().all(common)
        && !path.is_empty()
        && path.bytes().all(|b| common(b) || b == b'/')
}

impl Cursor<'_> {
    pub(super) fn recipe_object(&mut self) -> Result<(String, String), Error> {
        let mut json = String::new();
        self.skip()?;
        let serializer = if self.remaining().starts_with('{') {
            self.literal_object(&mut json, 1, Mode::Recipe)?
        } else {
            let name = self.ident()?;
            let Some(Element::Object(entries)) = self.binding.as_ref().and_then(|s| s.get(&name)) else {
                return Err(self.error("expected local custom recipe object"));
            };
            let kind = entries.iter().find_map(|(k,v)| match v {
                Element::Text(s) if k == "type" && valid_serializer(s) => Some(s.clone()),
                _ => None,
            });
            self.binding.as_ref().unwrap()[&name].write(&mut json, false).map_err(|e| self.error(e))?;
            kind
        }.ok_or_else(|| self.error("missing recipe type"))?;
        Ok((serializer, json))
    }

    fn literal_object(&mut self, out: &mut String, depth: usize, mode: Mode<'_>) -> Result<Option<String>, Error> {
        self.expect("{")?;
        out.push('{');
        let mut keys = HashSet::new();
        let mut serializer = None;
        while !self.eat("}")? {
            let key_start = self.pos;
            let key = if self.remaining().starts_with(['"', '\'']) {
                self.string()?
            } else {
                self.ident()?
            };
            if !keys.is_empty() {
                out.push(',');
            }
            let is_type = matches!(mode, Mode::Recipe) && depth == 1 && key == "type";
            quoted(out, &key);
            if key == "__proto__" || !keys.insert(key) {
                self.pos = key_start;
                return Err(self.error("duplicate key or unsupported __proto__ property"));
            }
            self.expect(":")?;
            out.push(':');
            if is_type {
                self.skip()?;
                let start = self.pos;
                let value = self.string_value()?;
                if !valid_serializer(&value) {
                    self.pos = start;
                    return Err(self.error("invalid recipe type"));
                }
                quoted(out, &value);
                serializer = Some(value);
            } else {
                self.literal_value(out, depth, mode)?;
            }
            if !self.eat(",")? {
                self.expect("}")?;
                break;
            }
        }
        out.push('}');
        Ok(serializer)
    }

    pub(super) fn literal_value(&mut self, out: &mut String, depth: usize, mode: Mode<'_>) -> Result<(), Error> {
        let arrays = mode.arrays();
        let filter = matches!(mode, Mode::Filter(_));
        self.skip()?;
        if !filter && !matches!(mode, Mode::Merge) && let Some(json) = self.stack_expression()? {
            // WithCodec.toJson delegates to ItemStack.CODEC. Preserve the
            // entire encoded stack when embedding it in a recipe or schema.
            let end = self.pos;
            if self.eat(".")? { self.parts(&["toJson", "(", ")"])?; }
            else { self.pos = end; }
            out.push_str(&json);
            return Ok(());
        }
        match self.remaining().as_bytes().first().copied() {
            Some(b'{' | b'[') if depth >= MAX_DEPTH => {
                return Err(self.error("recipe nesting limit exceeded"));
            }
            Some(b'{') => {
                self.literal_object(out, depth + 1, mode)?;
            }
            Some(b'[') => {
                self.expect("[")?;
                out.push('[');
                let mut first = true;
                while !self.eat("]")? {
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    self.literal_value(out, depth + 1, mode)?;
                    if !self.eat(",")? {
                        self.expect("]")?;
                        break;
                    }
                }
                out.push(']');
            }
            Some(b'`') if matches!(mode, Mode::Merge) => return Err(self.error("expected literal merge string")),
            Some(b'`' | b'"' | b'\'') => quoted(out, &self.string()?),
            Some(b'-' | b'0'..=b'9') => out.push_str(&self.number()?),
            Some(b'/') if filter => quoted(out, &self.filter_regex()?),
            _ if !matches!(mode, Mode::Merge)
                && (arrays.is_some() || self.binding.is_some() || !self.globals.is_empty()) => {
                let name = self.ident()?;
                if matches!(name.as_str(), "true" | "false" | "null") {
                    out.push_str(&name);
                } else if matches!(mode, Mode::Recipe)
                    && matches!(self.binding.as_ref().and_then(|b| b.get(&name)), Some(Element::Array(_)))
                    && self.remaining().trim_start().starts_with('.') {
                    self.map_output_rows(&name)?.write(out, false).map_err(|e| self.error(e))?;
                } else if matches!(mode, Mode::Recipe)
                    && matches!(self.binding.as_ref().and_then(|b| b.get(&name)), Some(Element::Array(_)))
                    && self.remaining().trim_start().starts_with('[') {
                    self.indexed_default(&name, depth)?.write(out, false).map_err(|e| self.error(e))?;
                } else if matches!(mode, Mode::Recipe) && self.object_binding(&name) && self.eat(".")? {
                    self.recipe_field(out, depth, &name)?;
                } else if matches!(mode, Mode::Recipe) && self.remaining().trim_start().starts_with("??")
                    && self.binding.as_ref().is_some_and(|scope| scope.contains_key(&name)) {
                    self.expect("??")?;
                    let fallback = self.static_element(false, depth)?;
                    let value = match &self.binding.as_ref().unwrap()[&name] {
                        Element::Null | Element::Undefined => &fallback,
                        other => other,
                    };
                    value.write(out, false).map_err(|e| self.error(e))?;
                } else if let Some(value) = self.bound(&name)? {
                    value.write(out, filter).map_err(|e| self.error(e))?;
                } else if let Some(values) = arrays.and_then(|a| a.get(&name)) {
                    out.push('[');
                    for (i, value) in values.iter().enumerate() {
                        if i != 0 { out.push(','); }
                        value.write(out, filter).map_err(|e| self.error(e))?;
                    }
                    out.push(']');
                } else if name == "Fluid" && matches!(mode, Mode::Schema(_)) {
                    self.fluid_stack(out)?;
                } else {
                    return Err(self.error(format!("unresolved recipe binding {name}")));
                }
            }
            Some(b't' | b'f' | b'n') => {
                let word = self.ident()?;
                if !matches!(word.as_str(), "true" | "false" | "null") {
                    return Err(self.error("expected true, false or null"));
                }
                out.push_str(&word);
            }
            _ => return Err(self.error("expected static recipe literal")),
        }
        Ok(())
    }

    fn recipe_field(&mut self, out: &mut String, depth: usize, name: &str) -> Result<(), Error> {
        let key = self.ident()?;
        let default = if self.eat("??")? {
            match self.ident()?.as_str() {
                "true" => Some(Element::Bool(true)),
                "false" => Some(Element::Bool(false)),
                _ => return Err(self.error("expected a boolean fallback")),
            }
        } else { None };
        if default.is_none() && self.eat(".")? {
            self.expect("map")?;
            self.expect("(")?;
            let params = self.array_parameters("", &Arrays::new())?;
            if !matches!(params, Parameters::Tuple(_)) || depth + 2 > MAX_DEPTH {
                return Err(self.error("expected a tuple map within recipe nesting limit"));
            }
            self.expect("(")?;
            let Some(Element::Array(rows)) = self.field(name, &key)? else {
                return Err(self.error("expected a fixed array for map"));
            };
            if rows.is_empty() { return Err(self.error("cannot verify empty map callback")); }
            // Parse each object projection in a fresh tuple scope at its source line.
            let mut projection = Cursor::new(self.source);
            projection.globals = self.globals.clone();
            out.push('[');
            for (index, row) in rows.iter().enumerate() {
                let scope = params.bind(row).map_err(|e| self.error(format!("map[{index}]: {e}")))?;
                if scope.values().any(|v| matches!(v, Element::Array(_) | Element::Object(_) | Element::Regex(_))) {
                    return Err(self.error("map requires scalar tuple bindings"));
                }
                projection.binding = Some(scope);
                projection.pos = self.pos;
                if index != 0 { out.push(','); }
                projection.literal_object(out, depth + 2, Mode::Recipe)?;
                if out.len() > 16 * 1024 * 1024 {
                    return Err(projection.error("mapped recipe size limit exceeded"));
                }
            }
            out.push(']');
            self.pos = projection.pos;
            self.expect(")")?;
            return self.expect(")");
        }
        let value = match (self.field(name, &key)?, default.as_ref()) {
            (None | Some(Element::Null), Some(fallback)) => fallback,
            (Some(value), _) => value,
            (None, _) => return Err(self.error(format!("missing field {name}.{key}"))),
        };
        value.write(out, false).map_err(|e| self.error(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_order_and_stops_at_closing_brace() {
        let source = r#"{a:[{type:null,},true,false,-2,], "type":'m:a/b',s:'"\n雪',})"#;
        let mut cursor = Cursor::new(source);
        let (ty, json) = cursor.recipe_object().unwrap();
        assert_eq!(ty, "m:a/b");
        assert_eq!(
            json,
            r#"{"a":[{"type":null},true,false,-2],"type":"m:a/b","s":"\"\n雪"}"#
        );
        assert_eq!(cursor.remaining(), ")");
    }

    #[test]
    fn rejects_invalid_objects_on_the_source_line() {
        for source in [
            "{a:{type:'m:x'}\n}",
            "{type:\nfalse}",
            "{type:\n'm:'}",
            "{type:'m:x',\n\"type\":'m:y'}",
            "{type:'m:x',a:{\n__proto__:null}}",
            "{type:'m:x',a:[1,\n,2]}",
            "{type:'m:x',a:\nfnCall()}",
            "{type:'m:x',a:1\n+2}",
        ] {
            let mut cursor = Cursor::new(source);
            assert_eq!(cursor.recipe_object().unwrap_err().line, 2, "{source}");
        }
    }

    #[test]
    fn bounds_mixed_nesting() {
        let source = format!(
            "{{type:'m:x',a:{}0{}}}",
            "[{a:".repeat(MAX_DEPTH / 2),
            "}]".repeat(MAX_DEPTH / 2)
        );
        let mut cursor = Cursor::new(&source);
        assert!(cursor.recipe_object().unwrap_err().message.contains("limit"));
    }
}
