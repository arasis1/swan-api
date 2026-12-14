use super::{Cursor, Element, Error, Flow, Frame, Locals, function_decls, reserved};

impl Cursor<'_> {
    // The event traversal requires a leading row declaration. Pure loops also
    // traverse strings and can have a single conditional statement as their body.
    pub(super) fn pure_for(&mut self, depth: usize, active: bool, locals: &mut Locals,
                           frame: &mut Frame) -> Result<Flow, Error> {
        self.expect("(")?;
        if !active {
            function_decls::scan(self, Some(')'))?;
            return self.pure_statement(depth + 1, false, locals, frame);
        }
        if frame.loops.len() >= 8 { return Err(self.error("pure loop nesting limit exceeded")); }
        let kind = self.ident()?;
        let counter = self.ident()?;
        match kind.as_str() {
            "var" => self.parts(&["=", "0", ";", &counter, "<"])?,
            "const" if self.ident()? == "in" => {}
            _ => return Err(self.error("expected indexed or own-key loop")),
        }
        let list = self.ident()?;
        let mut keys = if kind == "const" {
            self.expect(")")?;
            Some(self.pure_keys(&list, depth + 1)?.into_iter())
        } else {
            self.parts(&[".", "length", ";", &counter])?;
            if self.skip_has_newline()? { return Err(self.error("newline before loop increment")); }
            self.parts(&["++", ")"])?;
            None
        };
        if reserved(&counter) || counter == list || (keys.is_none() && frame.lexical.contains(&counter))
            || frame.loops.iter().any(|(i, src)| i == &counter || src == &counter) {
            return Err(self.error("invalid pure loop counter"));
        }
        // The restricted body cannot replace the source or change its length.
        let len = if let Some(keys) = &keys { keys.len() } else { match self.binding.as_ref().unwrap().get(&list) {
            Some(Element::Array(values)) => values.len(),
            Some(Element::Text(text)) => text.encode_utf16().count(),
            _ => return Err(self.error("expected local array or string in pure loop")),
        }};
        let start = self.pos;
        self.pure_statement(depth + 1, false, locals, frame)?;
        let end = self.pos;
        let old = self.binding.as_mut().unwrap().remove(&counter);
        if keys.is_none() { frame.objects.remove(&counter); }
        frame.loops.push((counter.clone(), list));
        for i in 0..=len {
            let value = if let Some(keys) = &mut keys {
                let Some(key) = keys.next() else { break };
                key
            } else { Element::Integer(i as i64) };
            self.binding.as_mut().unwrap().insert(counter.clone(), value);
            if i == len { break; }
            self.pos = start;
            frame.iterations += 1;
            if frame.iterations > 65536 { return Err(self.error("pure loop iteration limit exceeded")); }
            match self.pure_statement(depth + 1, true, locals, frame)? {
                Flow::Return(value) => return Ok(Flow::Return(value)),
                Flow::Next | Flow::Continue => {}
            }
        }
        frame.loops.pop();
        if keys.is_some() {
            let scope = self.binding.as_mut().unwrap();
            if let Some(old) = old { scope.insert(counter, old); } else { scope.remove(&counter); }
        }
        self.pos = end;
        Ok(Flow::Next)
    }

    pub(super) fn pure_update(&mut self, name: &str, depth: usize, frame: &Frame) -> Result<Flow, Error> {
        let line = self.line();
        if frame.loops.iter().any(|(_, source)| source == name) {
            return Err(self.error("unsupported mutation of loop source"));
        }
        if frame.arrays.contains(name) && self.eat(".")? {
            return self.pure_push(name, depth + 1);
        }
        if frame.lexical.contains(name) || frame.loops.iter().any(|(i, _)| i == name) {
            return Err(self.error("unsupported update to lexical binding or loop counter"));
        }
        if !self.skip_has_newline()? && self.eat("++")? {
            self.statement_end()?;
            let Some(Element::Integer(n)) = self.binding.as_mut().unwrap().get_mut(name) else {
                return Err(self.error("expected local integer increment"));
            };
            if n.unsigned_abs() >= (1 << 53) - 1 { return Err(self.error("unsafe integer increment")); }
            *n += 1;
        } else if frame.objects.contains(name) && self.eat("[")? {
            let Element::Text(key) = self.helper_value(0, true, depth + 1)? else {
                return Err(self.error("expected string key"));
            };
            self.parts(&["]", "=", "true"])?;
            self.statement_end()?;
            let Some(Element::Object(fields)) = self.binding.as_mut().unwrap().get_mut(name) else {
                return Err(self.error("expected local object"));
            };
            if key == "__proto__" { return Err(self.error("unsupported prototype write")); }
            if let Some((_, value)) = fields.iter_mut().find(|(k, _)| k == &key) {
                *value = Element::Bool(true);
            } else {
                if fields.len() >= 256 { return Err(self.error("helper object field limit exceeded")); }
                fields.push((key, Element::Bool(true)));
            }
        } else {
            return Err(Error { line, message: format!("unsupported pure helper statement {name}") });
        }
        Ok(Flow::Next)
    }

    pub(super) fn pure_throw(&mut self, depth: usize) -> Result<Flow, Error> {
        let line = self.line();
        if self.skip_has_newline()? { return Err(self.error("newline after throw")); }
        if self.ident()? != "new" || self.ident()? != "Error" || self.globals.contains_key("Error")
            || self.binding.as_ref().unwrap().contains_key("Error") {
            return Err(self.error("unsupported pure helper throw"));
        }
        self.expect("(")?;
        let Element::Text(message) = self.helper_value(0, true, depth + 1)? else {
            return Err(self.error("expected Error message"));
        };
        self.expect(")")?;
        self.statement_end()?;
        self.thrown = Some(Element::Text(format!("Error: {message}")));
        Err(Error { line, message: format!("throw Error: {message}") })
    }
}
