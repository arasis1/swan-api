//! Block-scoped traversal of fixed arrays and one-argument index helpers.
use super::{Arrays, Cursor, Error, Output, arrays::Element, helpers, listeners::Function};

impl Cursor<'_> {
    // A numeric bound is independent of any array. Leave list.length to
    // indexed_header, which requires a zero start and a strict comparison.
    pub(super) fn integer_range(&mut self, index: &str) -> Result<Option<std::ops::Range<i64>>, Error> {
        let header = self.pos;
        let start = self.integer()?;
        self.expect(";")?;
        if self.ident()? != index { return Err(self.error("wrong loop counter")); }
        let inclusive = self.eat("<=")?;
        if !inclusive { self.expect("<")?; }
        self.skip()?;
        if !self.remaining().starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            self.pos = header;
            return Ok(None);
        }
        let last = self.integer()?;
        self.index_increment(index)?;
        // Safe JS integers leave room for an exclusive endpoint in i64.
        Ok(Some(start..last + i64::from(inclusive)))
    }

    pub(super) fn scoped_index(&mut self, event: &str, arrays: &Arrays, functions: &mut helpers::Functions,
        out: &mut Output, index: &str, range: std::ops::Range<i64>) -> Result<(), Error>
    {
        if range.is_empty() || out.index_depth >= 8 {
            return Err(self.error("empty or deeply nested indexed traversal"));
        }
        if functions.contains_key(index) || self.binding.as_ref().is_some_and(|b| b.contains_key(index)) {
            return Err(self.error("shadowed loop counter"));
        }
        let start = self.pos;
        let nested = self.binding.is_some();
        let names: std::collections::HashSet<_> = self.binding.get_or_insert_default().keys().cloned().collect();
        out.index_depth += 1;
        for i in range {
            self.pos = start;
            self.binding.as_mut().unwrap().insert(index.to_owned(), Element::Integer(i));
            self.loop_body(event, arrays, functions, out).map_err(|mut e| {
                e.message = format!("{index}={i}: {}", e.message);
                e
            })?;
            self.binding.as_mut().unwrap().retain(|key, _| names.contains(key));
        }
        out.index_depth -= 1;
        if !nested { self.binding = None; }
        Ok(())
    }

    pub(super) fn indexed_binding(&mut self, event: &str, arrays: &Arrays) -> Result<(), Error> {
        let name = self.local_name(event, arrays)?;
        if self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
            return Err(self.error(format!("duplicate indexed local {name}")));
        }
        self.expect("=")?;
        let source = self.ident()?;
        let rows = arrays.get(&source).ok_or_else(|| self.error("expected indexed array"))?;
        self.expect("[")?;
        let arg = self.ident()?;
        let (counter, func) = if self.eat("(")? {
            let counter = self.ident()?;
            self.expect(")")?;
            let Some(Element::Expression(f)) = self.globals.get(&arg) else {
                return Err(self.error(format!("missing index function {arg}")));
            };
            (counter, Some(f.clone()))
        } else { (arg, None) };
        self.expect("]")?;
        let Some(Element::Integer(i)) = self.binding.as_ref().and_then(|b| b.get(&counter)) else {
            return Err(self.error("expected loop counter"));
        };
        let mut index = usize::try_from(*i).map_err(|_| self.error("invalid loop index"))?;
        if let Some(f) = func { index = index_result(&f, index)?; }
        let mut value = rows.get(index).ok_or_else(|| self.error(format!("{source}[{index}] out of bounds")))?.clone();
        loop {
            let end = self.pos;
            if !self.eat(".")? { self.pos = end; break; }
            self.parts(&["replace", "("])?;
            let pattern = self.string()?;
            self.expect(",")?;
            let replacement = self.string_value()?;
            self.expect(")")?;
            if replacement.contains('$') { return Err(self.error("unsupported replacement substitution")); }
            let Element::Text(text) = &mut value else { return Err(self.error("expected string for replace")); };
            // String.replace with a literal pattern changes the first occurrence.
            *text = text.replacen(&pattern, &replacement, 1);
            if text.len() > 1024 { return Err(self.error("indexed string limit exceeded")); }
        }
        self.statement_end()?;
        self.binding.as_mut().unwrap().insert(name, value);
        Ok(())
    }
}

// Each equality branch returns its own explicit index. The final return
// advances the counter. Do not infer cycle boundaries from the array length.
fn index_result(f: &Function, index: usize) -> Result<usize, Error> {
    fn number(c: &mut Cursor<'_>) -> Result<usize, Error> {
        c.number()?.parse().map_err(|_| c.error("expected nonnegative index"))
    }
    let mut c = Cursor::new(&f.body);
    let mut run = || {
        let [arg] = f.parameters.as_slice() else { return Err(c.error("expected one index parameter")); };
        let mut result = None;
        while c.eat("if")? {
            c.parts(&["(", arg, "=="])?;
            let test = number(&mut c)?;
            c.parts(&[")", "return"])?;
            if c.skip_has_newline()? { return Err(c.error("missing index return value")); }
            let next = number(&mut c)?;
            c.statement_end()?;
            if index == test && result.is_none() { result = Some(next); }
        }
        c.expect("return")?;
        if c.skip_has_newline()? { return Err(c.error("missing index increment")); }
        c.parts(&[arg, "+"])?;
        let step = number(&mut c)?;
        c.statement_end()?;
        c.skip()?;
        if !c.remaining().is_empty() { return Err(c.error("unsupported index helper statement")); }
        result.or_else(|| index.checked_add(step)).ok_or_else(|| c.error("index overflow"))
    };
    run().map_err(|mut e| { e.line += f.first_line - 1; e })
}
