use super::{Arrays, Cursor, Error, HashSet, Output, arrays::Element, helpers};

#[cfg(test)]
#[path = "generated/tests.rs"]
mod tests;

impl Cursor<'_> {
    // Only callback declarations shadow globals. Move their vectors temporarily
    // so shared_call charges its normal argument copy and restores the caller.
    pub(super) fn with_event_arrays(&mut self, arrays: &mut Arrays, out: &mut Output,
        run: impl FnOnce(&mut Self, &mut Output) -> Result<(), Error>) -> Result<(), Error>
    {
        let names: Vec<_> = out.captures.names.iter().filter(|k| arrays.contains_key(*k)).cloned().collect();
        if names.is_empty() { return run(self, out); }
        let unbound = self.binding.is_none();
        let scope = self.binding.get_or_insert_default();
        if names.iter().any(|k| scope.contains_key(k)) {
            return Err(self.error("conflicting callback array binding"));
        }
        for name in &names {
            let rows = std::mem::take(arrays.get_mut(name).unwrap());
            scope.insert(name.clone(), Element::Array(rows));
        }
        let result = run(self, out);
        let scope = self.binding.as_mut().unwrap();
        for name in names {
            let Some(Element::Array(rows)) = scope.remove(&name) else { unreachable!() };
            arrays.insert(name, rows);
        }
        if unbound && scope.is_empty() { self.binding = None; }
        result
    }

    pub(super) fn generate_rows(&mut self, event: &str, arrays: &mut Arrays,
        functions: &helpers::Functions, out: &mut Output, target: &str) -> Result<(), Error>
    {
        if self.ident()? != "for" { return Err(self.error("expected loop filling empty recipe array")); }
        self.expect("(")?;
        if self.ident()? != "var" { return Err(self.error("expected var counter")); }
        let index = self.local_name(event, arrays)?;
        if functions.contains_key(&index) || self.binding.as_ref().is_some_and(|b| b.contains_key(&index)) {
            return Err(self.error("conflicting generated row counter"));
        }
        self.expect("=")?;
        let source = self.indexed_header(&index, arrays)?;
        let count = arrays[&source].len();
        let limit = if out.allow_remove { 4096 } else { 256 };
        if count == 0 || count > limit {
            return Err(self.error("invalid generated recipe array length"));
        }
        let body = self.pos;
        self.with_event_arrays(arrays, out, |c, _| {
            let outer: HashSet<_> = c.binding.as_ref().unwrap().keys().cloned().collect();
            let mut bytes = 0;
            for i in 0..count {
                c.pos = body;
                let scope = c.binding.as_mut().unwrap();
                scope.retain(|key, _| outer.contains(key));
                scope.insert(index.clone(), Element::Integer(i as i64));
                c.generated_row(event, target, functions, &mut bytes).map_err(|mut err| {
                    err.message = format!("{source}[{i}]: {}", err.message);
                    err
                })?;
            }
            // var declarations survive the loop, including the final increment.
            c.binding.as_mut().unwrap().insert(index, Element::Integer(count as i64));
            Ok(())
        })
    }

    fn generated_row(&mut self, event: &str, target: &str, functions: &helpers::Functions,
        bytes: &mut usize) -> Result<(), Error>
    {
        loop {
            let word = self.ident()?;
            if word == target { break; }
            if word != "var" { return Err(self.error("expected generated row variable or push")); }
            let name = self.local_name(event, &Arrays::new())?;
            if functions.contains_key(&name) || self.binding.as_ref().unwrap().contains_key(&name) {
                return Err(self.error("conflicting generated row variable"));
            }
            self.expect("=")?;
            let value = self.helper_expr()?;
            self.statement_end()?;
            self.binding.as_mut().unwrap().insert(name, value);
        }
        self.parts(&[".", "push", "("])?;
        let value = self.helper_expr()?;
        if !matches!(value, Element::Object(_)) { return Err(self.error("expected generated recipe object")); }
        let mut encoded = String::new();
        value.write(&mut encoded, false).map_err(|msg| self.error(msg))?;
        *bytes += encoded.len();
        if *bytes > 16 * 1024 * 1024 { return Err(self.error("generated recipe array limit exceeded")); }
        self.expect(")")?;
        self.statement_end()?;
        self.expect("}")?;
        let Some(Element::Array(rows)) = self.binding.as_mut().unwrap().get_mut(target) else { unreachable!() };
        rows.push(value);
        Ok(())
    }
}
