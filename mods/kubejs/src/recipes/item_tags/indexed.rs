use super::{Cursor, Element, Error, Op, Registry, event};

impl Cursor<'_> {
    fn tag_local(&mut self, event: &str) -> Result<String, Error> {
        let name = self.ident()?;
        if name == event || event::reserved(&name) || self.globals.contains_key(&name)
            || self.binding.as_ref().is_some_and(|scope| scope.contains_key(&name)) {
            return Err(self.error(format!("conflicting tag local {name}")));
        }
        Ok(name)
    }

    // Only execute a bounded traversal of a fixed array. Bind the array itself
    // so the ordinary member reader handles both rows and parallel arrays.
    pub(super) fn indexed_tags(&mut self, event: &str, kind: Registry, ids: Option<&[String]>,
        out: &mut Vec<Op>, depth: usize) -> Result<(), Error> {
        if depth >= 4 { return Err(self.error("nested tag loop limit exceeded")); }
        self.expect("(")?;
        if !matches!(self.ident()?.as_str(), "var" | "let") {
            return Err(self.error("expected tag loop declaration"));
        }
        let index = self.tag_local(event)?;
        self.parts(&["=", "0", ";", &index, "<"])?;
        let array = self.ident()?;
        self.parts(&[".", "length", ";", &index, "++", ")", "{"])?;
        if !self.binding.as_ref().is_some_and(|scope| scope.contains_key(&array)) {
            let rows = self.copy_member(&array, 0)?;
            self.binding.get_or_insert_default().insert(array.clone(), rows);
        }
        let Some(Element::Array(rows)) = self.binding.as_ref().and_then(|scope| scope.get(&array)) else {
            return Err(self.error("expected tag array"));
        };
        let len = rows.len();
        if len == 0 { return crate::recipes::function_decls::scan(self, Some('}')); }
        let start = self.pos;
        for i in 0..len {
            self.copied_bytes = self.copied_bytes.saturating_add(size_of::<Element>());
            if self.copied_bytes > 16 * 1024 * 1024 { return Err(self.error("tag loop expansion limit exceeded")); }
            self.pos = start;
            self.binding.get_or_insert_default().insert(index.clone(), Element::Integer(i as i64));
            let mut locals = Vec::new();
            while !self.eat("}")? {
                let word = self.ident()?;
                if word == "for" {
                    self.indexed_tags(event, kind, ids, out, depth + 1)?;
                    continue;
                } else if matches!(word.as_str(), "var" | "let" | "const") {
                    let local = self.tag_local(event)?;
                    self.expect("=")?;
                    let source = self.ident()?;
                    let value = self.copy_member(&source, 0)?;
                    self.binding.get_or_insert_default().insert(local.clone(), value);
                    locals.push(local);
                } else if word == event {
                    self.tag_call(out, ids, kind, None)?;
                } else {
                    return Err(self.error(format!("unsupported indexed tag statement {word}")));
                }
                self.statement_end()?;
            }
            let scope = self.binding.as_mut().unwrap();
            for local in locals { scope.remove(&local); }
            scope.remove(&index);
        }
        Ok(())
    }

    // Validate the Java registry traversal before substituting registry IDs.
    // The helper name, parameter, local bindings and prefixes come from the script.
    pub(super) fn registry_selection(&mut self, event: &str, kind: Registry, ids: Option<&[String]>)
        -> Result<(), Error>
    {
        let local = self.tag_local(event)?;
        self.expect("=")?;
        let helper = self.ident()?;
        self.expect("(")?;
        let input = self.ident()?;
        self.expect(")")?;
        let prefixes = self.tag_array(&input, false)?;
        let Some(Element::Expression(function)) = self.globals.get(&helper) else {
            return Err(self.error(format!("expected registry function {helper}")));
        };
        let [param] = function.parameters.as_slice() else { return Err(self.error("expected one prefix array")); };
        let mut body = Cursor::new(&function.body);
        let field = body.namespace_filter(param).map_err(|mut e| {
            e.line += function.first_line - 1;
            e
        })?;
        let Registry::Named(key) = kind else { return Err(self.error("missing matching registry inventory")); };
        if key != format!("minecraft:{}", field.to_ascii_lowercase()) {
            return Err(self.error(format!("registry traversal {field} does not match {key}")));
        }
        let selected = ids.ok_or_else(|| self.error("registry traversal needs element IDs"))?.iter()
            .filter(|id| id.split_once(':').is_some_and(|(ns, _)| prefixes.iter().any(|p| ns.starts_with(p))))
            .cloned().map(Element::Text).collect();
        self.binding.get_or_insert_default().insert(local, Element::Array(selected));
        Ok(())
    }

    fn namespace_filter(&mut self, parameter: &str) -> Result<String, Error> {
        let mut names = std::collections::HashSet::from([parameter.to_owned(), "Java".into()]);
        let mut var = |c: &mut Self| -> Result<String, Error> {
            c.expect("var")?;
            let name = c.ident()?;
            if !names.insert(name.clone()) || event::reserved(&name) { return Err(c.error("invalid registry local")); }
            c.expect("=")?;
            Ok(name)
        };
        let registry = var(self)?;
        self.parts(&["Java", ".", "loadClass", "("])?;
        if self.string()? != "net.minecraft.core.registries.BuiltInRegistries" {
            return Err(self.error("expected BuiltInRegistries"));
        }
        self.parts(&[")", ";"])?;
        let result = var(self)?;
        self.parts(&["[", "]", ";"])?;
        let iter = var(self)?;
        self.parts(&[&registry, "."])?;
        let field = self.ident()?;
        if field != field.to_ascii_uppercase() { return Err(self.error("invalid registry field")); }
        self.parts(&[".", "keySet", "(", ")", ".", "iterator", "(", ")", ";",
            "while", "(", &iter, ".", "hasNext", "(", ")", ")", "{"])?;
        let entry = var(self)?;
        self.parts(&[&iter, ".", "next", "(", ")", ";"])?;
        let ns = var(self)?;
        self.parts(&[&entry, ".", "getNamespace", "(", ")", ";", "for", "("])?;
        let index = var(self)?;
        self.parts(&["0", ";", &index, "<", parameter, ".", "length", ";", &index, "++", ")", "{"])?;
        let prefix = var(self)?;
        self.parts(&[parameter, "[", &index, "]", ";", "if", "(", &ns, "!=", "null", "&&",
            &ns, ".", "startsWith", "(", &prefix, ")", ")", "{", &result, ".", "push", "(",
            &entry, ".", "toString", "(", ")", ")", ";", "break", ";", "}", "}", "}", "return", &result])?;
        self.statement_end()?;
        self.skip()?;
        if !self.remaining().is_empty() { return Err(self.error("unexpected registry traversal statement")); }
        Ok(field)
    }
}
