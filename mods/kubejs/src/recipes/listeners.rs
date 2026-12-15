//! The server script's declaration pass precedes recipe event delivery.
//! Index complete registrations, including nested callbacks and templates.
//! An indexed body still needs a consumer before the reload can be applied.
use super::{Cursor, Error, Globals, arrays::Element, event, function_decls::scan};
use std::sync::Arc;
use crate::native_events::Priority;

#[derive(Debug)]
#[must_use = "bind non-recipe listeners before applying the script"]
pub struct Script {
    pub(super) source: String,
    pub(super) offset: usize,
    pub bindings: Vec<Binding>,
}

impl Script {
    pub(crate) fn has_callbacks(&self) -> bool {
        !self.bindings.is_empty() || self.offset < self.source.len()
    }
}

#[derive(Clone, Debug)]
pub struct Function {
    pub parameters: Vec<String>,
    pub body: String,
    pub first_line: usize,
}

pub(crate) struct Projected {
    pub native_class: Option<(String, Priority)>,
    pub event: String,
    pub callback: Function,
    pub line: usize,
    closure: Option<Globals>,
}

impl Projected {
    pub fn global(event: String, callback: Function, line: usize) -> Self {
        Self { event, callback, line, closure: None, native_class: None }
    }

    pub fn native(class: String, priority: Priority, callback: Function, line: usize) -> Self {
        Self { native_class: Some((class, priority)), ..Self::global("NativeEvents.onEvent".into(), callback, line) }
    }

    pub fn capture(&mut self, locals: &Globals) {
        self.closure = Some(locals.clone());
    }

    // Resolve against the final reload globals, without publishing local names.
    pub fn scope(&self, globals: &Globals) -> Globals {
        let mut scope = globals.clone();
        if let Some(locals) = &self.closure {
            let bindings = Arc::make_mut(&mut scope.0);
            bindings.extend(locals.0.iter().map(|(k, v)| (k.clone(), v.clone())));
            for parameter in &self.callback.parameters { bindings.remove(parameter); }
        }
        scope
    }
}

#[derive(Debug)]
pub enum Registration {
    ItemEntity { item: Option<String>, callback: Function },
    Native { class: String, callback: Function },
    ForkRandom { name: String },
    Tags(String, Function),
    RemoveCategories(Function),
    RemoveItemEntries(Function),
    Extension { event: String, callback: Function },
}

#[derive(Debug)]
pub struct Binding {
    pub(crate) native_priority: Priority,
    pub(crate) uses_java: bool,
    pub(super) start: usize,
    pub line: usize,
    pub registration: Registration,
}

impl Binding {
    /// Target-specific KubeJS EventExit(INTERRUPT_TRUE) with no other effects.
    /// The generic target listeners stop, but NeoForge applyCancel is false.
    pub fn success_item(&self) -> Option<&str> {
        let Registration::ItemEntity { item: Some(id), callback } = &self.registration
            else { return None };
        let mut c = Cursor::new(&callback.body);
        if c.ident().ok()? != *callback.parameters.first()? { return None; }
        c.expect(".").ok()?;
        c.expect("success").ok()?;
        c.expect("(").ok()?;
        c.expect(")").ok()?;
        c.statement_end().ok()?;
        c.skip().ok()?;
        c.remaining().is_empty().then_some(id.as_str())
    }
}

impl Cursor<'_> {
    fn function_body(&mut self, parameters: Vec<String>) -> Result<Function, Error> {
        self.expect("{")?;
        let start = self.pos;
        let first_line = self.line();
        scan(self, Some('}'))?;
        Ok(Function { parameters, first_line, body: self.source[start..self.pos - 1].to_owned() })
    }

    pub(super) fn function_expression(&mut self) -> Result<Function, Error> {
        self.expect("(")?;
        let mut parameters = Vec::new();
        while !self.eat(")")? {
            let name = self.ident()?;
            if parameters.len() >= 64 || event::reserved(&name) || parameters.contains(&name) {
                return Err(self.error(format!("invalid function parameter {name}")));
            }
            parameters.push(name);
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        self.function_body(parameters)
    }

    pub(super) fn tag_registration(&mut self) -> Result<Registration, Error> {
        // EventTargetType.REGISTRY creates a ResourceKey before a loader is available.
        let raw = self.string()?;
        let key = super::item_tags::registry_key(&raw)
            .ok_or_else(|| self.error(format!("invalid tag registry {raw}")))?;
        self.expect(",")?;
        Ok(Registration::Tags(key, self.listener()?))
    }

    fn native_target(&mut self, aliases: Option<&std::collections::HashMap<String, String>>)
        -> Result<(String, bool, usize, Function), Error>
    {
        self.skip()?;
        let java = !self.remaining().starts_with(['"', '\'', '`']);
        let class = if !java {
            self.string()?
        } else {
            let name = self.ident()?;
            if name == "Java" {
                self.class_literal()?
            } else {
                aliases.and_then(|a| a.get(&name)).cloned()
                    .ok_or_else(|| self.error("unknown native event alias"))?
            }
        };
        self.expect(",")?;
        Ok((class, java, self.pos, self.listener()?))
    }

    fn native_arguments(&mut self, aliases: Option<&std::collections::HashMap<String, String>>)
        -> Result<NativeCall, Error>
    {
        let start = self.pos;
        if let Ok((class, java, first, callback)) = self.native_target(aliases) {
            return Ok(NativeCall { class, java, first, callback, priority: Ok(Priority::Normal) });
        }
        self.pos = start;
        self.skip()?;
        // Rhino EnumTypeInfo.wrap accepts case-insensitive names and numeric ordinals.
        let priority = if self.remaining().starts_with(['"', '\'', '`']) {
            let name = self.string()?;
            match name.to_ascii_lowercase().as_str() {
                "highest" => Ok(Priority::Highest),
                "high" => Ok(Priority::High),
                "normal" => Ok(Priority::Normal),
                "low" => Ok(Priority::Low),
                "lowest" => Ok(Priority::Lowest),
                _ => Err(self.error(format!("invalid event priority {name}"))),
            }
        } else {
            let number = self.number()?;
            let index = number.parse::<f64>().map_err(|_| self.error("invalid event priority"))? as i32;
            [Priority::Highest, Priority::High, Priority::Normal, Priority::Low, Priority::Lowest]
                .get(index as usize).copied().ok_or_else(|| self.error(format!("invalid event priority {number}")))
        };
        self.expect(",")?;
        let (class, java, first, callback) = self.native_target(aliases)?;
        Ok(NativeCall { class, java, first, callback, priority })
    }

    fn listener(&mut self) -> Result<Function, Error> {
        let name = self.callback_receiver()?;
        let callback = self.function_body(vec![name])?;
        self.expect(")")?;
        Ok(callback)
    }
}

/// Parse just the argument of a standalone call. The input index already
/// matched the parentheses; no declarations from an unclaimed file run here.
pub(crate) fn projected_callback(source: &str, open: usize, end: usize) -> Option<Function> {
    let mut c = Cursor::new(&source[..=end]);
    c.pos = open + 1;
    let callback = c.listener().ok()?;
    (c.pos == end + 1).then_some(callback)
}

pub(crate) struct NativeCall {
    pub class: String,
    pub java: bool,
    pub first: usize,
    pub callback: Function,
    pub priority: Result<Priority, Error>,
}

pub(crate) fn projected_native(source: &str, open: usize, end: usize,
    aliases: &std::collections::HashMap<String, String>) -> Option<NativeCall> {
    let mut c = Cursor::new(source.get(..=end)?);
    c.pos = open + 1;
    let call = c.native_arguments(Some(aliases)).ok()?;
    (c.pos == end + 1).then_some(call)
}

#[test]
fn native_projection_requires_a_complete_class_and_callback_pair() {
    let parse = |source: &str| projected_native(source, 0, source.len() - 1, &Default::default());
    let NativeCall { class, callback, .. } = parse("('demo.Outer$Inner', /* comment */ (e) => { f(() => { g(e) }) })").unwrap();
    assert_eq!(class, "demo.Outer$Inner");
    assert_eq!(callback.parameters, ["e"]);
    assert_eq!(callback.body.trim(), "f(() => { g(e) })");
    for source in ["('demo.Type')", "(type, e=>{})", "('demo.Type', e=>{}", "('demo.Type', e=>{}, x)",
        "('demo.Type', e=>{}).other()", "('demo.Type', e=>{)"] {
        assert!(parse(source).is_none(), "{source}");
    }
}

// Evaluate only complete const statements referenced by projected callbacks.
// Other statements in a shared helper file may require a Java runtime.
pub(crate) fn capture_const(scope: &mut Globals, source: &str,
    registry: &crate::bindings::BindingRegistry) -> Result<(), Error>
{
    let mut c = Cursor::new(source);
    c.globals = scope.0.clone();
    if let Some((name, value)) = c.native_constant(registry)? {
        c.statement_end()?;
        c.skip()?;
        Arc::make_mut(&mut c.globals).insert(name, value);
    } else {
        c.pos = 0;
        c.declarations(false)?;
    }
    if !c.remaining().is_empty() { return Err(c.error("unsupported native listener constant")); }
    scope.0 = c.globals;
    Ok(())
}

impl Cursor<'_> {
    fn class_literal(&mut self) -> Result<String, Error> {
        self.parts(&[".", "loadClass", "("])?;
        self.skip()?;
        if !self.remaining().starts_with(['\'', '"']) {
            return Err(self.error("expected literal native class name"));
        }
        let class = self.string()?;
        self.expect(")")?;
        Ok(class)
    }

    fn native_constant(&mut self, registry: &crate::bindings::BindingRegistry)
        -> Result<Option<(String, Element)>, Error>
    {
        let declaration = self.ident()?;
        let name = self.local_name("", &Default::default())?;
        self.expect("=")?;
        let Ok(base) = self.ident() else { return Ok(None) };
        let (class, mut field) = if base == "Java" {
            if self.globals.contains_key("Java") || name == "Java" {
                return Err(self.error("Java.loadClass is shadowed"));
            }
            let key = self.class_literal()?;
            (registry.load_class(&key).map_err(|e| self.error(e))?, None)
        } else if let Some(Element::Native(class, field)) = self.globals.get(&base) {
            (class.clone(), field.clone())
        } else {
            return Ok(None);
        };
        if !matches!(declaration.as_str(), "const" | "let" | "var") {
            return Err(self.error("expected native alias declaration"));
        }
        if field.is_none() && self.eat(".")? {
            let key = self.ident()?;
            class.resolve(Some(&key)).map_err(|e| self.error(e))?;
            field = Some(key);
        }
        Ok(Some((name, Element::Native(class, field))))
    }
}

/// A class in event position only selects an existing Event descriptor.
/// It does not grant the callback access to any class or static field.
pub(crate) fn event_class_literal(source: &str) -> Option<String> {
    let mut c = Cursor::new(source);
    if c.ident().ok()? != "Java" { return None; }
    let class = c.class_literal().ok()?;
    c.skip().ok()?;
    c.remaining().is_empty().then_some(class)
}

// Only (function () { ... })() as a complete statement. Validate the entire
// wrapper before exposing any registration. Helper bodies remain opaque.
pub(crate) fn projected_iife(source: &str, start: usize, end: usize) -> Option<Vec<Projected>> {
    let mut c = Cursor::new(&source[..=end]);
    c.pos = start;
    c.expect("(").ok()?;
    if c.ident().ok()? != "function" { return None; }
    c.parts(&["(", ")", "{"]).ok()?;
    c.skip().ok()?;
    if c.remaining().starts_with(['\'', '"']) {
        if c.string().ok()? != "use strict" { return None; }
        c.statement_end().ok()?;
    }
    let mut locals = Globals::default();
    let mut listeners = Vec::new();
    while !c.eat("}").ok()? {
        if c.eat(";").ok()? { continue; }
        let line = c.line();
        let keyword = c.ident().ok()?;
        match keyword.as_str() {
            "var" | "function" => {
                let name = c.ident().ok()?;
                if event::reserved(&name) || matches!(name.as_str(), "Java" | "ServerEvents")
                    || locals.0.contains_key(&name) { return None; }
                let value = if keyword == "function" {
                    Element::Expression(Arc::new(c.function_expression().ok()?))
                } else {
                    // A class binding is its exact binary name for the compiler.
                    c.parts(&["=", "Java", ".", "loadClass", "("]).ok()?;
                    let class = c.string().ok()?;
                    c.expect(")").ok()?;
                    c.statement_end().ok()?;
                    Element::Text(class)
                };
                Arc::make_mut(&mut locals.0).insert(name, value);
            }
            "ServerEvents" => {
                c.parts(&[".", "commandRegistry", "("]).ok()?;
                let callback = c.listener().ok()?;
                c.statement_end().ok()?;
                listeners.push(Projected::global("ServerEvents.commandRegistry".into(), callback, line));
            }
            _ => return None,
        }
    }
    c.parts(&[")", "(", ")"]).ok()?;
    if !c.remaining().is_empty() || listeners.is_empty() { return None; }
    for listener in &mut listeners { listener.closure = Some(locals.clone()); }
    Some(listeners)
}

/// Keep byte positions and line numbers intact for the existing recipe compiler.
/// The caller must bind every returned registration, or refuse the whole file.
pub(super) fn separate(source: &mut String, offset: usize) -> Result<(Vec<Binding>, Option<String>), Error> {
    let mut c = Cursor::new(source);
    c.pos = offset;
    let mut rows = Vec::new();
    let mut spans = Vec::new();
    let mut registrations = Vec::new();
    let mut mixed = false;
    loop {
        c.skip()?;
        if c.remaining().is_empty() { break; }
        let start = c.pos;
        let line = c.line();
        let receiver = c.ident()?;
        // A declaration or a top-level mutation may follow a listener. Keep
        // these for the same declaration pass as the prefix, including hoisting.
        // This scan locates boundaries only. server_declarations must consume
        // every retained statement before any globals can be committed.
        let random_fork = if receiver == "let" {
            let pos = c.pos;
            c.ident()?;
            c.expect("=")?;
            c.skip()?;
            let fork = c.remaining().starts_with("Utils");
            c.pos = pos;
            fork
        } else { false };
        if !receiver.ends_with("Events") && !random_fork {
            match receiver.as_str() {
                "function" => {
                    c.ident()?;
                    c.expect("(")?;
                    scan(&mut c, Some(')'))?;
                    c.expect("{")?;
                    scan(&mut c, Some('}'))?;
                    c.eat(";")?;
                }
                "if" | "for" => {
                    c.expect("(")?;
                    scan(&mut c, Some(')'))?;
                    c.expect("{")?;
                    scan(&mut c, Some('}'))?;
                }
                _ => {
                    scan(&mut c, None)?;
                    c.eat(";")?;
                }
            }
            spans.push(start..c.pos);
            mixed = true;
            continue;
        }
        let mut native_priority = Priority::Normal;
        let mut uses_java = false;
        let registration = match receiver.as_str() {
            "ServerEvents" => {
                c.expect(".")?;
                let event = c.ident()?;
                c.expect("(")?;
                match event.as_str() {
                    "recipes" => {
                        scan(&mut c, Some(')'))?;
                        c.statement_end()?;
                        registrations.push(start..c.pos);
                        continue;
                    }
                    "tags" => c.tag_registration()?,
                    "commandRegistry" => Registration::Extension {
                        event: format!("{receiver}.{event}"), callback: c.listener()?,
                    },
                    _ => return Err(c.error(format!("unsupported ServerEvents.{event}"))),
                }
            }
            "RecipeViewerEvents" => {
                c.expect(".")?;
                let method = c.ident()?;
                c.expect("(")?;
                match method.as_str() {
                    "removeCategories" => Registration::RemoveCategories(c.listener()?),
                    "removeEntries" => {
                        let registry = c.string()?;
                        if registry != "item" { return Err(c.error(format!("unsupported viewer type {registry}"))); }
                        c.expect(",")?;
                        Registration::RemoveItemEntries(c.listener()?)
                    }
                    _ => return Err(c.error(format!("unsupported RecipeViewerEvents.{method}"))),
                }
            }
            "ItemEvents" => {
                c.expect(".")?;
                c.expect("entityInteracted")?;
                c.expect("(")?;
                c.skip()?;
                let item = if c.remaining().starts_with(['"', '\'', '`']) {
                    let id = c.string()?;
                    if !event::resource_id(&id) { return Err(c.error("expected item id")); }
                    c.expect(",")?;
                    Some(id)
                } else { None };
                Registration::ItemEntity { item, callback: c.listener()? }
            }
            "NativeEvents" => {
                c.expect(".")?;
                c.expect("onEvent")?;
                c.expect("(")?;
                let NativeCall { class, callback, priority, java, .. } = c.native_arguments(None)?;
                native_priority = priority?;
                uses_java = java;
                Registration::Native { class, callback }
            }
            "let" => {
                let name = c.local_name("", &Default::default())?;
                c.expect("=")?;
                c.skip()?;
                if !c.remaining().starts_with("Utils") {
                    return Err(c.error(format!("unsupported server let initializer for {name}")));
                }
                for part in ["Utils", ".", "getRandom", "(", ")", ".", "fork", "(", ")"] {
                    c.expect(part)?;
                }
                Registration::ForkRandom { name }
            }
            group if group.ends_with("Events") => {
                c.expect(".")?;
                let event = format!("{group}.{}", c.ident()?);
                c.expect("(")?;
                Registration::Extension { event, callback: c.listener()? }
            }
            _ => return Err(c.error(format!("unsupported server listener {receiver}"))),
        };
        c.statement_end()?;
        rows.push(Binding { start, line, registration, native_priority, uses_java });
        registrations.push(start..c.pos);
        spans.push(start..c.pos);
    }
    let declarations = mixed.then(|| {
        let mut text = source.clone();
        blank(&mut text, registrations);
        text
    });
    blank(source, spans);
    Ok((rows, declarations))
}

// Replacing complete non-line-break runs with spaces preserves UTF-8 offsets.
fn blank(source: &mut String, spans: Vec<std::ops::Range<usize>>) {
    for span in spans {
        let mut replacement = String::with_capacity(span.len());
        for ch in source[span.clone()].chars() {
            if matches!(ch, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
                replacement.push(ch);
            } else {
                replacement.extend(std::iter::repeat_n(' ', ch.len_utf8()));
            }
        }
        source.replace_range(span, &replacement);
    }
}
