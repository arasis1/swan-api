//! Bounded row-local constants and construction of lists for recipe arguments.
use super::{Cursor, Error, arrays::{Arrays, Element}};
use std::collections::HashSet;

const MAX_STEPS: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_SAFE: i64 = (1_i64 << 53) - 1;

#[derive(Default)]
pub(super) struct Budget {
    steps: usize,
    bytes: usize,
}

#[derive(Clone, Default)]
pub(super) struct Scope {
    // Only arrays created in this row may be mutated. Parameters are read-only.
    lists: HashSet<String>,
}

impl Scope {
    pub(super) fn statement(
        &mut self, c: &mut Cursor<'_>, word: &str, receiver: &str, arrays: &Arrays,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        match word {
            "const" => {
                let name = c.fresh_name(receiver, arrays)?;
                c.expect("=")?;
                let start = c.pos;
                let value = if c.eat("[")? {
                    c.pos = start;
                    let rows = c.array_elements(false, 0)?;
                    if c.remaining().trim_start().starts_with('.') {
                        c.pos = start;
                        c.row_constant()?
                    } else {
                        self.lists.insert(name.clone());
                        Element::Array(rows)
                    }
                } else { c.row_constant()? };
                c.statement_end()?;
                c.binding.as_mut().unwrap().insert(name, value);
                Ok(())
            }
            "for" => {
                c.expect("(")?;
                if c.ident()? != "let" {
                    return Err(c.error("expected a block-scoped range counter"));
                }
                let counter = c.fresh_name(receiver, arrays)?;
                c.expect("=")?;
                let start = c.integer()?;
                c.expect(";")?;
                if c.ident()? != counter {
                    return Err(c.error("range condition must use its counter"));
                }
                c.expect("<")?;
                let end = c.integer()?;
                c.expect(";")?;
                if c.ident()? != counter || c.skip_has_newline()? {
                    return Err(c.error("expected range counter increment"));
                }
                c.expect("++")?;
                c.expect(")")?;
                let iterations = (end - start).max(0) as u64;
                if iterations > (MAX_STEPS - budget.steps) as u64 {
                    return Err(c.error("recipe range limit exceeded"));
                }
                let body = c.pos;
                // Parse even an empty range once to reject unknown statements.
                for i in 0..iterations.max(1) {
                    c.pos = body;
                    c.binding.as_mut().unwrap().insert(counter.clone(), Element::Integer(start + i as i64));
                    let result = self.push_block(c, iterations != 0, budget);
                    c.binding.as_mut().unwrap().remove(&counter);
                    result?;
                }
                Ok(())
            }
            "if" => {
                c.expect("(")?;
                let left = c.integer()?;
                c.expect(">")?;
                let right = c.integer()?;
                c.expect(")")?;
                self.push_block(c, left > right, budget)
            }
            _ => self.push(c, word, true, budget),
        }
    }

    pub(super) fn push_block(&self, c: &mut Cursor<'_>, apply: bool, budget: &mut Budget) -> Result<(), Error> {
        let block = c.eat("{")?;
        let name = c.ident()?;
        self.push(c, &name, apply, budget)?;
        if block { c.expect("}")?; }
        Ok(())
    }

    fn push(&self, c: &mut Cursor<'_>, name: &str, apply: bool, budget: &mut Budget) -> Result<(), Error> {
        if !self.lists.contains(name) {
            return Err(c.error(format!("unsupported loop statement or nonlocal list {name}")));
        }
        c.expect(".")?;
        if c.ident()? != "push" {
            return Err(c.error("expected local array push"));
        }
        c.expect("(")?;
        if !apply {
            // A skipped push may reference the very field the guard found absent.
            super::function_decls::scan(c, Some(')'))?;
            return c.statement_end();
        }
        let value = c.static_element(false, 0)?;
        c.expect(")")?;
        c.statement_end()?;
        let mut encoded = String::new();
        value.write(&mut encoded, false).map_err(|e| c.error(e))?;
        if budget.steps == MAX_STEPS || encoded.len() > MAX_BYTES - budget.bytes {
            return Err(c.error("recipe list expansion limit exceeded"));
        }
        budget.steps += 1;
        budget.bytes += encoded.len();
        let Some(Element::Array(values)) = c.binding.as_mut().and_then(|scope| scope.get_mut(name)) else {
            return Err(c.error("missing local array"));
        };
        values.push(value);
        Ok(())
    }
}

impl Cursor<'_> {
    // String choice chains used for registry IDs. Only compare like types.
    fn row_choice(&mut self, depth: usize) -> Result<Element, Error> {
        if depth >= 16 { return Err(self.error("nested string choice limit exceeded")); }
        self.skip()?;
        if self.remaining().starts_with(['"', '\'', '`']) {
            return Ok(Element::Text(self.string()?));
        }
        let matched = if self.remaining().starts_with('[') {
            let choices = self.array_elements(false, 0)?;
            self.parts(&[".", "includes", "("])?;
            let value = self.string_value()?;
            self.expect(")")?;
            choices.iter().any(|s| matches!(s, Element::Text(t) if t == &value))
        } else {
            let value = self.string_value()?;
            self.expect("===")?;
            value == self.string()?
        };
        self.expect("?")?;
        let yes = Element::Text(self.string()?);
        self.expect(":")?;
        let no = self.row_choice(depth + 1)?;
        Ok(if matched { yes } else { no })
    }

    pub(super) fn split_value(&mut self, value: Element) -> Result<Element, Error> {
        let end = self.pos;
        if !self.eat(".")? { self.pos = end; return Ok(value); }
        let Element::Text(text) = value else { return Err(self.error("expected text before split")); };
        Ok(Element::Text(self.split_part(&text)?.to_owned()))
    }

    fn row_constant(&mut self) -> Result<Element, Error> {
        self.skip()?;
        if let Some(json) = self.stack_expression()? { return Ok(Element::ItemStack(json)); }
        if self.remaining().starts_with('[') { return self.row_choice(0); }
        if self.remaining().starts_with(['"', '\'', '`']) {
            // Both sides must be strings. Preserve the newline for ASI.
            let mut text = self.string()?;
            loop {
                if text.len() > MAX_BYTES {
                    return Err(self.error("recipe string expansion limit exceeded"));
                }
                let end = self.pos;
                if !self.eat("+")? {
                    self.pos = end;
                    return Ok(Element::Text(text));
                }
                let mut part = self.string_value()?;
                let end = self.pos;
                if self.eat(".")? {
                    self.parts(&["toLowerCase", "(", ")"])?;
                    part = part.to_lowercase();
                } else { self.pos = end; }
                text.push_str(&part);
            }
        }
        let start = self.pos;
        if let Ok(name) = self.ident() {
            let binding = self.binding.as_ref().and_then(|b| b.get(&name));
            if matches!(binding, Some(Element::Array(_))) {
                let value = self.indexed_default(&name, 0)?;
                return self.split_value(value);
            }
            if matches!(binding, Some(Element::Text(_) | Element::Undefined | Element::Null)) {
                let missing = !matches!(binding, Some(Element::Text(_)));
                let end = self.pos;
                if self.eat("??")? {
                    let fallback = self.static_element(false, 0)?;
                    if missing { return Ok(fallback); }
                    return Ok(self.binding.as_ref().unwrap()[&name].clone());
                }
                self.pos = end;
                let end = self.pos;
                if self.eat("===")? {
                    self.pos = start;
                    return self.row_choice(0);
                }
                self.pos = end;
                let value = self.copy_member(&name, 0)?;
                return self.split_value(value);
            }
            if matches!(self.globals.get(&name), Some(Element::Expression(_))) {
                return self.lookup_call(&name, 0);
            }
            if self.object_binding(&name) {
                let member = self.pos;
                if !self.eat(".")? {
                    self.pos = member;
                    return self.copy_member(&name, 0);
                }
                let key = self.ident()?;
                let child = if self.eat(".")? { Some(self.ident()?) } else { None };
                if self.eat("??")? {
                    let fallback = self.static_element(false, 0)?;
                    let mut value = self.field(&name, &key)?;
                    if let Some(child) = child {
                        let Some(Element::Object(fields)) = value else {
                            return Err(self.error("expected nested object for field fallback"));
                        };
                        value = fields.iter().find(|(k, _)| k == &child).map(|(_, v)| v);
                    }
                    if matches!(value, None | Some(Element::Null | Element::Undefined)) { return Ok(fallback); }
                    let end = self.pos;
                    self.pos = member;
                    let value = self.copy_member(&name, 0)?;
                    self.pos = end;
                    return Ok(value);
                }
                if child.is_none() && self.eat("?")? {
                    if self.ident()? != name { return Err(self.error("expected matching fallback object")); }
                    self.expect(".")?;
                    if self.ident()? != key { return Err(self.error("expected matching fallback field")); }
                    self.expect(":")?;
                    let default = self.string()?;
                    return match self.field(&name, &key)? {
                        None | Some(Element::Null | Element::Bool(false) | Element::Integer(0)) => Ok(Element::Text(default)),
                        Some(Element::Text(s)) if s.is_empty() => Ok(Element::Text(default)),
                        Some(Element::Text(s)) => Ok(Element::Text(s.clone())),
                        _ => Err(self.error("expected string or absent field for fallback")),
                    };
                }
                self.pos = member;
                return self.copy_member(&name, 0);
            }
        }
        self.pos = start;
        Ok(Element::Integer(self.integer()?))
    }

    pub(super) fn fresh_name(&mut self, receiver: &str, arrays: &Arrays) -> Result<String, Error> {
        let name = self.local_name(receiver, arrays)?;
        if self.binding.as_ref().is_some_and(|scope| scope.contains_key(&name)) {
            return Err(self.error(format!("conflicting local binding {name}")));
        }
        Ok(name)
    }

    pub(super) fn integer(&mut self) -> Result<i64, Error> {
        let value = self.arithmetic(0, 0)?;
        if value.fract() != 0.0 {
            return Err(self.error("fractional recipe value requires explicit Math.floor"));
        }
        Ok(value as i64)
    }

    // JavaScript Number division is fractional until the explicit floor.
    // Keep the lookahead before whitespace so statement_end sees line breaks.
    pub(super) fn arithmetic(&mut self, precedence: u8, depth: usize) -> Result<f64, Error> {
        if depth >= 32 {
            return Err(self.error("recipe arithmetic nesting limit exceeded"));
        }
        self.skip()?;
        let mut left = if self.eat("(")? {
            let n = self.arithmetic(0, depth + 1)?;
            self.expect(")")?;
            n
        } else if self.remaining().starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            let start = self.pos;
            self.pos += usize::from(self.remaining().starts_with('-'));
            let digits = self.remaining().bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 || (digits > 1 && self.remaining().starts_with('0')) {
                return Err(self.error("expected decimal integer"));
            }
            self.pos += digits;
            self.source[start..self.pos].parse::<i64>().ok()
                .filter(|n| n.unsigned_abs() <= MAX_SAFE as u64)
                .ok_or_else(|| self.error("unsafe recipe integer"))? as f64
        } else {
            let name = self.ident()?;
            if name == "Math" {
                self.expect(".")?;
                let method = self.ident()?;
                self.expect("(")?;
                let n = self.arithmetic(0, depth + 1)?;
                let result = match method.as_str() {
                    "floor" => n.floor(),
                    "max" => {
                        self.expect(",")?;
                        n.max(self.arithmetic(0, depth + 1)?)
                    }
                    _ => return Err(self.error("expected Math.floor or binary Math.max")),
                };
                self.expect(")")?;
                result
            } else {
                match self.binding.as_ref().and_then(|scope| scope.get(&name)) {
                    Some(Element::Integer(n)) => *n as f64,
                    _ => return Err(self.error(format!("expected integer binding {name}"))),
                }
            }
        };
        loop {
            let end = self.pos;
            self.skip()?;
            let op = self.remaining().as_bytes().first().copied();
            let rank = match op {
                Some(b'+' | b'-') => 1,
                Some(b'*' | b'/' | b'%') => 2,
                _ => 0,
            };
            if rank <= precedence {
                self.pos = end;
                return Ok(left);
            }
            if self.remaining().starts_with("++") || self.remaining().starts_with("--") {
                return Err(self.error("unexpected update in recipe arithmetic"));
            }
            self.pos += 1;
            let right = self.arithmetic(rank, depth + 1)?;
            left = match op {
                Some(b'+') => left + right,
                Some(b'-') => left - right,
                Some(b'*') => left * right,
                Some(b'/') => left / right,
                Some(b'%') => left % right,
                _ => unreachable!(),
            };
            if !left.is_finite() || left.abs() > MAX_SAFE as f64 {
                return Err(self.error("non-finite or unsafe recipe arithmetic"));
            }
        }
    }
}
