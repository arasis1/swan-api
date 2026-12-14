//! Top-level recipe declarations share the server environment but acquire
//! their event and row bindings only at the call site.
use super::{Arrays, Cursor, Error, Output, arrays::Element, listeners::Function};
use std::sync::Arc;

#[path = "shared/indexed.rs"]
mod indexed;
#[path = "shared/expr.rs"]
mod expr;
#[path = "shared/pure.rs"]
mod pure;
#[path = "shared/builder.rs"]
mod builder;

impl Cursor<'_> {
    pub(super) fn shared_function(&self, name: &str) -> Option<Arc<Function>> {
        match self.globals.get(name) {
            Some(Element::Expression(f)) => Some(f.clone()),
            _ => None,
        }
    }

    pub(super) fn shared_call(&mut self, name: &str, receiver: &str, out: &mut Output) -> Result<(), Error> {
        let call_site = self.line();
        let f = self.shared_function(name).ok_or_else(|| self.error("missing recipe helper"))?;
        let Some((event, params)) = f.parameters.split_first() else {
            return Err(self.error("expected a recipe event parameter"));
        };
        self.expect("(")?;
        let first = self.pos;
        let mut aliases = std::collections::HashMap::new();
        if self.ident()? != receiver || self.remaining().trim_start().starts_with('.') {
            self.pos = first;
            let target = self.method_reference(receiver)?
                .ok_or_else(|| self.error("expected current recipe event or recipe function"))?;
            aliases.insert(event.clone(), target);
        }
        let mut args = Vec::new();
        while self.eat(",")? {
            if self.remaining().trim_start().starts_with(')') { break; }
            if args.len() == params.len() { return Err(self.error("too many recipe arguments")); }
            if let Some(target) = self.method_reference(receiver)? {
                aliases.insert(params[args.len()].clone(), target);
                args.push(Element::Undefined);
                continue;
            }
            let arg = if let Some(stack) = self.stack_expression()? {
                Element::ItemStack(stack)
            } else {
                self.static_element(false, 0)?
            };
            args.push(self.split_value(arg)?);
        }
        // Missing JS arguments are undefined. They may be tested by the
        // helper but cannot pass into a recipe as a literal.
        args.resize(params.len(), Element::Undefined);
        if f.parameters.iter().any(|p| self.globals.contains_key(p)) {
            return Err(self.error(format!("invalid arguments or shadowed parameter in {name}")));
        }
        self.expect(")")?;
        self.statement_end()?;
        let mut body = Cursor::new(&f.body);
        body.globals = std::mem::take(&mut self.globals);
        body.binding = Some(params.iter().cloned().zip(args).filter(|(p,_)| !aliases.contains_key(p)).collect());
        body.aliases = aliases;
        body.copied_bytes = self.copied_bytes;
        body.pure_cache = self.pure_cache.clone();
        let result = body.shared_body(event, out);
        self.globals = body.globals;
        self.copied_bytes = body.copied_bytes;
        result.map_err(|err| Error {
            line: call_site,
            message: format!("{name}:{}: {}", f.first_line + err.line - 1, err.message),
        })
    }

    fn shared_body(&mut self, event: &str, out: &mut Output) -> Result<(), Error> {
        let before = out.calls.len();
        let mut objects = std::collections::HashSet::new();
        loop {
            self.skip()?;
            if self.remaining().is_empty() { break; }
            if self.indexed_statements(event, out)? { continue; }
            let line = self.line();
            let word = self.ident()?;
            if word == event || self.aliases.contains_key(&word) {
                self.recipe_call(line, &word, &Arrays::new(), out)?;
            } else if word == "if" && let Some(skip) = self.listed(&Arrays::new())? {
                self.parts(&["{", "return"])?;
                self.statement_end()?;
                self.expect("}")?;
                if skip { return Ok(()); }
            } else if word == "if" && self.flag_assignment(&objects)? {
                continue;
            } else if word == "if" && self.object_branch(event, &Arrays::new(), out)? {
                continue;
            } else if matches!(word.as_str(), "let" | "const") && self.eat("[")? {
                self.stack_tuple(event)?;
            } else if word == "const" && self.guarded_output(event, out)? {
                return Ok(());
            } else if matches!(word.as_str(), "let" | "const" | "var") {
                let local = self.local_name(event, &Arrays::new())?;
                if self.binding.as_ref().unwrap().contains_key(&local) {
                    return Err(self.error("duplicate recipe helper binding"));
                }
                if word == "let" && !self.remaining().trim_start().starts_with('=') {
                    self.statement_end()?;
                    if self.eat("let")? {
                        self.pair_choice(&local, event)?;
                    } else {
                        self.input_choice(&local)?;
                    }
                    continue;
                }
                self.expect("=")?;
                self.skip()?;
                if let Some(target) = self.method_reference(event)? {
                    self.statement_end()?;
                    self.aliases.insert(local, target);
                    continue;
                }
                if let Some(stack) = self.stack_expression()? {
                    self.statement_end()?;
                    self.binding.as_mut().unwrap().insert(local, Element::ItemStack(stack));
                    continue;
                }
                if self.remaining().starts_with(['{', '[']) {
                    let value = self.static_element(false, 0)?;
                    self.statement_end()?;
                    objects.insert(local.clone());
                    self.binding.as_mut().unwrap().insert(local, value);
                    continue;
                }
                let source = self.ident()?;
                let value = if source == "typeof" {
                    self.stack_choice()?
                } else if self.shared_function(&source).is_some() {
                    self.tag_choice(&source)?
                } else {
                    self.map_output_rows(&source)?
                };
                self.statement_end()?;
                self.binding.as_mut().unwrap().insert(local, value);
            } else {
                if matches!(self.binding.as_ref().unwrap().get(&word), Some(Element::Array(_))) {
                    self.project_outputs(&word, event, &objects)?;
                } else {
                    self.record_unique(&word)?;
                }
            }
        }
        if out.calls.len() == before { return Err(self.error("empty shared recipe helper")); }
        Ok(())
    }

    // Parse the helper's local predicate before resolving a global function
    // of the same name. This recognizes only a literal hash or a global tag
    // prefix, then validates both output arms, including the warning/return.
    fn guarded_output(&mut self, event: &str, out: &mut Output) -> Result<bool, Error> {
        let start = self.pos;
        let flag = self.ident()?;
        self.expect("=")?;
        let Ok(item) = self.ident() else { self.pos = start; return Ok(false); };
        if !self.eat(".")? || !self.eat("startsWith")? {
            self.pos = start;
            return Ok(false);
        }
        let locals = self.binding.as_ref().unwrap();
        if super::reserved(&flag) || flag == event || locals.contains_key(&flag)
            || matches!(flag.as_str(), "Item" | "Ingredient" | "console" | "global" | "let" | "arguments")
            || ["Item","Ingredient","console","global"].iter().any(|&n| n == event || locals.contains_key(n) || self.globals.contains_key(n)) {
            return Err(self.error("shadowed output predicate"));
        }
        let Some(Element::Text(id)) = locals.get(&item).cloned() else {
            return Err(self.error("expected output ID"));
        };
        self.expect("(")?;
        if self.string()? != "#" { return Err(self.error("expected tag marker")); }
        self.parts(&[")", "||", &item, ".", "startsWith", "("])?;
        let prefix = self.string()?;
        if !prefix.ends_with(':') || prefix == ":" { return Err(self.error("expected tag namespace prefix")); }
        self.expect(")")?;
        self.statement_end()?;
        self.expect("const")?;
        let tag = self.local_name(event, &Arrays::new())?;
        self.parts(&["=", &item, ".", "startsWith", "("])?;
        if self.string()? != "#" { return Err(self.error("mismatched tag marker")); }
        self.parts(&[")", "?", &item, ".", "slice", "(", "1", ")", ":", &item])?;
        self.statement_end()?;
        self.expect("let")?;
        let result = self.local_name(event, &Arrays::new())?;
        for name in [&tag, &result] {
            if name == &flag || tag == result || self.binding.as_ref().unwrap().contains_key(name)
                || matches!(name.as_str(), "Ingredient" | "console" | "global") {
                return Err(self.error("conflicting guarded output binding"));
            }
        }
        self.statement_end()?;
        let is_tag = id.starts_with('#') || id.starts_with(&prefix);
        let tag_id = id.strip_prefix('#').unwrap_or(&id);
        self.binding.as_mut().unwrap().insert(tag.clone(), Element::Text(tag_id.into()));
        self.parts(&["if", "(", &flag, ")", "{", "if", "(", "Ingredient", ".", "of", "("])?;
        if self.string()? != format!("#{tag_id}") { return Err(self.error("mismatched output tag lookup")); }
        self.parts(&[")", ".", "stacks", ".", "empty", ")"])?;
        let tag_result = self.guarded_arm(&result)?;
        self.parts(&["else", "{", "if", "(", "Item", ".", "of", "(", &item, ")", ".", "isEmpty", "(", ")", ")"])?;
        let item_result = self.guarded_arm(&result)?;
        let (value, warning) = if is_tag { tag_result } else { item_result };
        self.binding.as_mut().unwrap().insert(result, value);
        let line = self.line();
        if self.ident()? != event { return Err(self.error("expected guarded recipe event")); }
        let mut single = Output::default();
        self.recipe_call(line, event, &Arrays::new(), &mut single)?;
        self.skip()?;
        let Some(super::Call::Add(recipe)) = single.calls.pop() else { return Err(self.error("expected explicit guarded recipe")); };
        if !self.remaining().is_empty() { return Err(self.error("unexpected statement after guarded recipe")); }
        let key = if is_tag { tag_id } else { &id };
        let key = if key.contains(':') { key.to_owned() } else { format!("minecraft:{key}") };
        if !super::resource_id(&key) { return Err(self.error("invalid guarded output ID")); }
        out.account(self, single.bytes + key.len() + warning.len())?;
        out.calls.push(super::Call::Guarded(crate::recipes::GuardedRecipe { recipe, key, is_tag, warning }));
        Ok(true)
    }

    fn guarded_arm(&mut self, result: &str) -> Result<(Element, String), Error> {
        self.parts(&["{", "console", ".", "warn", "("])?;
        let warning = self.string()?;
        self.expect(")")?;
        self.statement_end()?;
        self.expect("return")?;
        self.statement_end()?;
        self.parts(&["}", result, "="])?;
        let value = self.static_element(false, 0)?;
        self.statement_end()?;
        self.expect("}")?;
        Ok((value, warning))
    }

    // Both projections have two independent tests. A first row with a chance
    // can update a single primary object AND append a secondary output.
    fn project_outputs(&mut self, source: &str, event: &str, locals: &std::collections::HashSet<String>) -> Result<(), Error> {
        self.parts(&[".", "forEach", "(", "function", "("])?;
        let row = self.local_name(event, &Arrays::new())?;
        let index = if self.eat(",")? { Some(self.local_name(event, &Arrays::new())?) } else { None };
        let scope = self.binding.as_ref().unwrap();
        if scope.contains_key(&row) || row == "undefined" || scope.contains_key("undefined")
            || index.as_ref().is_some_and(|i| i == &row || i == "undefined" || scope.contains_key(i)) {
            return Err(self.error("conflicting output callback binding"));
        }
        self.parts(&[")", "{", "if", "(", "!", &row, "||", "!", &row, "[", "0", "]", ")", "return"])?;
        self.statement_end()?;
        self.parts(&["if", "("])?;
        if let Some(i) = &index { self.parts(&[i, "===", "0", "||"])?; }
        self.parts(&[&row, ".", "length", "<", "3", "||", &row, "[", "2", "]", "===", "undefined", ")", "{"])?;
        let single = index.is_some();
        let item = if single {
            let target = self.ident()?;
            self.parts(&[".", "id", "=", &row, "[", "0", "]"])?;
            target
        } else {
            self.expect("var")?;
            let name = self.local_name(&row, &Arrays::new())?;
            if self.binding.as_ref().unwrap().contains_key(&name) || name == "undefined" { return Err(self.error("shadowed output")); }
            self.parts(&["=", "{", "basePredicate", ":", "{", "item", ":", &row, "[", "0", "]", "}", "}"])?;
            name
        };
        self.statement_end()?;
        self.parts(&["if", "(", &row, "[", "1", "]", "!==", "undefined", ")", &item, ".", "count", "=", &row, "[", "1", "]"])?;
        self.statement_end()?;
        let primary = if single { item } else {
            let dest = self.ident()?;
            self.parts(&[".", "push", "(", &item, ")"])?;
            self.statement_end()?;
            dest
        };
        self.parts(&["}", "if", "(", &row, ".", "length", ">", "2", "&&", &row, "[", "2", "]", "!==", "undefined", ")", "{"])?;
        let secondary = self.ident()?;
        self.parts(&[".", "push", "(", "{", "chance", ":", &row, "[", "2", "]", ",",
            "output", ":", "{", "item", ":", &row, "[", "0", "]", "}", "}", ")"])?;
        self.statement_end()?;
        self.parts(&["}", "}", ")"])?;
        self.statement_end()?;
        let scope = self.binding.as_ref().unwrap();
        let empty = |name: &str| matches!(scope.get(name), Some(Element::Array(v)) if v.is_empty());
        if primary == secondary || source == primary || source == secondary
            || !locals.contains(&primary) || !locals.contains(&secondary) || !empty(&secondary)
            || !(if single { matches!(scope.get(&primary), Some(Element::Object(v)) if v.is_empty()) } else { empty(&primary) }) {
            return Err(self.error("expected distinct empty local output containers"));
        }

        let Some(Element::Array(rows)) = scope.get(source) else { return Err(self.error("expected output rows")); };
        let mut results = Vec::new();
        let mut extras = Vec::new();
        let mut id = None;
        let mut count = None;
        for (i, entry) in rows.iter().enumerate() {
            if !entry.truthy() { continue; }
            let Element::Array(fields) = entry else { return Err(self.error("expected output tuple")); };
            let Some(value) = fields.first().filter(|v| v.truthy()) else { continue; };
            let chance = fields.get(2).filter(|v| !matches!(v, Element::Undefined));
            let amount = fields.get(1).filter(|v| !matches!(v, Element::Undefined));
            let stack = || Element::Object(vec![("item".into(), value.clone())]);
            if single && (i == 0 || chance.is_none()) {
                id = Some(value);
                // The same object survives subsequent writes without a count.
                if amount.is_some() { count = amount; }
            } else if !single && chance.is_none() {
                let mut fields = vec![("basePredicate".into(), stack())];
                if let Some(n) = amount { fields.push(("count".into(), n.clone())); }
                results.push(Element::Object(fields));
            }
            if let Some(p) = chance {
                extras.push(Element::Object(vec![("chance".into(), p.clone()), ("output".into(), stack())]));
            }
        }
        let main = if single {
            let mut fields = Vec::new();
            if let Some(value) = id { fields.push(("id".into(), value.clone())); }
            if let Some(n) = count { fields.push(("count".into(), n.clone())); }
            Element::Object(fields)
        } else { Element::Array(results) };
        let scope = self.binding.as_mut().unwrap();
        scope.insert(primary, main);
        scope.insert(secondary, Element::Array(extras));
        Ok(())
    }

    // Mutate only an object created in this helper invocation. In particular,
    // an omitted flag must not behave like an explicitly disabled option.
    fn flag_assignment(&mut self, objects: &std::collections::HashSet<String>) -> Result<bool, Error> {
        let start = self.pos;
        self.expect("(")?;
        let key = self.ident()?;
        let value = match self.binding.as_ref().and_then(|s| s.get(&key)) {
            Some(Element::Bool(v)) => Some(*v),
            Some(Element::Undefined | Element::Null) => None,
            _ => { self.pos = start; return Ok(false); }
        };
        self.expect("===")?;
        let expected = match self.ident()?.as_str() {
            "false" => false,
            "true" => true,
            _ => return Err(self.error("expected boolean comparison")),
        };
        self.parts(&[")", "{"])?;
        let target = self.ident()?;
        if !objects.contains(&target) { return Err(self.error("expected helper-local object")); }
        self.expect(".")?;
        let field = self.ident()?;
        if field == "__proto__" { return Err(self.error("invalid recipe field")); }
        self.expect("=")?;
        let item = self.static_element(false, 0)?;
        self.statement_end()?;
        self.expect("}")?;
        if value == Some(expected) {
            let Some(Element::Object(entries)) = self.binding.as_mut().unwrap().get_mut(&target)
                else { return Err(self.error("invalid recipe object")); };
            if let Some((_, old)) = entries.iter_mut().find(|(k,_)| k == &field) { *old = item; }
            else { entries.push((field, item)); }
        }
        Ok(true)
    }

    // Two uninitialized locals assigned together by a typeof branch.
    // A missing tuple amount is not the default for the string overload.
    fn pair_choice(&mut self, id: &str, event: &str) -> Result<(), Error> {
        let amount = self.local_name(event, &Arrays::new())?;
        if amount == id || self.binding.as_ref().unwrap().contains_key(&amount) {
            return Err(self.error("conflicting pair binding"));
        }
        self.statement_end()?;
        self.parts(&["if", "(", "typeof"])?;
        let source = self.ident()?;
        self.expect("===")?;
        if self.string()? != "string" { return Err(self.error("expected typeof string")); }
        self.parts(&[")", "{", id, "=", &source])?;
        self.statement_end()?;
        self.parts(&[&amount, "="])?;
        let default = self.static_element(false, 0)?;
        self.statement_end()?;
        self.parts(&["}", "else", "{", id, "=", &source, "[", "0", "]"])?;
        self.statement_end()?;
        self.parts(&[&amount, "=", &source, "[", "1", "]"])?;
        self.statement_end()?;
        self.expect("}")?;
        let (value, count) = match self.binding.as_ref().unwrap().get(&source) {
            Some(Element::Text(value)) => (value.clone(), default),
            Some(Element::Array(row)) => {
                let [Element::Text(value), count, ..] = row.as_slice() else {
                    return Err(self.error("expected a complete output pair"));
                };
                (value.clone(), count.clone())
            }
            _ => return Err(self.error("expected a string or output pair")),
        };
        let scope = self.binding.as_mut().unwrap();
        scope.insert(id.to_owned(), Element::Text(value));
        scope.insert(amount, count);
        Ok(())
    }

    fn input_choice(&mut self, target: &str) -> Result<(), Error> {
        if target == "Array" || self.binding.as_ref().unwrap().contains_key("Array") || self.globals.contains_key("Array") {
            return Err(self.error("shadowed Array"));
        }
        self.parts(&["if", "(", "Array", ".", "isArray", "("])?;
        let source = self.ident()?;
        self.parts(&[")", ")", "{", target, "=", "{", "basePredicate", ":", "{", "tag", ":", &source, "[", "0", "]", "}", ",",
            "count", ":", &source, "[", "1", "]", "??"])?;
        let fallback = self.static_element(false, 0)?;
        self.eat(",")?;
        self.expect("}")?;
        self.statement_end()?;
        self.parts(&["}", "else", "{", target, "=", "{", "tag", ":", &source])?;
        self.eat(",")?;
        self.expect("}")?;
        self.statement_end()?;
        self.expect("}")?;
        let tag = |v: &Element| Element::Object(vec![("tag".into(), v.clone())]);
        let input = match self.binding.as_ref().unwrap().get(&source) {
            Some(t @ Element::Text(_)) => tag(t),
            Some(Element::Array(row)) => {
                let Some(t @ Element::Text(_)) = row.first() else { return Err(self.error("expected tuple tag")); };
                let count = match row.get(1) {
                    None | Some(Element::Null | Element::Undefined) => fallback,
                    Some(n) => n.clone(),
                };
                Element::Object(vec![("basePredicate".into(), tag(t)), ("count".into(), count)])
            }
            _ => return Err(self.error("expected tag or counted tag")),
        };
        self.binding.as_mut().unwrap().insert(target.to_owned(), input);
        Ok(())
    }

    fn stack_tuple(&mut self, event: &str) -> Result<(), Error> {
        let id = self.local_name(event, &Arrays::new())?;
        self.expect(",")?;
        let count = self.local_name(event, &Arrays::new())?;
        let scope = self.binding.as_ref().unwrap();
        if id == count || scope.contains_key(&id) || scope.contains_key(&count) || scope.contains_key("Array") {
            return Err(self.error("conflicting stack tuple binding"));
        }
        self.parts(&["]", "="])?;
        let name = self.ident()?;
        if name != "Array" {
            self.statement_end()?;
            let Some(Element::Array(values)) = self.binding.as_ref().unwrap().get(&name) else {
                return Err(self.error("expected output tuple"));
            };
            let Some(Element::Text(value)) = values.first() else { return Err(self.error("expected output item")); };
            let item = Element::Text(value.clone());
            let amount = values.get(1).cloned().unwrap_or(Element::Undefined);
            let scope = self.binding.as_mut().unwrap();
            scope.insert(id, item);
            scope.insert(count, amount);
            return Ok(());
        }
        self.parts(&[".", "isArray", "("])?;
        let source = self.ident()?;
        self.parts(&[")", "?", "[", &source, "[", "0", "]", ",", &source, "[", "1", "]", "??"])?;
        let missing = self.static_element(false, 0)?;
        self.parts(&["]", ":", "[", &source, ","])?;
        let plain = self.static_element(false, 0)?;
        self.expect("]")?;
        self.statement_end()?;
        let (item, amount) = match self.binding.as_ref().and_then(|b| b.get(&source)) {
            Some(Element::Text(s)) => (s.clone(), plain),
            Some(Element::Array(row)) => {
                let Some(Element::Text(s)) = row.first() else { return Err(self.error("expected tuple item")); };
                let amount = match row.get(1) {
                    None | Some(Element::Null | Element::Undefined) => missing,
                    Some(Element::Integer(n)) => Element::Integer(*n),
                    _ => return Err(self.error("expected tuple count")),
                };
                (s.clone(), amount)
            }
            _ => return Err(self.error("expected string or tuple")),
        };
        if !matches!(amount, Element::Integer(_)) { return Err(self.error("expected integer tuple default")); }
        let scope = self.binding.as_mut().unwrap();
        scope.insert(id, Element::Text(item));
        scope.insert(count, amount);
        Ok(())
    }

    fn unary(&mut self, name: &str) -> Result<(Arc<Function>, String), Error> {
        let f = self.shared_function(name).ok_or_else(|| self.error(format!("unresolved helper {name}")))?;
        if f.parameters.len() != 1 { return Err(self.error("expected unary helper")); }
        self.expect("(")?;
        let value = self.string_value()?;
        self.expect(")")?;
        Ok((f, value))
    }

    // Validate the called declaration as well as the call. A warning on a
    // repeated key does not push another entry or interrupt the caller.
    fn record_unique(&mut self, name: &str) -> Result<(), Error> {
        let (f, value) = self.unary(name)?;
        self.statement_end()?;
        let arg = &f.parameters[0];
        let mut c = Cursor::new(&f.body);
        c.parts(&["if", "("])?;
        let list = c.ident()?;
        c.parts(&[".", "includes", "(", arg, ")", ")", "{", "console", ".", "warn", "("])?;
        c.binding = Some([(arg.clone(), Element::Text(value.clone()))].into());
        let message = c.string()?;
        c.expect(")")?;
        c.statement_end()?;
        c.parts(&["}", "else", "{", &list, ".", "push", "(", arg, ")"])?;
        c.statement_end()?;
        c.expect("}")?;
        c.skip()?;
        if !c.remaining().is_empty() || list == *arg { return Err(self.error("unsupported ID check")); }
        let Some(Element::Array(values)) = Arc::make_mut(&mut self.globals).get_mut(&list) else {
            return Err(self.error(format!("expected shared array {list}")));
        };
        if values.iter().any(|v| matches!(v, Element::Text(id) if id == &value)) {
            eprintln!("[KubeJS] WARN {message}");
        } else {
            values.push(Element::Text(value));
        }
        Ok(())
    }

    fn tag_choice(&mut self, name: &str) -> Result<Element, Error> {
        let (f, value) = self.unary(name)?;
        let mut c = Cursor::new(&f.body);
        if c.ident()? != "return" || c.skip_has_newline()? {
            return Err(self.error("expected tag predicate return value"));
        }
        c.parts(&["global", "."])?;
        let list = c.ident()?;
        c.parts(&[".", "some", "("])?;
        let prefix = c.callback_receiver()?;
        if prefix == f.parameters[0] { return Err(self.error("shadowed prefix argument")); }
        c.parts(&[&f.parameters[0], ".", "startsWith", "(", &format!("`${{{prefix}}}:`"), ")", ")"])?;
        c.statement_end()?;
        if !c.remaining().is_empty() { return Err(self.error("unsupported tag predicate")); }
        let Some(Element::Array(prefixes)) = self.globals.get(&list) else {
            return Err(self.error(format!("unresolved global.{list}")));
        };
        let mut matched = false;
        for item in prefixes {
            let Element::Text(ns) = item else { return Err(self.error("invalid tag prefix")); };
            matched |= value.strip_prefix(ns).is_some_and(|rest| rest.starts_with(':'));
        }
        self.expect("?")?;
        let yes = self.static_element(false, 0)?;
        self.expect(":")?;
        let no = self.static_element(false, 0)?;
        Ok(if matched { yes } else { no })
    }

    // Destructured map with guarded field assignments. Omitted values are
    // undefined, whereas explicit null, zero and false remain present.
    pub(in crate::recipes) fn map_output_rows(&mut self, source: &str) -> Result<Element, Error> {
        let Some(Element::Array(rows)) = self.binding.as_mut().unwrap().remove(source) else {
            return Err(self.error(format!("expected row array {source}")));
        };
        self.expect(".")?;
        let filter = self.eat("filter")?;
        if filter { self.parts(&["(", "Boolean", ")", "."])?; }
        self.parts(&["map", "("])?;
        let start = self.pos;
        let function = self.eat("function")?;
        if !self.eat("(")? || !self.eat("[")? {
            self.pos = start;
            let result = self.counted_rows(&rows)?;
            self.binding.as_mut().unwrap().insert(source.to_owned(), Element::Array(rows));
            if filter { return Err(self.error("unexpected filter on counted output")); }
            return Ok(result);
        }
        let mut keys = Vec::new();
        while !self.eat("]")? {
            let key = self.local_name("", &Arrays::new())?;
            if keys.contains(&key) || key == "undefined" { return Err(self.error("invalid map parameter")); }
            keys.push(key);
            if !self.eat(",")? { self.expect("]")?; break; }
        }
        self.expect(")")?;
        if !function {
            if self.skip_has_newline()? { return Err(self.error("newline before map arrow")); }
            self.expect("=>")?;
        }
        let expression = !function && self.eat("(")?;
        self.expect("{")?;
        if rows.is_empty() { return Err(self.error("cannot verify empty map")); }
        let start = self.pos;
        let mut values = Vec::with_capacity(rows.len());
        let caller = self.binding.take();
        for row in &rows {
            if filter && !row.truthy() { continue; }
            self.pos = start;
            let Element::Array(fields) = row else { return Err(self.error("expected array for map destructuring")); };
            if expression {
                let mut result = Vec::new();
                let mut seen = std::collections::HashSet::new();
                while !self.eat("}")? {
                    let key = self.ident()?;
                    if key == "__proto__" || !seen.insert(key.clone()) {
                        return Err(self.error("invalid output projection key"));
                    }
                    self.expect(":")?;
                    let param = self.ident()?;
                    let i = keys.iter().position(|k| k == &param)
                        .ok_or_else(|| self.error("unbound map output"))?;
                    let mut value = fields.get(i).cloned().unwrap_or(Element::Undefined);
                    let nullish = self.eat("??")?;
                    if nullish || self.eat("||")? {
                        let default = self.number()?.parse::<i32>().map_err(|_| self.error("expected integer map default"))?;
                        if (nullish && matches!(value, Element::Null | Element::Undefined))
                            || (!nullish && !value.truthy()) {
                            value = Element::Integer(default.into());
                        }
                    }
                    if !matches!(value, Element::Undefined) { result.push((key, value)); }
                    if !self.eat(",")? { self.expect("}")?; break; }
                }
                self.expect(")")?;
                values.push(Element::Object(result));
                continue;
            }
            let data = fields.iter().cloned().chain(std::iter::repeat(Element::Undefined));
            self.binding = Some(keys.iter().cloned().zip(data).collect());
            if !matches!(self.ident()?.as_str(), "let" | "var" | "const") {
                return Err(self.error("expected mutable map local"));
            }
            let local = self.local_name("", &Arrays::new())?;
            if keys.contains(&local) { return Err(self.error("duplicate map local")); }
            self.expect("=")?;
            let init = self.pos;
            let mut value = if let Ok(name) = self.ident() && self.shared_function(&name).is_some() {
                self.tag_choice(&name)?
            } else {
                self.pos = init;
                self.static_element(false, 0)?
            };
            self.statement_end()?;
            while self.eat("if")? {
                self.expect("(")?;
                let key = self.ident()?;
                if !keys.contains(&key) { return Err(self.error("unbound map condition")); }
                self.parts(&["!==", "undefined", ")"])?;
                let block = self.eat("{")?;
                self.parts(&[&local, "."])?;
                let mut target = &mut value;
                loop {
                    let field = self.ident()?;
                    if field == "__proto__" { return Err(self.error("invalid map assignment")); }
                    let Element::Object(obj) = target else { return Err(self.error("expected map result object")); };
                    if self.eat(".")? {
                        target = &mut obj.iter_mut().find(|(k,_)| k == &field)
                            .ok_or_else(|| self.error("missing nested result object"))?.1;
                        continue;
                    }
                    self.expect("=")?;
                    if self.ident()? != key { return Err(self.error("map assignment must use guarded value")); }
                    if let Some(item) = self.binding.as_ref().unwrap().get(&key)
                        && !matches!(item, Element::Undefined) {
                        if obj.iter().any(|(k,_)| k == &field) { return Err(self.error("duplicate result field")); }
                        obj.push((field, item.clone()));
                    }
                    break;
                }
                self.statement_end()?;
                if block { self.expect("}")?; }
            }
            self.expect("return")?;
            if self.skip_has_newline()? || self.ident()? != local { return Err(self.error("unexpected map return")); }
            self.statement_end()?;
            self.expect("}")?;
            values.push(value);
        }
        self.binding = caller;
        self.binding.as_mut().unwrap().insert(source.to_owned(), Element::Array(rows));
        if values.is_empty() { return Err(self.error("cannot verify empty output projection")); }
        self.expect(")")?;
        Ok(Element::Array(values))
    }

    // A length test selects the count, even when the second slot is zero.
    // A third slot has no effect unless the original projection reads it.
    fn counted_rows(&mut self, rows: &[Element]) -> Result<Element, Error> {
        let row = self.callback_receiver()?;
        self.expect("{")?;
        if self.eat("return")? {
            if self.skip_has_newline()? { return Err(self.error("missing mapped ingredient")); }
            self.parts(&["{", "item", ":", &row])?;
            self.eat(",")?;
            self.expect("}")?;
            self.statement_end()?;
            self.parts(&["}", ")"])?;
            return Ok(Element::Array(rows.iter().map(|value|
                Element::Object(vec![("item".into(), value.clone())])).collect()));
        }
        self.expect("const")?;
        let id = self.local_name(&row, &Arrays::new())?;
        self.parts(&["=", &row, "[", "0", "]"])?;
        self.statement_end()?;
        self.expect("const")?;
        let count = self.local_name(&row, &Arrays::new())?;
        if count == id { return Err(self.error("duplicate output binding")); }
        self.parts(&["=", &row, ".", "length", ">", "1", "?", &row, "[", "1", "]", ":", "1"])?;
        self.statement_end()?;
        self.expect("return")?;
        if self.skip_has_newline()? { return Err(self.error("missing output object")); }
        self.parts(&["{", "id", ":", &id, ",", "count", ":", &count])?;
        self.eat(",")?;
        self.expect("}")?;
        self.statement_end()?;
        self.parts(&["}", ")"])?;
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            let Element::Array(fields) = row else { return Err(self.error("expected counted output row")); };
            let Some(item) = fields.first() else { return Err(self.error("missing mapped item")); };
            values.push(Element::Object(vec![
                ("id".into(), item.clone()),
                ("count".into(), fields.get(1).cloned().unwrap_or(Element::Integer(1))),
            ]));
        }
        Ok(Element::Array(values))
    }
}
