//! Resolve JS method probes using the schema chosen for this reload.
//! A compiler diagnostic is not a JavaScript exception.
use super::{Builder, Cursor, Error, Output};

impl Cursor<'_> {
    pub(super) fn builder_condition(&mut self, state: &Builder<'_>, out: &Output) -> Result<bool, Error> {
        let start = self.pos;
        let bytes = self.copied_bytes;
        // Forms supported here are a bare probe or a left operand && probe.
        // Let the normal expression parser handle unrelated conditions.
        let enabled = if self.probe_start(state) {
            true
        } else {
            let lhs = self.helper_value(4, true, 0)?;
            if self.remaining().trim_start().starts_with(')') { return Ok(lhs.truthy()); }
            if !self.eat("&&")? || !self.probe_start(state) {
                self.pos = start;
                self.copied_bytes = bytes;
                return Ok(self.helper_expr()?.truthy());
            }
            lhs.truthy()
        };
        let name = self.ident()?;
        let method = if name == "typeof" {
            if self.ident()? != state.name { return Err(self.error("unknown builder reference")); }
            self.expect(".")?;
            let field = self.ident()?;
            self.expect("===")?;
            if self.string()? != "function" { return Err(self.error("expected callable test")); }
            field
        } else {
            self.expect("(")?;
            if self.ident()? != state.name { return Err(self.error("unknown builder reference")); }
            self.expect(",")?;
            let field = self.string()?;
            self.expect(")")?;
            if enabled {
                // A safe dynamic property probe returns false on a thrown lookup.
                let f = self.shared_function(&name).ok_or_else(|| self.error("missing property predicate"))?;
                let [obj, key] = f.parameters.as_slice() else { return Err(self.error("expected two predicate parameters")); };
                let mut body = Cursor::new(&f.body);
                body.parts(&["try", "{", "return", obj, "&&", obj, "[", key, "]", "!=", "null"])?;
                body.statement_end()?;
                body.parts(&["}", "catch", "("])?;
                body.ident()?;
                body.parts(&[")", "{", "return", "false"])?;
                body.statement_end()?;
                body.expect("}")?;
                body.skip()?;
                if !body.remaining().is_empty() { return Err(self.error("extra property predicate statements")); }
            }
            field
        };
        if !enabled { return Ok(false); }
        let call = state.call.as_ref().ok_or_else(|| self.error("unassigned builder"))?;
        out.schemas.and_then(|s| s.builder_method(&call.schema, &method))
            .ok_or_else(|| self.error(format!("unverified {} method {method}", call.schema)))
    }

    fn probe_start(&mut self, state: &Builder<'_>) -> bool {
        if state.name.is_empty() { return false; }
        let start = self.pos;
        let result = self.ident().is_ok_and(|word| {
            if word == "typeof" {
                self.ident().as_deref() == Ok(&state.name) && self.eat(".") == Ok(true)
            } else {
                self.shared_function(&word).is_some()
                    && !self.binding.as_ref().is_some_and(|b| b.contains_key(&word))
                    && self.eat("(") == Ok(true) && self.ident().as_deref() == Ok(&state.name)
                    && self.eat(",") == Ok(true)
            }
        });
        self.pos = start;
        result
    }
}
