//! Recipe helpers can choose a constructor conditionally and keep mutating
//! that same builder through calls to other functions before the row ends.
use super::{Arrays, Cursor, Element, Error, Output};
use super::super::{BuilderStep, Call, function_decls, schema::Invocation};

#[path = "builder/guards.rs"]
mod guards;

struct Builder<'a> {
    receiver: &'a str,
    name: String,
    call: Option<Invocation>,
    loop_depth: usize,
    skip_row: bool,
    returned: bool,
    thrown: Option<Element>,
    mutable: std::collections::HashSet<String>,
}

impl Cursor<'_> {
    pub(super) fn builder_row(&mut self, event: &str, out: &mut Output) -> Result<(), Error> {
        let mut state = Builder { receiver: event, name: String::new(), call: None,
                                  loop_depth: 0, skip_row: false, returned: false, thrown: None,
                                  mutable: Default::default() };
        self.builder_block(&mut state, out, 0, false)?;
        if state.thrown.is_some() { return Err(self.error("uncaught recipe exception")); }
        let call = state.call.ok_or_else(|| self.error("missing recipe constructor in indexed row"))?;
        out.calls.push(Call::Schema(call));
        Ok(())
    }

    fn builder_block(&mut self, state: &mut Builder<'_>, out: &mut Output,
                     depth: usize, braced: bool) -> Result<(), Error> {
        loop {
            self.skip()?;
            if braced && self.eat("}")? { return Ok(()); }
            if !braced && self.remaining().is_empty() { return Ok(()); }
            if state.returned || state.skip_row || state.thrown.is_some() {
                if braced { function_decls::scan(self, Some('}'))?; } else { self.pos = self.source.len(); }
                return Ok(());
            }
            self.builder_statement(state, out, depth, true)?;
        }
    }

    fn builder_statement(&mut self, state: &mut Builder<'_>, out: &mut Output,
                         depth: usize, execute: bool) -> Result<(), Error> {
        if depth > 32 { return Err(self.error("nested builder statement limit")); }
        if self.eat("{")? {
            return if execute { self.builder_block(state, out, depth + 1, true) }
                else { function_decls::scan(self, Some('}')) };
        }
        let start = self.pos;
        let line = self.line();
        let word = self.ident()?;
        if word == "if" {
            self.expect("(")?;
            let selected = if execute {
                let value = self.builder_condition(state, out)?;
                self.expect(")")?;
                value
            } else {
                function_decls::scan(self, Some(')'))?;
                false
            };
            self.builder_statement(state, out, depth + 1, selected)?;
            let end = self.pos;
            if self.ident().is_ok_and(|k| k == "else") {
                self.builder_statement(state, out, depth + 1, execute && !selected && !state.skip_row)?;
            } else { self.pos = end; }
            return Ok(());
        }
        if word == "try" {
            self.expect("{")?;
            let body = self.pos;
            if execute {
                if let Err(error) = self.builder_block(state, out, depth + 1, true) {
                    // Only an explicit script throw crosses this boundary. The
                    // parser can be inside an expression, so skip from '{'.
                    let Some(reason) = self.thrown.take() else { return Err(error) };
                    state.thrown = Some(reason);
                    self.pos = body;
                    function_decls::scan(self, Some('}'))?;
                }
            } else { function_decls::scan(self, Some('}'))?; }
            self.parts(&["catch", "("])?;
            let key = self.ident()?;
            self.parts(&[")", "{"])?;
            if execute && let Some(reason) = state.thrown.take() {
                if key == state.name { return Err(self.error("catch parameter hides builder")); }
                let prev = self.binding.as_mut().unwrap().insert(key.clone(), reason);
                self.builder_block(state, out, depth + 1, true)?;
                let scope = self.binding.as_mut().unwrap();
                if let Some(v) = prev { scope.insert(key, v); } else { scope.remove(&key); }
            } else {
                function_decls::scan(self, Some('}'))?;
            }
            return Ok(());
        }
        if !execute {
            self.pos = start;
            function_decls::scan(self, None)?;
            self.eat(";")?;
            return Ok(());
        }
        match word.as_str() {
            "return" if state.receiver.is_empty() => {
                if self.skip_has_newline()? || self.eat(";")? || self.remaining().starts_with('}') {
                    state.returned = true;
                    return Ok(());
                }
                let pos = self.pos;
                if self.ident()? != state.name { return Err(self.error("expected a returned builder method")); }
                self.pos = pos;
                self.builder_statement(state, out, depth + 1, true)?;
                state.returned = true;
                Ok(())
            }
            "throw" => {
                if self.skip_has_newline()? { return Err(self.error("newline after throw")); }
                let pos = self.pos;
                let value = if self.ident().is_ok_and(|name| name == "new") {
                    self.parts(&["Error","("])?;
                    let Element::Text(message) = self.helper_expr()? else {
                        return Err(self.error("expected text for Error"));
                    };
                    self.expect(")")?;
                    Element::Text(format!("Error: {message}"))
                } else {
                    self.pos = pos;
                    self.helper_expr()?
                };
                state.thrown = Some(value);
                self.statement_end()
            }
            "for" => {
                state.loop_depth += 1;
                self.shared_indexed_loop(state.receiver, out, |body, out| {
                    state.skip_row = false;
                    body.builder_block(state, out, depth + 1, false)
                })?;
                state.skip_row = false;
                state.loop_depth -= 1;
                Ok(())
            }
            "continue" if state.loop_depth != 0 => {
                self.statement_end()?;
                state.skip_row = true;
                Ok(())
            }
            "var" | "let" | "const" => {
                // Function-local var may mask a shared function. Install the
                // hoisted undefined binding before resolving its initializer.
                let start = self.pos;
                let name = self.ident()?;
                let shadow = word == "var" && self.shared_function(&name).is_some()
                    && name != state.receiver && !self.aliases.contains_key(&name);
                if !shadow {
                    self.pos = start;
                    self.local_name(state.receiver, &Arrays::new())?;
                }
                if self.binding.as_ref().unwrap().contains_key(&name) || name == state.name {
                    return Err(self.error(format!("duplicate builder local {name}")));
                }
                if shadow { self.binding.as_mut().unwrap().insert(name.clone(), Element::Undefined); }
                if self.eat("=")? {
                    let value = self.helper_expr()?;
                    if word != "const" { state.mutable.insert(name.clone()); }
                    else { state.mutable.remove(&name); }
                    self.binding.as_mut().unwrap().insert(name, value);
                } else if word != "const" && state.name.is_empty() && !state.receiver.is_empty() {
                    state.name = name;
                } else {
                    return Err(self.error("uninitialized builder local"));
                }
                self.statement_end()
            }
            _ if word == state.name && self.eat("=")? => {
                if state.call.is_some() || state.receiver.is_empty() || self.ident()? != state.receiver {
                    return Err(self.error("expected a single recipe builder assignment"));
                }
                let (_, Some(schema)) = self.recipe_target(state.receiver)? else {
                    return Err(self.error("expected a recipe schema constructor"));
                };
                let (args, bytes) = self.schema_args(&schema, &Arrays::new())?;
                self.statement_end()?;
                out.account(self, schema.len() + bytes)?;
                state.call = Some(Invocation { schema, args, steps: vec![], line, id: None });
                Ok(())
            }
            _ if word == state.name => {
                self.builder_method(state, out, line, true)?;
                self.statement_end()
            }
            _ if self.binding.as_ref().unwrap().contains_key(&word) => {
                let writable = state.mutable.contains(&word);
                if writable && self.eat("++")? {
                    let Some(Element::Integer(n)) = self.binding.as_mut().unwrap().get_mut(&word) else {
                        return Err(self.error("expected integer increment"));
                    };
                    let Some(next) = n.checked_add(1).filter(|v| v.unsigned_abs() < 1u64 << 53) else {
                        return Err(self.error("unsafe builder integer"));
                    };
                    *n = next;
                } else if writable && self.eat("+=")? {
                    let Element::Text(suffix) = self.helper_expr()? else {
                        return Err(self.error("expected builder string suffix"));
                    };
                    let Some(Element::Text(text)) = self.binding.as_mut().unwrap().get_mut(&word) else {
                        return Err(self.error("expected builder string local"));
                    };
                    text.push_str(&suffix);
                } else if writable && !self.remaining().trim_start().starts_with("==") && self.eat("=")? {
                    let value = self.helper_expr()?;
                    self.binding.as_mut().unwrap().insert(word, value);
                } else if self.remaining().trim_start().starts_with(".push(") {
                    self.parts(&[".", "push", "("])?;
                    let value = self.helper_expr()?;
                    self.expect(")")?;
                    if let Some(Element::Array(list)) = self.binding.as_mut().unwrap().get_mut(&word) {
                        list.push(value);
                    } else { return Err(self.error("expected local array")); }
                } else {
                    self.pos = start;
                    let choose_first = self.helper_value(2, true, 0)?.truthy();
                    self.expect("?")?;
                    for select in [true,false] {
                        if !select { self.expect(":")?; }
                        self.skip()?;
                        let method_line = self.line();
                        if self.ident()? != state.name { return Err(self.error("expected builder in conditional")); }
                        self.builder_method(state, out, method_line, select == choose_first)?;
                    }
                }
                self.statement_end()
            }
            _ if self.shared_function(&word).is_some() && !self.binding.as_ref().unwrap().contains_key(&word)
                => self.builder_helper(&word, state, out, depth),
            _ => Err(self.error(format!("unsupported builder statement {word}"))),
        }
    }

    fn builder_method(&mut self, state: &mut Builder<'_>, out: &mut Output,
                      line: usize, active: bool) -> Result<(), Error> {
        self.expect(".")?;
        let method = self.ident()?;
        if !active {
            self.expect("(")?;
            return function_decls::scan(self, Some(')'));
        }
        let call = state.call.as_mut().ok_or_else(|| self.error("builder used before assignment"))?;
        if method == "id" {
            if call.id.is_some() { return Err(self.error("repeated builder id")); }
            call.id = Some(self.read_recipe_id(out)?);
        } else {
            let (args, bytes) = self.schema_args(&method, &Arrays::new())?;
            out.account(self, method.len() + bytes)?;
            call.steps.push(BuilderStep { method, args, line });
        }
        Ok(())
    }

    fn builder_helper(&mut self, name: &str, state: &mut Builder<'_>, out: &mut Output,
                      depth: usize) -> Result<(), Error> {
        let call_site = self.line();
        let f = self.shared_function(name).unwrap();
        let Some((target, params)) = f.parameters.split_first() else {
            // A disabled variadic logger still evaluates its arguments before
            // the function's first guard returns. Refuse a live body.
            self.expect("(")?;
            while !self.eat(")")? {
                self.helper_expr()?;
                if !self.eat(",")? { self.expect(")")?; break; }
            }
            self.statement_end()?;
            let mut body = Cursor::new(&f.body);
            body.globals = self.globals.clone();
            body.binding = Some(Default::default());
            body.parts(&["if", "("])?;
            let skip = body.helper_expr()?.truthy();
            body.expect(")")?;
            if !skip || body.ident()? != "return" {
                return Err(self.error(format!("unsupported active function {name}")));
            }
            body.statement_end()?;
            return Ok(());
        };
        self.expect("(")?;
        if self.ident()? != state.name || state.call.is_none() {
            return Err(self.error("expected current recipe builder"));
        }
        let mut locals = super::super::arrays::Bindings::new();
        for param in params {
            let arg = if self.eat(",")? { self.helper_expr()? } else { Element::Undefined };
            locals.insert(param.clone(), arg);
        }
        self.eat(",")?;
        self.expect(")")?;
        self.statement_end()?;
        let mut body = Cursor::new(&f.body);
        body.globals = self.globals.clone();
        body.binding = Some(locals);
        body.copied_bytes = self.copied_bytes;
        body.pure_cache = self.pure_cache.clone();
        let mut nested = Builder { receiver: "", name: target.clone(), call: state.call.take(),
                                   loop_depth: 0, skip_row: false, returned: false, thrown: None,
                                   mutable: Default::default() };
        if let Err(e) = body.builder_block(&mut nested, out, depth + 1, false) {
            let Some(reason) = body.thrown.take() else {
                return Err(Error { line: call_site,
                    message: format!("{name}:{}: {}", f.first_line + e.line - 1, e.message) });
            };
            nested.thrown = Some(reason);
        }
        self.copied_bytes = body.copied_bytes;
        state.call = nested.call;
        state.thrown = nested.thrown;
        Ok(())
    }
}
