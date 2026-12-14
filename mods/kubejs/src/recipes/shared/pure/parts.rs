use super::{Cursor, Element, Error, Flow};
use Element::{Array, Bool, Object, Text};

impl Cursor<'_> {
    // Only selected conditional arms need the additional template operations.
    // The normal expression parser consumes inactive arms without looking up names.
    pub(super) fn pure_value(&mut self, depth: usize) -> Result<Element, Error> {
        if depth >= 64 { return Err(self.error("helper expression nesting limit exceeded")); }
        self.skip()?;
        if !self.remaining().contains('`') && !self.remaining().starts_with("String") {
            return self.helper_value(0, true, depth);
        }
        if self.remaining().starts_with('`') && let Some(value) = self.parts_template(depth)? {
            return Ok(value);
        }
        if self.remaining().starts_with("String") && let Some(value) = self.parts_string()? {
            return Ok(Text(value));
        }
        let value = self.helper_value(2, true, depth)?;
        let end = self.pos;
        if !self.eat("?")? {
            self.pos = end;
            return Ok(value);
        }
        if value.truthy() {
            let first = self.pure_value(depth + 1)?;
            self.expect(":")?;
            self.helper_value(0, false, depth + 1)?;
            Ok(first)
        } else {
            self.helper_value(0, false, depth + 1)?;
            self.expect(":")?;
            self.pure_value(depth + 1)
        }
    }

    fn parts_string(&mut self) -> Result<Option<String>, Error> {
        let start = self.pos;
        if self.ident()? == "String" && self.eat("(")? && let Ok(id) = self.ident()
            && self.eat(")")? && !self.globals.contains_key("String")
            && !self.binding.as_ref().unwrap().contains_key("String") {
            match self.binding.as_ref().unwrap().get(&id) {
                Some(Bool(v)) => return Ok(Some(v.to_string())),
                Some(Element::Null) => return Ok(Some("null".into())),
                Some(Element::Undefined) => return Ok(Some("undefined".into())),
                Some(Element::Decimal(s)) => {
                    let n = s.parse::<f64>().ok().filter(|v| v.is_finite())
                        .ok_or_else(|| self.error("invalid decimal in String"))?;
                    return Ok(Some(if n == 0.0 { "0".into() }
                        else if n.abs() >= 1e21 { format!("{n:e}").replace('e', "e+") }
                        else if n.abs() < 1e-6 { format!("{n:e}") } else { n.to_string() }));
                }
                _ => {}
            }
        }
        self.pos = start;
        Ok(None)
    }

    fn parts_template(&mut self, depth: usize) -> Result<Option<Element>, Error> {
        let start = self.pos;
        let Some((prefix, _)) = self.remaining()[1..].split_once("${") else { return Ok(None) };
        if prefix.contains(['`', '\\', '\r', '\n']) { return Ok(None); }
        self.pos += prefix.len() + 3;
        let inner = self.pos;
        let name = self.ident()?;
        let text = if self.eat(".")? && self.eat("join")? {
            self.expect("(")?;
            let Text(sep) = self.helper_value(0, true, depth + 1)? else {
                return Err(self.error("expected string join separator"));
            };
            self.expect(")")?;
            let Some(Array(items)) = self.binding.as_ref().unwrap().get(&name) else {
                return Err(self.error("expected array for join"));
            };
            let mut text = String::new();
            for (i, item) in items.iter().enumerate() {
                let Text(part) = item else { return Err(self.error("expected text in join")); };
                if i != 0 { text.push_str(&sep); }
                text.push_str(part);
                if text.len() > 1024 { return Err(self.error("helper join limit exceeded")); }
            }
            text
        } else if name == "String" && self.remaining().starts_with('(') {
            self.pos = inner;
            let Some(text) = self.parts_string()? else { return Err(self.error("unsupported template String")); };
            text
        } else {
            self.pos = start;
            return Ok(None);
        };
        self.expect("}")?;
        let Some((suffix, _)) = self.remaining().split_once('`') else {
            return Err(self.error("unterminated helper template"));
        };
        if suffix.contains(['\\', '\r', '\n']) || suffix.contains("${") || prefix.len() + text.len() + suffix.len() > 1024 {
            return Err(self.error("invalid or oversized helper template"));
        }
        let total = self.copied_bytes.saturating_add(size_of::<Element>() + prefix.len() + text.len() + suffix.len());
        if total > 16 * 1024 * 1024 { return Err(self.error("helper expansion limit exceeded")); }
        self.copied_bytes = total;
        self.pos += suffix.len() + 1;
        Ok(Some(Text(format!("{prefix}{text}{suffix}"))))
    }

    pub(super) fn pure_keys(&mut self, name: &str, depth: usize) -> Result<Vec<Element>, Error> {
        let Some(Object(fields)) = self.binding.as_ref().unwrap().get(name) else {
            return Err(self.error("expected local object in for-in"));
        };
        let mut seen = std::collections::HashSet::new();
        if fields.len() > 256 || fields.iter().any(|(k, _)| k == "__proto__" || !seen.insert(k)) {
            return Err(self.error("invalid own-key enumeration"));
        }
        // Use the expression evaluator's own-key ordering and copy budget.
        // The intrinsic runs in isolation, without evaluating any bound text.
        let mut keys = Cursor::new("Object.keys(value)");
        let value = self.binding.as_mut().unwrap().remove(name).unwrap();
        keys.binding = Some([("value".into(), value)].into());
        keys.copied_bytes = self.copied_bytes;
        let result = keys.helper_value(0, true, depth);
        let value = keys.binding.as_mut().unwrap().remove("value").unwrap();
        self.binding.as_mut().unwrap().insert(name.into(), value);
        self.copied_bytes = keys.copied_bytes;
        match result {
            Ok(Array(keys)) => Ok(keys),
            Ok(_) => Err(self.error("expected own keys")),
            Err(err) => Err(self.error(err.message)),
        }
    }

    pub(super) fn pure_condition(&mut self, depth: usize) -> Result<Element, Error> {
        let start = self.pos;
        let negated = self.eat("!")?;
        if !self.eat("Object")? || !self.eat(".")? || !self.eat("prototype")? {
            self.pos = start;
            return self.helper_value(0, true, depth);
        }
        if self.globals.contains_key("Object") || self.binding.as_ref().unwrap().contains_key("Object") {
            return Err(self.error("shadowed Object prototype"));
        }
        self.parts(&[".", "hasOwnProperty", ".", "call", "("])?;
        let object = self.ident()?;
        self.expect(",")?;
        let Text(key) = self.helper_value(0, true, depth + 1)? else {
            return Err(self.error("expected string property key"));
        };
        self.expect(")")?;
        let Some(Object(fields)) = self.binding.as_ref().unwrap().get(&object) else {
            return Err(self.error("expected local object for own property check"));
        };
        Ok(Bool(fields.iter().any(|(k, _)| *k == key) != negated))
    }

    pub(super) fn pure_push(&mut self, name: &str, depth: usize) -> Result<Flow, Error> {
        self.parts(&["push", "("])?;
        let Text(text) = self.helper_value(0, true, depth)? else {
            return Err(self.error("expected text for local array push"));
        };
        self.expect(")")?;
        self.statement_end()?;
        let total = self.copied_bytes.saturating_add(size_of::<Element>() + text.len());
        if total > 16 * 1024 * 1024 || text.len() > 1024 {
            return Err(self.error("helper text expansion limit exceeded"));
        }
        let Some(Array(items)) = self.binding.as_mut().unwrap().get_mut(name) else {
            return Err(self.error("expected local array"));
        };
        if items.len() >= 256 { return Err(self.error("helper array limit exceeded")); }
        self.copied_bytes = total;
        items.push(Text(text));
        Ok(Flow::Next)
    }
}
