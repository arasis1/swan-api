use super::{Arrays, Cursor, Error, Output, arrays::Element, function_decls};

// The reload owner supplies the same inventory used by startup declarations.
const LOADED: &str = "\0Platform.isLoaded";

impl super::Globals {
    pub(crate) fn set_loaded_mods(&mut self, loaded: &std::collections::HashSet<String>) {
        // Keep this out of the arrays cloned for each recipe callback.
        let mut ids: Vec<_> = loaded.iter().cloned().map(|id| (id, Element::Bool(true))).collect();
        ids.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        std::sync::Arc::make_mut(&mut self.0).insert(LOADED.into(), Element::Object(ids));
    }
}

impl Cursor<'_> {
    pub(super) fn entries_body(&mut self, event: &str, out: &mut Output) -> Result<(), Error> {
        self.entries_block(event, out, 0)
    }

    fn entries_block(&mut self, event: &str, out: &mut Output, depth: usize) -> Result<(), Error> {
        if depth > 12 { return Err(self.error("recipe branch nesting limit exceeded")); }
        let mut locals = Vec::new();
        let result = (|| {
            while !self.eat("}")? {
                let word = self.ident()?;
                match word.as_str() {
                    "const" => {
                        let name = self.local_name(event, &Arrays::new())?;
                        if matches!(name.as_str(), "Platform" | "global")
                            || self.binding.as_ref().is_some_and(|b| b.contains_key(&name))
                        {
                            return Err(self.error(format!("conflicting entry binding {name}")));
                        }
                        self.expect("=")?;
                        let value = self.entry_value()?;
                        self.statement_end()?;
                        self.binding.get_or_insert_default().insert(name.clone(), value);
                        locals.push(name);
                    }
                    "if" => {
                        self.expect("(")?;
                        let selected = self.entry_condition(true, 0)?;
                        self.parts(&[")", "{"])?;
                        if selected {
                            self.entries_block(event, out, depth + 1)?;
                        } else {
                            function_decls::scan(self, Some('}'))?;
                        }
                    }
                    _ if !self.binding.as_ref().is_some_and(|b| b.contains_key(&word))
                        && self.shared_function(&word).is_some() => self.shared_call(&word, event, out)?,
                    _ => return Err(self.error(format!("unsupported entry statement {word}"))),
                }
            }
            Ok(())
        })();
        if let Some(scope) = &mut self.binding {
            for name in locals { scope.remove(&name); }
        }
        result
    }

    fn entry_value(&mut self) -> Result<Element, Error> {
        // The shared expression parser handles fields and lazy ternaries, but
        // treats the first '?' in a nullish default as a conditional operator.
        let start = self.pos;
        if let Ok(name) = self.ident() {
            let member = self.pos;
            if self.eat(".")? {
                let key = self.ident()?;
                if self.eat("??")? {
                    if matches!(self.field(&name, &key)?, None | Some(Element::Undefined | Element::Null)) {
                        return self.helper_expr();
                    }
                    let fallback = self.pos;
                    self.pos = member;
                    let value = self.copy_member(&name, 0)?;
                    self.pos = fallback;
                    if self.eat("[")? { function_decls::scan(self, Some(']'))?; }
                    else if self.eat("{")? { function_decls::scan(self, Some('}'))?; }
                    else { function_decls::scan(self, None)?; }
                    return Ok(value);
                }
            }
        }
        self.pos = start;
        self.helper_expr()
    }

    fn entry_condition(&mut self, active: bool, depth: usize) -> Result<bool, Error> {
        if depth >= 32 { return Err(self.error("entry condition nesting limit exceeded")); }
        let mut selected = false;
        loop {
            let mut term = active && !selected;
            loop {
                let value = if self.eat("(")? {
                    let inner = self.entry_condition(term, depth + 1)?;
                    self.expect(")")?;
                    inner
                } else {
                    self.entry_predicate(term)?
                };
                term &= value;
                if !self.eat("&&")? { break; }
            }
            selected |= term;
            if !self.eat("||")? { return Ok(selected); }
        }
    }

    pub(super) fn entry_predicate(&mut self, active: bool) -> Result<bool, Error> {
        let name = self.ident()?;
        if name == "global" {
            if active { return Ok(self.global_member(&name)?.truthy()); }
            self.expect(".")?;
            self.ident()?;
            return Ok(false);
        }
        let platform = name == "Platform";
        self.parts(&[".", if platform { "isLoaded" } else { "includes" }, "("])?;
        if !active {
            function_decls::scan(self, Some(')'))?;
            return Ok(false);
        }
        let needle = self.string_value()?;
        self.expect(")")?;
        if platform {
            if self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) || self.globals.contains_key(&name) {
                return Err(self.error("shadowed Platform"));
            }
            let Some(Element::Object(ids)) = self.globals.get(LOADED) else {
                return Err(self.error("missing Platform mod inventory"));
            };
            return Ok(ids.binary_search_by(|(id, _)| id.cmp(&needle)).is_ok());
        }
        match self.binding.as_ref().and_then(|b| b.get(&name)) {
            Some(Element::Array(items)) => Ok(items.iter().any(|v| matches!(v, Element::Text(s) if s == &needle))),
            Some(Element::Text(s)) => Ok(s.contains(&needle)),
            _ => Err(self.error(format!("expected array or string for {name}.includes"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_uses_reload_inventory_without_row_bindings() {
        let mut startup = super::super::Globals::default();
        startup.set_loaded_mods(&["present".into()].into());
        let mut c = Cursor::new(r#"Platform.isLoaded("present")) {
            if (Platform.isLoaded("absent")) { unavailable(e); }
        } Platform.isLoaded("present"))"#);
        c.globals = startup.0;
        assert!(c.entry_predicate(true).unwrap());
        c.parts(&[")", "{"]).unwrap();
        c.entries_body("e", &mut Output::default()).unwrap();
        assert!(c.entry_predicate(true).unwrap());
        assert_eq!(c.remaining(), ")");
        assert!(Cursor::new("Platform.isLoaded('x')").entry_predicate(true).is_err());
    }

    #[test]
    fn entry_branches_preserve_scope_and_cursor() {
        let mut c = Cursor::new(r#"prefix{
            const weight = row.weight;
            const dims = row.dims ?? ["x"];
            const extras = row.extras ?? [];
            const variants = row.variants ?? {};
            const block = variants.x ? variants.x : `t:${key}`;
            if (dims.includes("x") || missing.includes("y")) {
                const suffix = "first";
                emit(e, block, weight, `t:${suffix}`);
            }
            if ((dims.includes("y") && global.absent) || extras.includes("y")) {
                const suffix = "second";
                emit(e, block, weight, `t:${suffix}`);
            }
            if (dims.includes("x") && global.disabled || extras.includes("z")) {
                unavailable(e);
            }
        });tail"#);
        c.expect("prefix{").unwrap();
        let mut defs = Cursor::new(r#"function emit(event, item, n, id) {
            event.custom({type:"t:test", result:item, weight:n}).id(id);
        }"#);
        defs.server_declarations(None, None).unwrap();
        c.globals = defs.globals;
        std::sync::Arc::make_mut(&mut c.globals).insert("disabled".into(), Element::Bool(false));
        c.binding = Some([
            ("key".into(), Element::Text("sample".into())),
            ("row".into(), Element::Object(vec![
                ("weight".into(), Element::Integer(7)),
                ("dims".into(), Element::Null),
                ("extras".into(), Element::Array(vec![Element::Text("y".into())])),
            ])),
        ].into());
        let mut out = Output::default();
        c.entries_body("e", &mut out).unwrap();
        assert_eq!(c.remaining(), ");tail");
        assert_eq!(c.binding.unwrap().len(), 2);
        let ids: Vec<_> = out.calls.iter().map(|call| {
            let super::super::Call::Add(recipe) = call else { panic!("expected custom recipe") };
            let body: mod_api::serde_json::Value = mod_api::serde_json::from_str(&recipe.json).unwrap();
            assert_eq!(body["result"], "t:sample");
            assert_eq!(body["weight"], 7);
            recipe.id.as_str()
        }).collect();
        assert_eq!(ids, ["t:first", "t:second"]);
    }

    #[test]
    fn nullish_preserves_falsy_and_active_errors_restore_scope() {
        let mut c = Cursor::new("row.n ?? missing();");
        c.binding = Some([("row".into(), Element::Object(vec![("n".into(), Element::Integer(0))]))].into());
        assert!(matches!(c.entry_value().unwrap(), Element::Integer(0)));
        c.statement_end().unwrap();
        let mut c = Cursor::new("const a = ['x']; if (a.includes('x')) { const b = {}; unknown(e); } }");
        assert!(c.entries_body("e", &mut Output::default()).is_err());
        assert!(c.binding.unwrap().is_empty());
    }
}
