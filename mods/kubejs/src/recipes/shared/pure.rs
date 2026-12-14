use super::{Cursor, Element, Error};
use super::super::{function_decls, reserved};

#[cfg(test)]
#[path = "pure/tests.rs"]
mod tests;

#[path = "pure/control.rs"]
mod control;
#[path = "pure/cache.rs"]
mod cache;
#[path = "pure/parts.rs"]
mod parts;

enum Flow {
    Next,
    Continue,
    Return(Element),
}

#[derive(Default)]
struct Frame {
    loops: Vec<(String, String)>,
    iterations: usize,
    // Only locally constructed objects may receive writes.
    objects: std::collections::HashSet<String>,
    arrays: std::collections::HashSet<String>,
    lexical: std::collections::HashSet<String>,
}

struct Local {
    name: String,
    old: Option<Element>,
    shadowed: bool,
    was_array: bool,
}
type Locals = Vec<Local>;

impl Cursor<'_> {
    pub(super) fn pure_call(&mut self, name: &str, args: Vec<Element>, depth: usize) -> Result<Element, Error> {
        if depth >= 64 { return Err(self.error("helper call nesting limit exceeded")); }
        if self.binding.as_ref().is_some_and(|scope| scope.contains_key(name)) {
            return Err(self.error(format!("shadowed helper {name}")));
        }
        let f = self.shared_function(name).ok_or_else(|| self.error(format!("unknown helper {name}")))?;
        let key = if f.body.contains("for") { cache::key(name, &args, depth) } else { None };
        if let Some(key) = &key && let Some(value) = self.pure_cache.borrow().get(key)
            && let Some(bytes) = cache::cost(value) {
            let total = self.copied_bytes.saturating_add(bytes);
            if total > 16 * 1024 * 1024 { return Err(self.error("helper expansion limit exceeded")); }
            self.copied_bytes = total;
            return Ok(value.clone());
        }
        let mut body = Cursor::new(&f.body);
        body.globals = self.globals.clone();
        body.pure_cache = self.pure_cache.clone();
        body.item_ids = self.item_ids;
        let values = args.into_iter().chain(std::iter::repeat(Element::Undefined));
        body.binding = Some(f.parameters.iter().cloned().zip(values).collect());
        // Charge calls even when no argument or global is copied.
        body.copied_bytes = self.copied_bytes.saturating_add(f.body.len() + size_of::<Element>());
        if body.copied_bytes > 16 * 1024 * 1024 {
            return Err(self.error("helper expansion limit exceeded"));
        }
        let mut frame = Frame::default();
        let result = body.pure_block(depth, &mut frame);
        self.copied_bytes = body.copied_bytes;
        if body.thrown.is_some() { self.thrown = body.thrown; }
        let value = result.map(|v| match v {
            Flow::Return(value) => value,
            Flow::Next | Flow::Continue => Element::Undefined,
        }).map_err(|err| self.error(
            format!("{name}:{}: {}", f.first_line + err.line - 1, err.message)
        ))?;
        if let Some(key) = key && frame.iterations != 0 && let Some(bytes) = cache::cost(&value) {
            let mut cache = self.pure_cache.borrow_mut();
            let total = self.copied_bytes.saturating_add(key.len() + bytes);
            if cache.len() < cache::MAX_ENTRIES && total <= 16 * 1024 * 1024 {
                self.copied_bytes = total;
                cache.insert(key, value.clone());
            }
        }
        Ok(value)
    }

    fn pure_block(&mut self, depth: usize, frame: &mut Frame) -> Result<Flow, Error> {
        let mut locals = Locals::new();
        let flow = loop {
            self.skip()?;
            if self.remaining().is_empty() { break Flow::Next; }
            let step = self.pure_statement(depth, true, &mut locals, frame)?;
            if !matches!(step, Flow::Next) { break step; }
        };
        let scope = self.binding.as_mut().unwrap();
        for Local { name, old, shadowed, was_array } in locals {
            if was_array { frame.arrays.insert(name.clone()); } else { frame.arrays.remove(&name); }
            if !shadowed { frame.lexical.remove(&name); }
            if let Some(value) = old { scope.insert(name, value); }
            else { scope.remove(&name); }
        }
        Ok(flow)
    }

    fn pure_statement(&mut self, depth: usize, active: bool, locals: &mut Locals, frame: &mut Frame) -> Result<Flow, Error> {
        if depth >= 64 { return Err(self.error("helper statement nesting limit exceeded")); }
        if self.eat(";")? { return Ok(Flow::Next); }
        if self.eat("{")? {
            let start = self.pos;
            function_decls::scan(self, Some('}'))?;
            if !active { return Ok(Flow::Next); }
            // Keep the original prefix for line numbers and let ASI see the end
            // of the block even when scanning a skipped single statement.
            let end = self.pos;
            let source = self.source;
            self.source = &source[..end - 1];
            self.pos = start;
            let result = self.pure_block(depth + 1, frame);
            self.source = source;
            self.pos = end;
            return result;
        }
        let start = self.pos;
        if self.remaining().starts_with("if") && self.ident()? == "if" {
            self.expect("(")?;
            let selected = if active {
                let condition = self.pure_condition(depth + 1)?;
                self.expect(")")?;
                condition.truthy()
            } else {
                function_decls::scan(self, Some(')'))?;
                false
            };
            let result = self.pure_statement(depth + 1, selected, locals, frame)?;
            if !matches!(result, Flow::Next) { return Ok(result); }
            let end = self.pos;
            if self.ident().is_ok_and(|word| word == "else") {
                return self.pure_statement(depth + 1, active && !selected, locals, frame);
            }
            self.pos = end;
            return Ok(Flow::Next);
        }
        self.pos = start;
        if self.remaining().starts_with("for") && self.ident()? == "for" {
            return self.pure_for(depth, active, locals, frame);
        }
        self.pos = start;
        if !active {
            function_decls::scan(self, None)?;
            self.eat(";")?;
            return Ok(Flow::Next);
        }
        let word = self.ident()?;
        match word.as_str() {
            "continue" if !frame.loops.is_empty() => {
                self.statement_end()?;
                Ok(Flow::Continue)
            }
            "throw" => self.pure_throw(depth),
            "return" => {
                if self.skip_has_newline()? || self.remaining().is_empty() || self.remaining().starts_with([';', '}']) {
                    return Ok(Flow::Return(Element::Undefined));
                }
                let value = self.pure_value(depth + 1)?;
                self.statement_end()?;
                Ok(Flow::Return(value))
            }
            "var" | "let" | "const" => {
                let name = self.ident()?;
                if reserved(&name) || frame.loops.iter().any(|(i, list)| i == &name || list == &name)
                    || locals.iter().any(|local| local.name == name)
                    || (word == "var" && frame.lexical.contains(&name)) {
                    return Err(self.error(format!("invalid helper local {name}")));
                }
                let before = self.pos;
                let mut literal = false;
                let mut array = false;
                let value = if self.eat("=")? {
                    self.skip()?;
                    literal = self.remaining().starts_with('{');
                    let start = self.pos;
                    array = self.eat("[")? && self.eat("]")?;
                    let end = self.pos;
                    self.pos = start;
                    let value = self.pure_value(depth + 1)?;
                    array &= self.pos == end;
                    Some(value)
                } else {
                    self.pos = before;
                    if word == "const" { return Err(self.error("missing const initializer")); }
                    None
                };
                self.statement_end()?;
                let scope = self.binding.as_mut().unwrap();
                if word == "var" && value.is_none() {
                    scope.entry(name).or_insert(Element::Undefined);
                } else {
                    let old = scope.insert(name.clone(), value.unwrap_or(Element::Undefined));
                    if word != "var" {
                        let shadowed = !frame.lexical.insert(name.clone());
                        let was_array = frame.arrays.remove(&name);
                        if array { frame.arrays.insert(name.clone()); }
                        locals.push(Local { name, old, shadowed, was_array });
                    } else if literal {
                        frame.objects.insert(name);
                    } else {
                        frame.objects.remove(&name);
                    }
                }
                Ok(Flow::Next)
            }
            _ => self.pure_update(&word, depth, frame),
        }
    }
}
