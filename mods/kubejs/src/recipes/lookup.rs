//! Tables populated in script order and queried by static recipe helpers.
use super::{Cursor, Error, arrays::{Element, Parameters}, function_decls};
use std::sync::Arc;

impl Cursor<'_> {
    pub(super) fn table_initializer(&mut self) -> Result<(), Error> {
        self.parts(&["(", "const", "["])?;
        let mut names = Vec::new();
        loop {
            let name = self.local_name("", &Default::default())?;
            if names.contains(&name) || names.len() >= 64 {
                return Err(self.error("invalid table row bindings"));
            }
            names.push(name);
            if !self.eat(",")? { break; }
        }
        self.parts(&["]", "of"])?;
        let source = self.ident()?;
        let Element::Array(rows) = self.copy_member(&source, 0)? else {
            return Err(self.error("expected table input array"));
        };
        self.parts(&[")", "{"])?;
        if rows.is_empty() { return function_decls::scan(self, Some('}')); }
        let table = self.ident()?;
        self.expect("[")?;
        let key = self.ident()?;
        self.parts(&["]", "="])?;
        let start = self.pos;
        let params = Parameters::Tuple(names);
        for (i, row) in rows.iter().enumerate() {
            let scope = params.bind(row).map_err(|e| self.error(format!("table row {i}: {e}")))?;
            let Some(Element::Text(id)) = scope.get(&key) else {
                return Err(self.error("expected string key from table row"));
            };
            if id == "__proto__" { return Err(self.error("invalid table key")); }
            let id = id.clone();
            self.binding = Some(scope);
            self.pos = start;
            let value = self.static_element(false, 0)?;
            self.statement_end()?;
            self.expect("}")?;
            self.binding = None;
            let Some(Element::Object(fields)) = Arc::make_mut(&mut self.globals).get_mut(&table) else {
                return Err(self.error(format!("expected table object {table}")));
            };
            if let Some((_, old)) = fields.iter_mut().find(|(k, _)| k == &id) {
                *old = value;
            } else {
                fields.push((id, value));
            }
        }
        Ok(())
    }

    // JS || differs from ??: zero and false also select the right operand.
    pub(super) fn indexed_default(&mut self, name: &str, depth: usize) -> Result<Element, Error> {
        if depth >= 63 { return Err(self.error("indexed fallback nesting limit exceeded")); }
        let start = self.pos;
        if self.eat("[")? {
            let index = self.number()?.parse::<usize>().map_err(|_| self.error("expected fixed index"))?;
            self.expect("]")?;
            let nullish = self.eat("??")?;
            if nullish || self.eat("||")? {
                let fallback = self.static_element(false, depth + 1)?;
                let Some(Element::Array(row)) = self.binding.as_ref().and_then(|b| b.get(name)) else {
                    return Err(self.error("expected bound array"));
                };
                let missing = if nullish {
                    matches!(row.get(index), None | Some(Element::Null | Element::Undefined))
                } else {
                    !row.get(index).is_some_and(Element::truthy)
                };
                if missing { return Ok(fallback); }
                let end = self.pos;
                self.pos = start;
                let value = self.copy_member(name, depth)?;
                self.pos = end;
                return Ok(value);
            }
        }
        self.pos = start;
        self.copy_member(name, depth)
    }

    pub(super) fn lookup_call(&mut self, name: &str, depth: usize) -> Result<Element, Error> {
        let Some(Element::Expression(f)) = self.globals.get(name).cloned() else {
            return Err(self.error(format!("expected lookup function {name}")));
        };
        let (arg, variant) = match f.parameters.as_slice() {
            [arg] => (arg, None),
            [arg, kind] if arg != kind => (arg, Some(kind)),
            _ => return Err(self.error("expected lookup key and optional variant")),
        };
        let call = self.line();
        self.expect("(")?;
        let key = self.string_value()?;
        let variant = if let Some(kind) = variant {
            self.expect(",")?;
            Some((kind.as_str(), self.string_value()?))
        } else { None };
        self.expect(")")?;
        let mut body = Cursor::new(&f.body);
        body.copied_bytes = self.copied_bytes;
        let result = body.lookup_result(arg, key, variant, &self.globals, depth).map_err(|e| Error {
            line: call, message: format!("{name}:{}: {}", f.first_line + e.line - 1, e.message),
        })?;
        self.copied_bytes = body.copied_bytes;
        Ok(result)
    }

    fn lookup_result(&mut self, arg: &str, key: String, variant: Option<(&str, String)>, globals: &super::arrays::Bindings, depth: usize)
        -> Result<Element, Error>
    {
        self.expect("const")?;
        let local = self.local_name(arg, &Default::default())?;
        self.expect("=")?;
        self.skip()?;
        let membership = self.remaining().starts_with('[');
        let mut scope = super::arrays::Bindings::new();
        let selected = if membership {
            let rows = self.array_elements(false, 0)?;
            rows.iter().any(|v| matches!(v, Element::Text(s) if s == &key))
        } else {
            let table = self.ident()?;
            self.parts(&["[", arg, "]"])?;
            let Some(Element::Object(fields)) = globals.get(&table) else {
                return Err(self.error(format!("missing lookup table {table}")));
            };
            match fields.iter().find(|(k, _)| k == &key) {
                Some((_, row @ Element::Object(_))) => { scope.insert(local.clone(), row.clone()); true }
                None if !matches!(key.as_str(), "__proto__" | "constructor" | "toString" | "valueOf") => false,
                _ => return Err(self.error("unsupported lookup value")),
            }
        };
        if let Some((name, value)) = variant {
            if !membership || name == local { return Err(self.error("expected a distinct membership variant")); }
            scope.insert(name.to_owned(), Element::Text(value));
        }
        scope.insert(arg.to_owned(), Element::Text(key));
        self.binding = Some(scope);
        self.statement_end()?;
        self.parts(&["if", "(", &local])?;
        if membership { self.parts(&[".", "includes", "(", arg, ")"])?; }
        self.parts(&[")", "{"])?;
        self.skip()?;
        let first = if !selected {
            function_decls::scan(self, Some('}'))?;
            None
        } else if self.remaining().starts_with("if") {
            self.variant_returns(depth)?
        } else {
            let value = self.lookup_return(depth)?;
            self.expect("}")?;
            Some(value)
        };
        let fallback = self.lookup_return(depth)?;
        self.skip()?;
        if !self.remaining().is_empty() { return Err(self.error("unexpected statement after lookup")); }
        Ok(first.unwrap_or(fallback))
    }

    // Ordered string comparisons inside an includes guard. Only the first
    // matching return executes, otherwise control falls through to the default.
    fn variant_returns(&mut self, depth: usize) -> Result<Option<Element>, Error> {
        let mut result = None;
        while !self.eat("}")? {
            self.parts(&["if", "("])?;
            let mut matches = true;
            loop {
                let name = self.ident()?;
                self.expect("===")?;
                let expected = self.string()?;
                let Some(Element::Text(actual)) = self.binding.as_ref().and_then(|b| b.get(&name)) else {
                    return Err(self.error("expected string lookup parameter"));
                };
                matches &= actual == &expected;
                if !self.eat("&&")? { break; }
            }
            self.parts(&[")", "{"])?;
            if matches && result.is_none() {
                result = Some(self.lookup_return(depth)?);
                self.expect("}")?;
            } else {
                function_decls::scan(self, Some('}'))?;
            }
        }
        Ok(result)
    }

    fn lookup_return(&mut self, depth: usize) -> Result<Element, Error> {
        if self.ident()? != "return" || self.skip_has_newline()? {
            return Err(self.error("expected lookup return value"));
        }
        let result = self.static_element(false, depth)?;
        self.statement_end()?;
        Ok(result)
    }
}
