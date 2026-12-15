use super::{Cursor, Error, arrays::{Arrays, Element}};
use std::sync::Arc;

#[cfg(test)]
#[path = "globals/tests.rs"]
mod tests;

/// One immutable server reload. A consumer can inspect ordered object fields
/// and literal data without copying or executing the whole script environment.
#[derive(Clone, Default)]
pub struct Globals(pub(super) Arc<super::arrays::Bindings>);

impl Globals {
    /// Resolve a captured class alias, a registered static field on it, or
    /// a captured field alias. No string or numeric literal grants a handle.
    pub fn native_handle<T: std::any::Any>(&self, path: &[&str]) -> Result<&T, String> {
        let (name, rest) = path.split_first().ok_or("empty native handle path")?;
        let Element::Native(class, field) = self.find(&[name])? else {
            return Err(format!("{name} is not a native handle"));
        };
        let key = match rest {
            [] => field.as_deref(),
            [key] if field.is_none() => Some(*key),
            _ => return Err(format!("unsupported native path {}", path.join("."))),
        };
        class.resolve(key)?.downcast_ref()
            .ok_or_else(|| format!("native handle type mismatch at {}", path.join(".")))
    }

    /// Evaluate fixed startup assignments in source order. Only commit this
    /// file once every statement is understood. The caller owns script order.
    pub fn load_startup(&mut self, source: &str) -> Result<(), Error> {
        let mut cursor = Cursor::new(source);
        cursor.globals = self.0.clone();
        loop {
            cursor.skip()?;
            if cursor.remaining().is_empty() { break; }
            let guard = if cursor.remaining().starts_with("if") {
                cursor.expect("if")?;
                cursor.expect("(")?;
                cursor.expect("!")?;
                let key = cursor.startup_key()?;
                cursor.expect(")")?;
                cursor.expect("{")?;
                Some(key)
            } else { None };
            let key = cursor.startup_key()?;
            if guard.as_ref().is_some_and(|k| k != &key) {
                return Err(cursor.error("startup guard must match assignment"));
            }
            cursor.expect("=")?;
            let value = cursor.static_element(false, 0)?;
            cursor.statement_end()?;
            if guard.is_some() {
                cursor.expect("}")?;
                match cursor.globals.get(&key) {
                    Some(Element::Object(_) | Element::Array(_)) => continue,
                    None => {}
                    _ => return Err(cursor.error("unsupported startup guard value")),
                }
            }
            Arc::make_mut(&mut cursor.globals).insert(key, value);
        }
        self.0 = cursor.globals;
        Ok(())
    }

    fn find(&self, path: &[&str]) -> Result<&Element, String> {
        let (name, rest) = path.split_first().ok_or("empty global path")?;
        let mut value = self.0.get(*name).ok_or_else(|| format!("unresolved global {name}"))?;
        for key in rest {
            let Element::Object(fields) = value else { return Err(format!("expected object at {key}")) };
            value = fields.iter().find(|(k,_)| k == key).map(|(_,v)| v)
                .ok_or_else(|| format!("missing field {}", path.join(".")))?;
        }
        Ok(value)
    }

    /// A const function binding is available only after its initializer.
    /// A consumer must compile its body for the appropriate call site.
    pub fn function(&self, path: &[&str]) -> Result<&super::listeners::Function, String> {
        match self.find(path)? {
            Element::Expression(f) => Ok(f),
            _ => Err(format!("expected function expression at {}", path.join("."))),
        }
    }

    pub fn keys(&self, path: &[&str]) -> Result<Vec<&str>, String> {
        let Element::Object(fields) = self.find(path)? else { return Err("expected object".into()) };
        Ok(fields.iter().map(|(k,_)| k.as_str()).collect())
    }

    pub fn literal(&self, path: &[&str]) -> Result<mod_api::serde_json::Value, String> {
        let mut json = String::new();
        self.find(path)?.write(&mut json, false)?;
        mod_api::serde_json::from_str(&json).map_err(|e| e.to_string())
    }

    pub(crate) fn level_plan(&self, table: &str, key: &str)
        -> Result<Option<Arc<[crate::level_calls::Op]>>, String>
    {
        let Element::Object(fields) = self.find(&[table])? else {
            return Err(format!("expected level callback table {table}"));
        };
        match fields.iter().find(|(k,_)| k == key) {
            Some((_, Element::Function(ops))) => Ok(Some(ops.clone())),
            Some(_) => Err(format!("{table}.{key} is not a level callback")),
            None => Ok(None),
        }
    }
}

impl Cursor<'_> {
    pub(super) fn startup_key(&mut self) -> Result<String, Error> {
        if self.ident()? != "global" { return Err(self.error("expected startup global")); }
        let key = if self.eat(".")? {
            self.ident()?
        } else {
            self.expect("[")?;
            let key = self.string()?;
            self.expect("]")?;
            key
        };
        if matches!(key.as_str(), "__proto__" | "prototype" | "constructor") {
            return Err(self.error("unsupported global key"));
        }
        Ok(key)
    }

    // A function declaration is visible throughout its own ScriptFile. This
    // must not hoist a later file's declarations or const initializers.
    pub(super) fn server_declarations(&mut self, loaded: Option<&std::collections::HashSet<String>>,
        item_ids: Option<&[String]>) -> Result<Vec<super::listeners::Binding>, Error>
    {
        let declarations = super::function_decls::collect(self.source)?;
        for decl in &declarations {
            self.pos = decl.start;
            self.expect("function")?;
            let name = self.local_name("", &Arrays::new())?;
            if name != decl.name || matches!(name.as_str(), "console" | "Fluid" | "Object") {
                return Err(self.error(format!("invalid global function {name}")));
            }
            let f = &decl.function;
            // Retain shared helpers until a call supplies the event and arguments.
            // Level callbacks are values passed through declaration tables.
            let value = if let [arg] = f.parameters.as_slice() {
                match crate::level_ops::compile(arg, &f.body, f.first_line) {
                    Ok(ops) => Element::Function(ops.into()),
                    Err(message) => {
                        let mut body = Cursor::new(&f.body);
                        if body.ident().is_ok_and(|first| first == *arg) {
                            return Err(Error { line: f.first_line, message: format!("{name}: {message}") });
                        }
                        Element::Expression(f.clone())
                    }
                }
            } else { Element::Expression(f.clone()) };
            Arc::make_mut(&mut self.globals).insert(name, value);
        }
        self.pos = 0;
        let mut mutable = std::collections::HashSet::new();
        let mut tags = Vec::new();
        for decl in declarations {
            self.array_initializers(loaded, item_ids, &mut mutable, &mut tags)?;
            if self.pos != decl.start {
                return Err(self.error("unsupported statement before function declaration"));
            }
            self.pos = decl.end;
            self.eat(";")?;
        }
        self.array_initializers(loaded, item_ids, &mut mutable, &mut tags)?;
        Ok(tags)
    }

    /// Top-level mutations run in file order, before any recipe callback.
    /// An absent inventory cannot be treated as an empty set of mods.
    fn array_initializers(&mut self, loaded: Option<&std::collections::HashSet<String>>,
        item_ids: Option<&[String]>, mutable: &mut std::collections::HashSet<String>,
        tags: &mut Vec<super::listeners::Binding>)
        -> Result<(), Error>
    {
        loop {
            self.skip()?;
            let start = self.pos;
            let Ok(name) = self.ident() else { self.pos = start; return Ok(()) };
            if name == "const" {
                self.pos = start;
                self.declarations(true)?;
            } else if name == "for" {
                self.table_initializer()?;
            } else if name == "let" {
                let key = self.local_name("", &Arrays::new())?;
                self.expect("=")?;
                self.skip()?;
                if self.remaining().starts_with("true") || self.remaining().starts_with("false") {
                    let value = self.static_element(false, 0)?;
                    self.statement_end()?;
                    Arc::make_mut(&mut self.globals).insert(key, value);
                    continue;
                }
                if !self.remaining().starts_with('[') {
                    // Random forks belong to the listener pass.
                    self.pos = start;
                    return Ok(());
                }
                let values = self.array_elements(false, 0)?;
                self.statement_end()?;
                mutable.insert(key.clone());
                Arc::make_mut(&mut self.globals).insert(key, Element::Array(values));
            } else if name == "if" {
                self.expect("(")?;
                self.skip()?;
                if self.remaining().starts_with("global") {
                    let flag = self.startup_key()?;
                    self.parts(&["===", "false", ")", "{"])?;
                    match self.globals.get(&flag) {
                        Some(Element::Bool(false)) => self.item_selection(mutable, item_ids)?,
                        Some(Element::Bool(true)) => super::function_decls::scan(self, Some('}'))?,
                        _ => return Err(self.error(format!("unresolved boolean global {flag}"))),
                    }
                    continue;
                }
                self.parts(&["Platform", ".", "isLoaded", "("])?;
                let id = self.string()?;
                self.parts(&[")", ")", "{"])?;
                let enabled = loaded.ok_or_else(|| self.error("missing Platform mod inventory"))?.contains(&id);
                if !enabled {
                    super::function_decls::scan(self, Some('}'))?;
                    continue;
                }
                while !self.eat("}")? {
                    let start = self.pos;
                    let list = self.ident()?;
                    if list == "ServerEvents" {
                        let line = self.line();
                        self.parts(&[".", "tags", "("])?;
                        let registration = self.tag_registration()?;
                        self.statement_end()?;
                        tags.push(super::listeners::Binding { start, line, registration,
                            native_priority: Default::default(), uses_java: false });
                        continue;
                    }
                    if !matches!(self.globals.get(&list), Some(Element::Array(_))) {
                        return Err(self.error(format!("unsupported active Platform.isLoaded({id}) statement {list}")));
                    }
                    self.global_push(&list)?;
                }
            } else if matches!(self.globals.get(&name), Some(Element::Array(_))) {
                self.global_push(&name)?;
            } else {
                self.pos = start;
                return Ok(());
            }
        }
    }

    // Ingredient.of(regexp).itemIds.filter(id => id.includes(text)).
    // This selection is used as a set by removeAllTagsFrom.
    fn item_selection(&mut self, mutable: &std::collections::HashSet<String>, ids: Option<&[String]>)
        -> Result<(), Error>
    {
        let key = self.ident()?;
        if !mutable.contains(&key) { return Err(self.error("expected mutable item list")); }
        self.parts(&["=", "Ingredient"])?;
        let values = self.filtered_item_ids(ids)?.into_iter().map(Element::Text).collect();
        self.statement_end()?;
        self.expect("}")?;
        Arc::make_mut(&mut self.globals).insert(key, Element::Array(values));
        Ok(())
    }

    fn global_push(&mut self, list: &str) -> Result<(), Error> {
        self.parts(&[".", "push"])?;
        self.push_arguments(list)
    }

    pub(super) fn push_arguments(&mut self, list: &str) -> Result<(), Error> {
        self.expect("(")?;
        let mut values = Vec::new();
        while !self.eat(")")? {
            values.push(self.static_element(false, 0)?);
            if !self.eat(",")? { self.expect(")")?; break; }
        }
        self.statement_end()?;
        self.extend_list(list, values)
    }

    pub(super) fn extend_list(&mut self, list: &str, values: Vec<Element>) -> Result<(), Error> {
        let Some(Element::Array(target)) = Arc::make_mut(&mut self.globals).get_mut(list) else {
            return Err(self.error(format!("expected shared array {list}")));
        };
        if target.len() + values.len() > 4096 { return Err(self.error("recipe array limit exceeded")); }
        target.extend(values);
        Ok(())
    }

    fn block_arrow(&mut self) -> Result<Option<Element>, Error> {
        let start = self.pos;
        let mut parameters = Vec::new();
        if self.eat("(")? {
            while !self.eat(")")? {
                let name = self.ident()?;
                if parameters.len() >= 64 || super::event::reserved(&name) || parameters.contains(&name) {
                    return Err(self.error(format!("invalid function parameter {name}")));
                }
                parameters.push(name);
                if !self.eat(",")? {
                    self.expect(")")?;
                    break;
                }
            }
            if self.skip_has_newline()? {
                return Err(self.error("line break before =>"));
            }
        } else {
            let Ok(name) = self.ident() else {
                self.pos = start;
                return Ok(None);
            };
            if self.skip_has_newline()? || !self.remaining().starts_with("=>") {
                self.pos = start;
                return Ok(None);
            }
            if super::event::reserved(&name) {
                return Err(self.error(format!("invalid function parameter {name}")));
            }
            parameters.push(name);
        }
        self.expect("=>")?;
        self.expect("{")?;
        let start = self.pos;
        let first_line = self.line();
        super::function_decls::scan(self, Some('}'))?;
        Ok(Some(Element::Expression(Arc::new(super::listeners::Function {
            parameters, first_line, body: self.source[start..self.pos - 1].to_owned(),
        }))))
    }

    pub(super) fn declarations(&mut self, filters: bool) -> Result<(), Error> {
        self.skip()?;
        while self.remaining().starts_with("const") {
            if self.ident()? != "const" {
                return Err(self.error("expected const declaration"));
            }
            let name = self.local_name("", &Arrays::new())?;
            if matches!(name.as_str(), "console" | "Fluid" | "Object") {
                return Err(self.error(format!("shadowed global {name}")));
            }
            self.expect("=")?;
            self.skip()?;
            let start = self.pos;
            let value = if let Some(arrow) = self.block_arrow()? {
                arrow
            } else if self.remaining().starts_with("function")
                && self.ident()? == "function"
            {
                Element::Expression(Arc::new(self.function_expression()?))
            } else if self.remaining().starts_with("Object") && self.ident()? == "Object" {
                // Object.freeze returns its argument. These literal bindings
                // and all their members are read-only in the supported subset.
                self.expect(".")?;
                self.expect("freeze")?;
                self.expect("(")?;
                self.skip()?;
                if !self.remaining().starts_with('{') {
                    return Err(self.error("expected fixed object literal in Object.freeze"));
                }
                let object = self.static_element(false, 0)?;
                self.expect(")")?;
                object
            } else if self.remaining().starts_with('[') {
                Element::Array(self.array_elements(filters, 0)?)
            } else {
                self.pos = start;
                self.static_element(false, 0)?
            };
            self.statement_end()?;
            Arc::make_mut(&mut self.globals).insert(name, value);
            self.skip()?;
        }
        Ok(())
    }

    pub(super) fn global_member(&mut self, name: &str) -> Result<&Element, Error> {
        let key;
        let name = if name == "global" {
            self.expect(".")?;
            key = self.ident()?;
            key.as_str()
        } else { name };
        let mut value = self.globals.get(name)
            .ok_or_else(|| self.error(format!("unresolved global {name}")))?;
        // Keep the value borrowed and consume only completed member accesses.
        let mut path = Cursor::new(self.source);
        path.pos = self.pos;
        loop {
            value = match value {
                Element::Object(fields) => {
                    let key = if path.eat(".")? {
                        path.ident()?
                    } else if path.eat("[")? {
                        path.skip()?;
                        let key = path.string()?;
                        path.expect("]")?;
                        key
                    } else { break };
                    fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
                        .ok_or_else(|| path.error(format!("missing field {key} on {name}")))?
                }
                Element::Array(items) if path.eat("[")? => {
                    let token = path.number()?;
                    let index = token.parse::<usize>().map_err(|_| path.error("expected fixed array index"))?;
                    path.expect("]")?;
                    items.get(index).ok_or_else(|| path.error("array index out of range"))?
                }
                _ => break,
            };
            self.pos = path.pos;
        }
        Ok(value)
    }

    pub(super) fn copy_member(&mut self, name: &str, depth: usize) -> Result<Element, Error> {
        // static_element has already consumed the keyword in a nested field.
        if depth > 0 && name == "function" {
            return Ok(Element::Expression(Arc::new(self.function_expression()?)));
        }
        // Bound expansion before cloning, including chains of repeated aliases.
        fn charge(value: &Element, depth: usize, bytes: &mut usize) -> bool {
            *bytes += std::mem::size_of::<Element>();
            if depth >= 64 || *bytes > 16 * 1024 * 1024 { return false; }
            match value {
                Element::Object(fields) => fields.iter().all(|(key, v)| {
                    *bytes += key.len();
                    charge(v, depth + 1, bytes)
                }),
                Element::Array(items) => items.iter().all(|v| charge(v, depth + 1, bytes)),
                Element::Text(s) | Element::Decimal(s) | Element::Regex(s) | Element::ItemStack(s) => {
                    *bytes += s.len();
                    *bytes <= 16 * 1024 * 1024
                }
                _ => true,
            }
        }
        let mut bytes = self.copied_bytes;
        let value = if self.binding.as_ref().is_some_and(|scope| scope.contains_key(name)) {
            let Some(value) = self.bound(name)? else {
                return Err(self.error(format!("unresolved local {name}")));
            };
            value
        } else {
            self.global_member(name)?
        };
        if !charge(value, depth, &mut bytes) {
            return Err(self.error("global literal expansion limit exceeded"));
        }
        let copy = value.clone();
        self.copied_bytes = bytes;
        Ok(copy)
    }
}
