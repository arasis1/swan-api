//! Compile registry-specific tag operations at resource reload. ItemStack.getTags() sees
//! the bound item table, while TagWrapper edits the new loader's raw entries.
use super::{Cursor, Error, Globals, arrays::Element, event, listeners::Function, locals};
use mod_api::serde_json::{self, Value};
use super::filter::IdPattern;
use std::collections::{BTreeMap, HashMap, HashSet};

#[path = "item_tags/indexed.rs"]
mod indexed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registry<'a> { Item, Block, Fluid, Named(&'a str) }

pub(super) fn registry_key(raw: &str) -> Option<String> {
    let (ns, path) = raw.split_once(':').unwrap_or(("minecraft", raw));
    let key = format!("{}:{path}", if ns.is_empty() { "minecraft" } else { ns });
    event::resource_id(&key).then_some(key)
}

impl<'a> Registry<'a> {
    pub(crate) fn from_key(key: &'a str) -> Self {
        match key {
            "minecraft:item" => Self::Item,
            "minecraft:block" => Self::Block,
            "minecraft:fluid" => Self::Fluid,
            _ => Self::Named(key),
        }
    }

    pub fn path(self) -> std::borrow::Cow<'a, str> {
        match self {
            Self::Item => "item".into(),
            Self::Block => "block".into(),
            Self::Fluid => "fluid".into(),
            Self::Named(key) => match key.strip_prefix("minecraft:") {
                Some(path) => path.into(),
                None => key.replacen(':', "/", 1).into(),
            },
        }
    }
}

#[derive(Default, Clone)]
pub struct RegistryEvents {
    callbacks: BTreeMap<String, Vec<(String, usize, Function)>>,
    globals: Globals,
}

impl RegistryEvents {
    pub(crate) fn new(globals: Globals) -> Self { Self { globals, ..Self::default() } }

    pub(crate) fn push(&mut self, key: &str, path: &str, line: usize, callback: &Function) {
        self.callbacks.entry(key.to_owned()).or_default().push((path.to_owned(), line, callback.clone()));
    }

    pub fn keys(&self) -> impl Iterator<Item=&str> { self.callbacks.keys().map(String::as_str) }

    // None denotes a missing TagLoader. An empty, registered registry still fires.
    pub fn resolve(&self, key: &str, members: Option<&[String]>, mut warn: impl FnMut(String))
        -> Result<Vec<Op>, String>
    {
        let mut edits = Vec::new();
        let Some(callbacks) = self.callbacks.get(key) else { return Ok(edits) };
        let Some(ids) = members else {
            for (path, line, _) in callbacks {
                warn(format!("{path}:{line}: no tag registry provider for {key}"));
            }
            return Ok(edits);
        };
        let known: HashSet<_> = ids.iter().map(String::as_str).collect();
        for (path, line, callback) in callbacks {
            let mut ops = operations_with_members(Registry::Named(key), callback, &self.globals, None, Some(ids))
                .map_err(|e| format!("{path}:{}: {key}: {}", e.line, e.message))?;
            for op in &mut ops {
                if let Op::Add { items, .. } = op {
                    items.retain(|id| {
                        if id.starts_with('#') || known.contains(id.as_str()) { return true; }
                        warn(format!("{path}:{line}: no such element {id} in registry {key}"));
                        false
                    });
                }
            }
            edits.extend(ops);
        }
        Ok(edits)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    RemoveBound(Vec<String>),
    RemoveAll(String),
    Clear(String),
    Remove { tag: String, item: String },
    Add { tag: String, items: Vec<String> },
}

/// Apply direct ID edits before native TagLayers resolves references. A final
/// "remove" layer would also delete members inherited through untouched #tags.
pub fn apply(
    edits: &[Op],
    files: &mut Vec<(String, Vec<Vec<u8>>)>,
    bound: &HashMap<String, HashSet<String>>,
    registered: impl Fn(&str) -> bool,
    prepared: impl FnOnce(&mut dyn FnMut(&str, &str, &[u8])),
) {
    apply_registry(Registry::Item, edits, files, bound, registered, prepared);
}

pub fn apply_registry(
    registry: Registry,
    edits: &[Op],
    files: &mut Vec<(String, Vec<Vec<u8>>)>,
    bound: &HashMap<String, HashSet<String>>,
    registered: impl Fn(&str) -> bool,
    prepared: impl FnOnce(&mut dyn FnMut(&str, &str, &[u8])),
) {
    if edits.is_empty() { return; }
    let kind = registry.path();
    let separator = format!(":{kind}/");
    // Keep the last deletion index. An add after a deletion survives, even
    // when that same ID was also added earlier in a different callback.
    let mut all = HashMap::new();
    let mut cleared = HashMap::new();
    let mut filters = Vec::new();
    let mut additions = BTreeMap::<String, Vec<&str>>::new();
    let key = |tag: &str| tag.split_once(':').map(|(ns, name)| format!("tags/{ns}:{kind}/{name}"));
    let mut specific = HashMap::<&str, HashMap<&str, usize>>::new();
    for (index, edit) in edits.iter().enumerate() {
        match edit {
            Op::Clear(tag) => {
                if let Some(path) = key(tag) {
                    cleared.insert(path, index);
                }
            }
            Op::RemoveAll(item) | Op::Remove { item, .. } => {
                let target = if let Op::Remove { tag, .. } = edit { Some(tag.as_str()) } else { None };
                if let Some(tag) = target.and_then(key) { additions.entry(tag).or_default(); }
                if let Some(tag) = item.strip_prefix('#').and_then(key) { additions.entry(tag).or_default(); }
                if let Some(filter) = selector(item) {
                    filters.push((target, filter, index));
                } else if let Some(tag) = target {
                    specific.entry(tag).or_default().insert(item, index);
                } else {
                    all.insert(item.as_str(), index);
                }
            }
            Op::RemoveBound(items) => {
                let ids: HashSet<_> = items.iter().map(String::as_str).collect();
                for (tag, members) in bound {
                    for id in members.iter().filter(|id| ids.contains(id.as_str())) {
                        specific.entry(tag).or_default().insert(id, index);
                    }
                }
            }
            Op::Add { items, .. } => {
                // Resolving a #filter calls event.get even if its parent is cleared later.
                for path in items.iter().filter_map(|id| id.strip_prefix('#').and_then(key)) {
                    additions.entry(path).or_default();
                }
            }
        }
    }
    let removed = |tag: &str, id: &str, index: usize| {
        all.get(id).is_some_and(|&at| at >= index)
            || specific.get(tag).and_then(|ids| ids.get(id)).is_some_and(|&at| at >= index)
            || filters.iter().any(|(target, filter, at)| *at >= index
                && target.is_none_or(|name| name == tag) && filter.matches(id))
    };
    let mut bases = BTreeMap::new();
    for path in cleared.keys() { additions.entry(path.clone()).or_default(); }
    for (index, edit) in edits.iter().enumerate() {
        if let Op::Add { tag, items } = edit {
            let Some(path) = key(tag) else { continue };
            // TagKubeEvent.get creates the tag even for add(tag) with no entries.
            let reset = cleared.get(&path).is_some_and(|&at| at > index);
            let values = additions.entry(path).or_default();
            if reset { continue; }
            for id in items {
                if !removed(tag, id, index) && (id.starts_with('#') || registered(id)) {
                    values.push(id);
                }
            }
        }
    }
    // A final replace layer shadows both prepared and contributed entries.
    let added = |path: &str, items: Vec<&str>| {
        let mut layer = serde_json::json!({"values": items});
        if cleared.contains_key(path) { layer["replace"] = Value::Bool(true); }
        layer.to_string().into_bytes()
    };
    let affected = |tag: &str| !all.is_empty() || specific.contains_key(tag)
        || filters.iter().any(|(target, _, _)| target.is_none_or(|name| name == tag));
    if !all.is_empty() || !specific.is_empty() || !filters.is_empty() {
        prepared(&mut |ns, name, bytes| {
            let tag = format!("{ns}:{name}");
            if affected(&tag) {
                if let Some(updated) = filtered(bytes, |id| removed(&tag, id, 0), true) {
                    bases.insert(format!("tags/{ns}:{kind}/{name}"), updated);
                }
            }
        });
    }
    for (key, layers) in files.iter_mut() {
        let Some((ns, name)) = key.strip_prefix("tags/").and_then(|s| s.split_once(&separator)) else { continue };
        let tag = format!("{ns}:{name}");
        if affected(&tag) {
            for bytes in layers.iter_mut() {
                if let Some(updated) = filtered(bytes, |id| removed(&tag, id, 0), false) { *bytes = updated; }
            }
        }
        if let Some(bytes) = bases.remove(key) { layers.insert(0, bytes); }
        if let Some(items) = additions.remove(key) { layers.push(added(key, items)); }
    }
    for (key, bytes) in bases {
        let mut layers = vec![bytes];
        if let Some(items) = additions.remove(&key) { layers.push(added(&key, items)); }
        files.push((key, layers));
    }
    files.extend(additions.into_iter().map(|(key, items)| {
        let bytes = added(&key, items);
        (key, vec![bytes])
    }));
}

enum Selector<'a> {
    Namespace(&'a str),
    Pattern(IdPattern),
}

fn selector(text: &str) -> Option<Selector<'_>> {
    if let Some(ns) = text.strip_prefix('@') { return Some(Selector::Namespace(ns)); }
    if text.starts_with('/') { return IdPattern::parse(text).ok().map(Selector::Pattern); }
    None
}

impl Selector<'_> {
    fn matches(&self, id: &str) -> bool {
        if id.starts_with('#') { return false; }
        match self {
            Self::Namespace(ns) => id.split_once(':').is_some_and(|(name, _)| name == *ns),
            Self::Pattern(pattern) => pattern.matches(id),
        }
    }
}

fn filtered(bytes: &[u8], removed: impl Fn(&str) -> bool, base: bool) -> Option<Vec<u8>> {
    let mut layer: Value = serde_json::from_slice(bytes).ok()?;
    let mut changed = false;
    for field in ["values", "remove"] {
        let Some(entries) = layer.get_mut(field).and_then(Value::as_array_mut) else { continue };
        let before = entries.len();
        entries.retain(|v| {
            let Some(id) = v.as_str().or_else(|| v.get("id")?.as_str()) else { return true };
            if let Some(tag) = id.strip_prefix('#') {
                return if tag.contains(':') { !removed(id) } else { !removed(&format!("#minecraft:{tag}")) };
            }
            if id.contains(':') { !removed(id) }
            else { !removed(&format!("minecraft:{id}")) }
        });
        changed |= entries.len() != before;
    }
    if !changed { return None; }
    if base { layer["replace"] = Value::Bool(true); }
    Some(layer.to_string().into_bytes())
}

fn compile<'a, T>(callback: &'a Function, parse: impl FnOnce(&mut Cursor<'a>, &str) -> Result<T, Error>)
    -> Result<T, Error>
{
    let mut c = Cursor::new(&callback.body);
    parse(&mut c, &callback.parameters[0]).map_err(|mut e| {
        e.line += callback.first_line - 1;
        e
    })
}

pub(crate) fn categories(callback: &Function, globals: &Globals) -> Result<Vec<String>, Error> {
    compile(callback, |c, event| {
        c.globals = globals.0.clone();
        let mut result = Vec::new();
        loop {
            c.skip()?;
            if c.remaining().is_empty() { return Ok(result); }
            let start = c.pos;
            let name = c.ident()?;
            if name == event {
                c.parts(&[".", "remove", "("])?;
                result.push(c.resource()?);
                while c.eat(",")? { result.push(c.resource()?); }
                c.expect(")")?;
                c.statement_end()?;
            } else if name == "const" {
                c.pos = start;
                c.declarations(false)?;
                if c.globals.contains_key(event) { return Err(c.error("shadowed viewer event")); }
            } else if name == "if" {
                c.parts(&["(", "Array", ".", "isArray", "("])?;
                let key = c.ident()?;
                c.parts(&[")", ")", "{"])?;
                match c.globals.get(&key) {
                    None => return Err(c.error(format!("unresolved category list {key}"))),
                    Some(Element::Array(_)) => {
                        if c.ident()? != key { return Err(c.error("expected guarded category list")); }
                        c.category_loop(event, &key, &mut result)?;
                        c.expect("}")?;
                    }
                    Some(_) => super::function_decls::scan(c, Some('}'))?,
                }
            } else {
                c.category_loop(event, &name, &mut result)?;
            }
        }
    })
}

#[cfg(test)]
pub(crate) fn operations(kind: Registry, callback: &Function, globals: &Globals, ids: Option<&[String]>)
    -> Result<Vec<Op>, Error>
{
    operations_with_members(kind, callback, globals, ids, ids.filter(|_| kind == Registry::Item))
}

pub(crate) fn operations_with_members(kind: Registry, callback: &Function, globals: &Globals,
    item_ids: Option<&[String]>, ids: Option<&[String]>)
    -> Result<Vec<Op>, Error>
{
    compile(callback, |c, event| {
        c.item_ids = item_ids;
        c.globals = globals.0.clone();
        let mut out = Vec::new();
        let mut wrappers = HashMap::new();
        loop {
            c.skip()?;
            if c.remaining().is_empty() { return Ok(out); }
            let name = c.ident()?;
            if name == "for" {
                c.indexed_tags(event, kind, ids, &mut out, 0)?;
                continue;
            } else if name == "var" {
                c.registry_selection(event, kind, ids)?;
            } else if name == "const" {
                c.tag_declaration(event, ids, &mut out, &mut wrappers, kind)?;
                continue;
            } else if name == event {
                c.tag_call(&mut out, ids, kind, None)?;
            } else if let Some(tag) = wrappers.get(&name) {
                c.tag_call(&mut out, ids, kind, Some(tag.clone()))?;
            } else if name == "global" || matches!(c.globals.get(&name), Some(Element::Array(rows))
                if matches!(rows.first(), Some(Element::Object(_)))) {
                c.tag_rows(event, &name, &mut out, 0, kind, ids)?;
                continue;
            } else {
                let start = c.pos;
                let var = c.loop_parameter(&[event])?;
                c.skip()?;
                if !c.remaining().starts_with("let") {
                    c.pos = start;
                    c.tag_rows(event, &name, &mut out, 0, kind, ids)?;
                    continue;
                }
                let items = c.tag_array(&name, true)?;
                let first = c.tag_binding(&[event, &var])?;
                c.expect("=")?;
                if c.eat("Item")? {
                    if kind != Registry::Item { return Err(c.error("Item.getTags requires item registry")); }
                    let stack = first;
                    c.parts(&[".", "of", "(", &var, ")", ".", "getTags", "(", ")"])?;
                    c.statement_end()?;
                    c.parts(&[&stack])?;
                    let tag = c.loop_parameter(&[event, &var, &stack])?;
                    c.parts(&[event, ".", "remove", "(", &tag, ",", "[", &var, "]", ")"])?;
                    c.statement_end()?;
                    c.parts(&["}", ")"])?;
                    c.statement_end()?;
                    out.push(Op::RemoveBound(items));
                } else {
                    let namespace = first;
                    c.tag_split(&var, "0")?;
                    let path = c.tag_binding(&[event, &var, &namespace])?;
                    c.expect("=")?;
                    c.tag_split(&var, "1")?;
                    let variants = c.ident()?;
                    let values = c.tag_array(&variants, false)?;
                    let variant = c.loop_parameter(&[event, &var, &namespace, &path])?;
                    c.parts(&[event, ".", "add", "("])?;
                    let tag = c.resource()?;
                    c.expect(",")?;
                    let template = format!("`${{{namespace}}}:${{{variant}}}_${{{path}}}`");
                    c.expect(&template)?;
                    c.expect(")")?;
                    c.statement_end()?;
                    c.parts(&["}", ")"])?;
                    c.statement_end()?;
                    let bytes = items.iter().map(|item| item.len() + 1 + size_of::<String>())
                        .sum::<usize>().saturating_mul(values.len())
                        .saturating_add(values.iter().map(String::len).sum::<usize>()
                            .saturating_mul(items.len()));
                    c.copied_bytes = c.copied_bytes.saturating_add(bytes);
                    if c.copied_bytes > 16 * 1024 * 1024 {
                        return Err(c.error("item tag expansion limit exceeded"));
                    }
                    let mut expanded = Vec::new();
                    for item in items {
                        let (ns, id) = item.split_once(':').unwrap();
                        for value in &values {
                            let entry = format!("{ns}:{value}_{id}");
                            if !event::resource_id(&entry) { return Err(c.error("invalid item variant")); }
                            expanded.push(entry);
                        }
                    }
                    out.push(Op::Add { tag, items: expanded });
                }
                c.parts(&["}", ")"])?;
            }
            c.statement_end()?;
        }
    })
}

impl Cursor<'_> {
    fn category_loop(&mut self, event: &str, name: &str, result: &mut Vec<String>) -> Result<(), Error> {
        let items = self.tag_array(name, true)?;
        self.parts(&[".", "forEach", "("])?;
        let param = self.callback_receiver()?;
        if param == event { return Err(self.error("shadowed category event")); }
        let block = self.eat("{")?;
        self.parts(&[event, ".", "remove", "(", &param, ")"])?;
        if block { self.statement_end()?; self.expect("}")?; }
        self.expect(")")?;
        self.statement_end()?;
        result.extend(items);
        Ok(())
    }

    fn tag_declaration(&mut self, event: &str, ids: Option<&[String]>, out: &mut Vec<Op>,
        wrappers: &mut HashMap<String, String>, kind: Registry) -> Result<(), Error> {
        let name = self.local_name(event, &Default::default())?;
        if wrappers.contains_key(&name) { return Err(self.error("duplicate tag wrapper")); }
        self.expect("=")?;
        if self.eat("{")? { return self.tag_entries(event, &name, ids, out, kind); }
        if self.remaining().starts_with('[') {
            let items = self.array_elements(false, 0)?;
            self.statement_end()?;
            std::sync::Arc::make_mut(&mut self.globals).insert(name, Element::Array(items));
            return Ok(());
        }

        // Preserve non-matching IDs. JS slice indexes count UTF-16 code units.
        let source = self.ident()?;
        if source == event {
            let tag = self.tag_call(out, ids, kind, None)?
                .ok_or_else(|| self.error("expected TagWrapper"))?;
            wrappers.insert(name, tag);
            return self.statement_end();
        }
        let Element::Array(mut ids) = self.copy_member(&source, 0)? else {
            return Err(self.error("expected array for tag map"));
        };
        self.parts(&[".", "map", "("])?;
        let var = self.callback_receiver()?;
        self.parts(&["(", &var, ".", "endsWith", "("])?;
        let suffix = self.string()?;
        self.parts(&[")", "?", &var, ".", "slice", "(", "0", ","])?;
        let offset = self.number()?;
        if suffix.is_empty() || offset != format!("-{}", suffix.encode_utf16().count()) {
            return Err(self.error("tag map must strip exactly the matched suffix"));
        }
        self.parts(&[")", ":", &var, ")", ")"])?;
        self.statement_end()?;
        for value in &mut ids {
            let Element::Text(id) = value else { return Err(self.error("expected string in tag map")); };
            if id.ends_with(&suffix) { id.truncate(id.len() - suffix.len()); }
        }
        std::sync::Arc::make_mut(&mut self.globals).insert(name, Element::Array(ids));
        Ok(())
    }

    // Object.entries retains declaration order for these identifier keys.
    // A missing global is skipped only behind the explicit Array.isArray check.
    fn tag_entries(&mut self, event: &str, name: &str, ids: Option<&[String]>, out: &mut Vec<Op>, kind: Registry)
        -> Result<(), Error>
    {
        let mut entries = Vec::new();
        while !self.eat("}")? {
            let key = self.ident()?;
            if key == "__proto__" || entries.len() >= 256 || entries.iter().any(|(k, _)| k == &key) {
                return Err(self.error("unsupported or duplicate tag entry"));
            }
            self.expect(":")?;
            entries.push((key, self.startup_key()?));
            if !self.eat(",")? { self.expect("}")?; break; }
        }
        self.statement_end()?;
        self.parts(&["for", "(", "const", "["])?;
        let key = self.local_name(event, &Default::default())?;
        self.expect(",")?;
        let value = self.local_name(event, &Default::default())?;
        if key == value || key == name || value == name {
            return Err(self.error("conflicting Object.entries bindings"));
        }
        self.parts(&["]", "of", "Object", ".", "entries", "(", name, ")", ")", "{",
            "if", "(", "!", "Array", ".", "isArray", "(", &value, ")", ")", "continue"])?;
        self.statement_end()?;
        let start = self.pos;
        for (suffix, source) in entries {
            if !matches!(self.globals.get(&source), Some(Element::Array(_))) { continue; }
            self.pos = start;
            let list = self.copy_member(&source, 0)?;
            self.binding = Some([(key.clone(), Element::Text(suffix)), (value.clone(), list)].into());
            self.expect(event)?;
            self.tag_call(out, ids, kind, None)?;
            self.statement_end()?;
            self.expect("}")?;
            self.binding = None;
        }
        if self.pos == start { super::function_decls::scan(self, Some('}'))?; }
        Ok(())
    }

    fn tag_rows(&mut self, event: &str, name: &str, out: &mut Vec<Op>, depth: u8,
        kind: Registry, ids: Option<&[String]>) -> Result<(), Error> {
        if depth >= 4 { return Err(self.error("nested tag forEach limit exceeded")); }
        let arrays = Default::default();
        self.member_loop(event, &arrays, name, true, |c| {
            let mut scope = locals::Scope::default();
            while !c.eat("}")? {
                let word = c.ident()?;
                if word == event {
                    c.tag_call(out, ids, kind, None)?;
                    c.statement_end()?;
                } else if word == "const" {
                    scope.statement(c, &word, event, &arrays, &mut locals::Budget::default())?;
                } else if c.object_binding(&word) {
                    c.tag_rows(event, &word, out, depth + 1, kind, ids)?;
                } else {
                    return Err(c.error(format!("unsupported tag statement {word}")));
                }
            }
            Ok(())
        })
    }

    fn tag_call(&mut self, out: &mut Vec<Op>, ids: Option<&[String]>, kind: Registry,
        mut wrapper: Option<String>) -> Result<Option<String>, Error>
    {
        self.expect(".")?;
        loop {
            let method = self.ident()?;
            self.expect("(")?;
            if wrapper.is_none() && method == "removeAllTagsFrom" {
                out.extend(self.tag_filters(self.item_ids)?.into_iter().map(Op::RemoveAll));
                return Ok(None);
            }
            let direct = wrapper.is_none();
            let tag = match wrapper.take() {
                Some(tag) => tag,
                None => self.tag_id()?,
            };
            match method.as_str() {
                "get" if direct => {
                    self.expect(")")?;
                    out.push(Op::Add { tag: tag.clone(), items: Vec::new() });
                }
                "removeAll" => {
                    self.expect(")")?;
                    out.push(Op::Clear(tag.clone()));
                }
                "add" | "remove" => {
                    let filters = if direct && self.eat(")")? {
                        Vec::new()
                    } else {
                        if direct { self.expect(",")?; }
                        self.tag_filters(self.item_ids)?
                    };
                    if method == "remove" && !filters.is_empty() {
                        out.extend(filters.into_iter().map(|item| Op::Remove { tag: tag.clone(), item }));
                    } else {
                        let mut items = Vec::new();
                        for filter in filters {
                            if let Some(selector) = selector(&filter) {
                                let registry = ids
                                    .ok_or_else(|| self.error(format!("tag add filter needs {} element IDs", kind.path())))?;
                                for id in registry.iter().filter(|id| selector.matches(id)) {
                                    self.copied_bytes = self.copied_bytes.saturating_add(id.len() + size_of::<String>());
                                    if self.copied_bytes > 16 * 1024 * 1024 {
                                        return Err(self.error("tag filter expansion limit exceeded"));
                                    }
                                    items.push(id.clone());
                                }
                            } else {
                                items.push(filter);
                            }
                        }
                        out.push(Op::Add { tag: tag.clone(), items });
                    }
                }
                _ => return Err(self.error(format!("unsupported tag operation {method}"))),
            }
            wrapper = Some(tag);
            let end = self.pos;
            if !self.eat(".")? {
                self.pos = end; // statement_end needs the line break after the last call.
                return Ok(wrapper);
            }
        }
    }

    fn tag_id(&mut self) -> Result<String, Error> {
        let mut id = self.string_value()?;
        if !id.contains(':') { id.insert_str(0, "minecraft:"); }
        if !event::resource_id(&id) { return Err(self.error(format!("invalid tag id {id}"))); }
        Ok(id)
    }

    // TagEventFilter.Or flattens collections in argument order, retaining duplicates.
    fn tag_filters(&mut self, ids: Option<&[String]>) -> Result<Vec<String>, Error> {
        let mut values = Vec::new();
        self.tag_arguments(ids, &mut values, ")", 0)?;
        Ok(values)
    }

    fn tag_arguments(&mut self, ids: Option<&[String]>, values: &mut Vec<String>,
        end: &str, depth: usize) -> Result<(), Error>
    {
        if depth > 32 { return Err(self.error("tag filter nesting limit exceeded")); }
        while !self.eat(end)? {
            self.skip()?;
            if self.eat("[")? {
                self.tag_arguments(ids, values, "]", depth + 1)?;
            } else if self.remaining().starts_with('/') {
                let pattern = self.filter_regex()?;
                self.tag_filter(Element::Text(pattern), values)?;
            } else if self.remaining().starts_with(['"', '\'', '`']) {
                let text = self.string_value()?;
                self.tag_filter(Element::Text(text), values)?;
            } else {
                let source = self.ident()?;
                if source == "Ingredient" {
                    values.extend(self.filtered_item_ids(ids)?);
                } else {
                    let arg = self.copy_member(&source, 0)?;
                    self.tag_filter(arg, values)?;
                }
            }
            if !self.eat(",")? { self.expect(end)?; break; }
        }
        Ok(())
    }

    fn tag_filter(&self, arg: Element, values: &mut Vec<String>) -> Result<(), Error> {
        match arg {
            Element::Array(items) => {
                for item in items { self.tag_filter(item, values)?; }
            }
            Element::Text(text) | Element::Regex(text) => {
                let value = text.trim();
                if value.is_empty() { return Ok(()); }
                if value.starts_with(['@', '/']) {
                    if selector(value).is_none() {
                        return Err(self.error(format!("unsupported tag filter {value}")));
                    }
                    values.push(value.into());
                } else {
                    let id = value.strip_prefix('#').unwrap_or(value);
                    let qualified = if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") };
                    if !event::resource_id(&qualified) {
                        return Err(self.error(format!("invalid tag entry {value}")));
                    }
                    values.push(if value.starts_with('#') { format!("#{qualified}") } else { qualified });
                }
            }
            _ => return Err(self.error("invalid tag filter")),
        }
        Ok(())
    }

    fn resource(&mut self) -> Result<String, Error> {
        let id = self.string_value()?;
        if !event::resource_id(&id) { return Err(self.error(format!("invalid resource id {id}"))); }
        Ok(id)
    }

    fn loop_parameter(&mut self, outer: &[&str]) -> Result<String, Error> {
        self.parts(&[".", "forEach", "("])?;
        let var = self.callback_receiver()?;
        if outer.contains(&var.as_str()) { return Err(self.error("shadowed tag loop variable")); }
        self.expect("{")?;
        Ok(var)
    }

    fn tag_binding(&mut self, outer: &[&str]) -> Result<String, Error> {
        if self.ident()? != "let" { return Err(self.error("expected tag variable declaration")); }
        let name = self.ident()?;
        if outer.contains(&name.as_str()) { return Err(self.error("shadowed tag binding")); }
        Ok(name)
    }

    fn tag_split(&mut self, var: &str, index: &str) -> Result<(), Error> {
        self.parts(&[var, ".", "split", "("])?;
        if self.string()? != ":" { return Err(self.error("expected namespace separator")); }
        self.parts(&[")", "[", index, "]"])?;
        self.statement_end()
    }

    fn tag_array(&self, name: &str, qualified: bool) -> Result<Vec<String>, Error> {
        let data = Globals(self.globals.clone()).literal(&[name]).map_err(|e| self.error(e))?;
        data.as_array().ok_or_else(|| self.error(format!("expected array {name}")))?.iter()
            .map(|entry| entry.as_str().filter(|s| !qualified || event::resource_id(s))
                .map(str::to_owned).ok_or_else(|| self.error(format!("invalid entry in {name}"))))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::serde_json::json;

    fn parse(kind: Registry, body: &str, ids: Option<&[String]>) -> Result<Vec<Op>, Error> {
        let callback = Function { parameters: vec!["e".into()], body: body.into(), first_line: 1 };
        operations(kind, &callback, &Globals::default(), ids)
    }

    #[test]
    fn clear_replaces_all_layers_and_keeps_only_later_edits() {
        let ops = parse(Registry::Fluid, r##"
            const group = e.get("t:group")
            group.add("t:old").removeAll().add("#t:other")
            e.removeAll("t:group").add("t:water", ["#t:other", "t:water"])
            group.remove("#t:other").add("t:missing")
            e.removeAll("empty")
        "##, None).unwrap();
        let original = br##"{"values":["#t:source","t:old"],"remove":["t:water"]}"##.to_vec();
        let mut files = vec![("tags/t:fluid/group".into(), vec![original.clone()]),
            ("tags/t:item/group".into(), vec![original.clone()])];
        apply_registry(Registry::Fluid, &ops, &mut files, &HashMap::new(),
            |id| id != "t:missing", |visit| visit("t", "group", &original));
        let last = |key: &str| {
            let layers = &files.iter().find(|(k, _)| k == key).unwrap().1;
            serde_json::from_slice::<Value>(layers.last().unwrap()).unwrap()
        };
        assert_eq!(last("tags/t:fluid/group"), json!({"replace":true,"values":["t:water","t:water"]}));
        assert_eq!(last("tags/minecraft:fluid/empty"), json!({"replace":true,"values":[]}));
        assert_eq!(last("tags/t:fluid/other"), json!({"values":[]}));
        assert_eq!(files[1].1, vec![original]);
    }

    #[test]
    fn filters_keep_references_separate_from_matching_element_ids() {
        let ids = ["t:a", "t:b", "x:b"].map(String::from);
        let ops = parse(Registry::Item, r##"
            e.add("t:main", ["@t", ["/:b$/", "", "#t:a"]], " stone ")
            e.remove("t:main", /^t:b/)
            e.removeAllTagsFrom(["@x", "#old"])
            e.get("t:main").add("#old", "x:b")
        "##, Some(&ids)).unwrap();
        let mut files = vec![];
        apply(&ops, &mut files, &HashMap::new(), |id| !id.starts_with('#'), |visit| {
            visit("t", "main", br##"{"values":["#old","t:b","#t:b",{"id":"x:b"},"#x:b"]}"##);
        });
        let layers = &files.iter().find(|(k, _)| k == "tags/t:item/main").unwrap().1;
        let read = |i: usize| serde_json::from_slice::<Value>(&layers[i]).unwrap();
        assert_eq!(read(0), json!({"replace":true,"values":["#t:b","#x:b"]}));
        assert_eq!(read(1)["values"], json!(["t:a","#t:a","minecraft:stone","#minecraft:old","x:b"]));
    }

    #[test]
    fn callback_arrays_and_tag_references_use_the_same_edit_path() {
        let ops = parse(Registry::Item, r##"
            const entries = ["t:one", "t:two"]
            entries.forEach((item) => { e.add("t:group", item) })
            const rows = [{name:"t:group", ids:["#t:source"]}]
            rows.forEach(row => { e.add(row.name, row.ids) })
            e.remove("t:group").add([], " ")
        "##, None).unwrap();
        let mut files = vec![];
        apply(&ops, &mut files, &HashMap::new(), |id| !id.starts_with('#'), |_| {});
        let layer: Value = serde_json::from_slice(&files[0].1[0]).unwrap();
        assert_eq!(layer["values"], json!(["t:one","t:two","#t:source"]));
    }

    #[test]
    fn reject_invalid_calls_and_missing_registry_without_using_item_ids_for_blocks() {
        for body in [
            "e.replace('t:a','t:b')", "e.removeAll('t:a','t:b')",
            "e.get('t:a').removeAllTagsFrom('t:b')", "e.add('t:a','#Bad')",
            "e.removeAllTagsFrom('t:a').add('t:b')", "e.add('t:a','@t')",
        ] {
            assert!(parse(Registry::Item, body, None).is_err(), "{body}");
        }
        assert!(parse(Registry::Block, "e.add('t:a','@t')", Some(&["t:a".into()])).is_err());
    }
}
