use super::{Arrays, Cursor, Element, Error, Output};
use crate::recipes::function_decls::scan;

#[cfg(test)]
#[path = "indexed/tests.rs"]
mod tests;

impl Cursor<'_> {
    pub(super) fn indexed_statements(&mut self, event: &str, out: &mut Output) -> Result<bool, Error> {
        let start = self.pos;
        if self.remaining().starts_with("if") {
            // Leave other predicates untouched for the shared branch handlers.
            if self.ident()? != "if" || !self.eat("(")? || !self.eat("!")? {
                self.pos = start;
                return Ok(false);
            }
            let Ok(name) = self.ident() else { self.pos = start; return Ok(false) };
            if !self.eat("||")? || !self.eat("!")? || !self.eat("Array")? ||
                !self.eat(".")? || !self.eat("isArray")? {
                self.pos = start;
                return Ok(false);
            }
            self.expect("(")?;
            if self.ident()? != name {
                return Err(self.error("mismatched array guard"));
            }
            self.parts(&[")", ")", "{"])?;
            let scope = self.binding.as_ref().unwrap();
            if event == "Array" || self.aliases.contains_key("Array") ||
                self.globals.contains_key("Array") || scope.contains_key("Array") {
                return Err(self.error("shadowed Array predicate"));
            }
            let Some(value) = scope.get(&name) else {
                return Err(self.error(format!("unresolved array guard parameter {name}")));
            };
            if !matches!(value, Element::Array(_)) {
                self.skip()?;
                let line = self.line();
                let action = self.ident()?;
                return Err(Error { line, message: format!("unsupported active array guard statement {action} for {name}") });
            }
            scan(self, Some('}'))?;
            return Ok(true);
        }
        if !self.remaining().starts_with("for") || self.ident()? != "for" {
            self.pos = start;
            return Ok(false);
        }
        self.shared_indexed_loop(event, out, |c, out| {
            let first = c.pos;
            let builder = c.remaining().starts_with("var") && c.ident()? == "var";
            c.pos = first;
            if builder { c.builder_row(event, out) } else { c.shared_body(event, out) }
        })?;
        Ok(true)
    }

    // The caller consumed `for`. Each callback sees only the rest of the row body
    // after the indexed binding and may finish early for a continue statement.
    pub(super) fn shared_indexed_loop(&mut self, event: &str, out: &mut Output,
        mut run: impl FnMut(&mut Self, &mut Output) -> Result<(), Error>) -> Result<(), Error>
    {
        if out.index_depth >= 8 { return Err(self.error("deeply nested indexed traversal")); }
        self.expect("(")?;
        if self.ident()? != "var" { return Err(self.error("expected var loop counter")); }
        let counter = self.local_name(event, &Arrays::new())?;
        self.parts(&["=", "0", ";", &counter, "<"])?;
        let list = self.ident()?;
        self.parts(&[".", "length", ";", &counter])?;
        if self.skip_has_newline()? { return Err(self.error("line break before loop increment")); }
        self.parts(&["++", ")", "{"])?;
        if self.ident()? != "var" { return Err(self.error("expected var indexed binding")); }
        let row = self.local_name(event, &Arrays::new())?;
        self.parts(&["=", &list, "[", &counter])?;
        self.skip()?;
        if !self.remaining().starts_with(']') { return Err(self.error("expected bare loop counter")); }
        let scope = self.binding.as_ref().unwrap();
        if counter == row || scope.contains_key(&counter) || scope.contains_key(&row) {
            return Err(self.error("shadowed indexed binding"));
        }
        if !scope.contains_key(&list) {
            return Err(self.error("expected array parameter"));
        }
        let outer: std::collections::HashSet<_> = scope.keys().cloned().collect();
        // Charge the array once, then move each value into its iteration.
        // Read at the closing bracket so copy_member cannot consume the next statement.
        let Element::Array(rows) = self.copy_member(&list, 0)? else {
            return Err(self.error("expected indexed array"));
        };
        self.expect("]")?;
        self.statement_end()?;
        let body = self.pos;
        scan(self, Some('}'))?;
        let end = self.pos;
        let source = self.source;
        // Keep the prefix so line numbers stay relative to the enclosing function.
        self.source = &source[..end - 1];
        out.index_depth += 1;
        let result = rows.into_iter().enumerate().try_for_each(|(i, value)| {
            self.pos = body;
            self.skip()?;
            out.indexed_row(self)?;
            let scope = self.binding.as_mut().unwrap();
            scope.insert(counter.clone(), Element::Integer(i as i64));
            scope.insert(row.clone(), value);
            let aliases = self.aliases.clone();
            let prefixes = self.prefixes.clone();
            let result = run(self, out);
            self.aliases = aliases;
            self.prefixes = prefixes;
            self.binding.as_mut().unwrap().retain(|name, _| outer.contains(name));
            result.map_err(|mut err| {
                err.message = format!("{counter}={i}: {}", err.message);
                err
            })
        });
        out.index_depth -= 1;
        self.source = source;
        self.pos = end;
        result
    }
}
