//! Startup data assembled by pack scripts before server listeners are registered.
use super::{Cursor, Error, Globals, arrays::Element, function_decls};
use std::{collections::HashSet, sync::Arc};

impl Globals {
    pub(crate) fn load_lists(&mut self, source: &str, loaded: &HashSet<String>) -> Result<(), Error> {
        let mut c = Cursor::new(source);
        c.globals = self.0.clone();
        let mut locals = Vec::new();
        c.list_statements(loaded, 0, &mut locals)?;
        for name in locals { Arc::make_mut(&mut c.globals).remove(&name); }
        self.0 = c.globals;
        Ok(())
    }
}

impl Cursor<'_> {
    fn list_statements(&mut self, loaded: &HashSet<String>, depth: u8, locals: &mut Vec<String>)
        -> Result<(), Error>
    {
        if depth > 8 { return Err(self.error("startup block nesting limit exceeded")); }
        loop {
            self.skip()?;
            if depth == 0 && self.remaining().is_empty() || depth > 0 && self.eat("}")? {
                return Ok(());
            }
            let start = self.pos;
            let word = self.ident()?;
            match word.as_str() {
                "if" => {
                    self.expect("(")?;
                    let invert = self.eat("!")?;
                    let enabled = if self.eat("Platform")? {
                        self.parts(&[".", "isLoaded", "("])?;
                        let id = self.string()?;
                        self.expect(")")?;
                        loaded.contains(&id)
                    } else {
                        let key = self.startup_key()?;
                        if self.eat("!==")? {
                            let other = self.string()?;
                            match self.globals.get(&key) {
                                Some(Element::Text(s)) => s != &other,
                                _ => return Err(self.error(format!("expected global string {key}"))),
                            }
                        } else {
                            match self.globals.get(&key) {
                                Some(Element::Bool(b)) => *b,
                                Some(Element::Array(_) | Element::Object(_)) => true,
                                _ => return Err(self.error(format!("unsupported startup condition {key}"))),
                            }
                        }
                    };
                    self.parts(&[")", "{"])?;
                    if enabled != invert { self.list_statements(loaded, depth + 1, locals)?; }
                    else { function_decls::scan(self, Some('}'))?; }
                }
                "Object" => self.assign_fields()?,
                "const" if depth == 0 => {
                    let key = self.local_name("", &Default::default())?;
                    self.expect("=")?;
                    let value = self.static_element(false, 0)?;
                    self.statement_end()?;
                    locals.push(key.clone());
                    Arc::make_mut(&mut self.globals).insert(key, value);
                }
                "global" => {
                    self.pos = start;
                    let key = self.startup_key()?;
                    if self.eat("=")? {
                        if locals.contains(&key) { return Err(self.error("shadowed startup local")); }
                        let value = self.list_initializer(&key, locals)?;
                        self.statement_end()?;
                        Arc::make_mut(&mut self.globals).insert(key, value);
                        continue;
                    }
                    self.expect(".")?;
                    if self.eat("push")? {
                        if self.eat(".")? {
                            self.parts(&["apply", "("])?;
                            if self.startup_key()? != key { return Err(self.error("mismatched push.apply target")); }
                            self.expect(",")?;
                            let Element::Array(values) = self.static_element(false, 0)? else {
                                return Err(self.error("expected push.apply array"));
                            };
                            self.expect(")")?;
                            self.statement_end()?;
                            self.extend_list(&key, values)?;
                        } else { self.push_arguments(&key)?; }
                    } else {
                        self.pos = start;
                        self.expect("global")?;
                        self.list_loop("global", loaded, depth, locals)?;
                    }
                }
                _ if self.object_binding(&word) => self.list_loop(&word, loaded, depth, locals)?,
                _ => return Err(self.error(format!("unsupported startup statement {word}"))),
            }
        }
    }

    fn list_loop(&mut self, name: &str, loaded: &HashSet<String>, depth: u8, locals: &mut Vec<String>)
        -> Result<(), Error>
    {
        self.member_loop("", &Default::default(), name, true, |c| c.list_statements(loaded, depth + 1, locals))
    }

    fn list_initializer(&mut self, key: &str, locals: &[String]) -> Result<Element, Error> {
        self.skip()?;
        let start = self.pos;
        if self.remaining().starts_with("global") && self.startup_key()? == key && self.eat("||")? {
            self.parts(&["[", "]"])?;
            return match self.globals.get(key) {
                Some(Element::Array(_)) => self.copy_member(key, 0),
                None | Some(Element::Null | Element::Bool(false)) => Ok(Element::Array(Vec::new())),
                _ => Err(self.error("unsupported array fallback")),
            };
        }
        self.pos = start;
        if self.remaining().starts_with(|c: char| c.is_ascii_alphabetic()) {
            let name = self.ident()?;
            if locals.contains(&name) && self.eat(".")? {
                self.parts(&["filter", "("])?;
                let item = self.callback_receiver()?;
                self.expect("!")?;
                let exclude = self.startup_key()?;
                self.parts(&[".", "includes", "("])?;
                if self.ident()? != item { return Err(self.error("mismatched filter parameter")); }
                self.parts(&[")", ")"])?;
                let Some(Element::Array(excluded)) = self.globals.get(&exclude) else {
                    return Err(self.error("expected array in includes"));
                };
                let Some(Element::Array(source)) = self.globals.get(&name) else {
                    return Err(self.error("expected filter array"));
                };
                let mut values = Vec::new();
                for entry in source {
                    let Element::Text(s) = entry else { return Err(self.error("expected string filter entry")); };
                    if !excluded.iter().any(|v| matches!(v, Element::Text(x) if x == s)) {
                        values.push(entry.clone());
                    }
                }
                return Ok(Element::Array(values));
            }
        }
        self.pos = start;
        self.static_element(false, 0)
    }

    fn assign_fields(&mut self) -> Result<(), Error> {
        self.parts(&[".", "assign", "("])?;
        let target = self.startup_key()?;
        self.expect(",")?;
        let Element::Object(fields) = self.static_element(false, 0)? else {
            return Err(self.error("expected Object.assign source"));
        };
        self.expect(")")?;
        self.statement_end()?;
        let Some(Element::Object(dest)) = Arc::make_mut(&mut self.globals).get_mut(&target) else {
            return Err(self.error("expected Object.assign target"));
        };
        for (key, value) in fields {
            if let Some((_, slot)) = dest.iter_mut().find(|(k, _)| k == &key) { *slot = value; }
            else { dest.push((key, value)); }
        }
        Ok(())
    }
}
