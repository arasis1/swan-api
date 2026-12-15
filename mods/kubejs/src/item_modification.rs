//! Startup ItemEvents.modification.

use crate::recipes::Globals;
use mod_api::serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

use std::sync::{LazyLock, Mutex};

/// Publish a prepared replacement once, when the target receives its actual defaults.
pub type ItemModificationAction = Box<dyn FnOnce() + Send>;
type Prepare = fn(&str, &str) -> Result<ItemModificationAction, String>;

#[derive(Default)]
struct Operations {
    methods: HashMap<&'static str, Prepare>,
    sealed: bool,
}

fn builtin(name: &str) -> bool {
    matches!(name, "setMaxDamage" | "setMaxStackSize" | "setDamage" | "setRepairCost" | "setFood" | "setNameKey")
}

impl Operations {
    fn register(&mut self, name: &'static str, prepare: Prepare) -> Result<(), String> {
        if self.sealed { return Err(format!("late ItemModifications operation {name}")); }
        if name.is_empty() || builtin(name) || self.methods.contains_key(name) {
            return Err(format!("invalid or duplicate ItemModifications operation {name}"));
        }
        self.methods.insert(name, prepare);
        Ok(())
    }
}

static OPERATIONS: LazyLock<Mutex<Operations>> = LazyLock::new(Default::default);

/// Register during Hooks::register. Preparation receives the normalized item ID and
/// the original argument text, without the outer parentheses. It must have no side
/// effects. Only the last successful replacement per method and item is published.
pub fn register_item_modification_operation(name: &'static str, prepare: Prepare) -> Result<(), String> {
    OPERATIONS.lock().unwrap().register(name, prepare)
}

#[derive(Default)]
pub(super) struct Changes(HashMap<String, Vec<Edit>>);

enum Edit {
    Replacement(&'static str, Mutex<Option<ItemModificationAction>>),
    NameKey(String),
    Int(&'static str, i32),
    Food(i32, f32),
}

impl Changes {
    // ItemModificationKubeEvent writes Item.descriptionId. Only the last write
    // survives, and the client resolves the key in its current language.
    pub(super) fn name_key(&self, item: &str) -> Option<&str> {
        self.0.get(item)?.iter().rev().find_map(|edit| match edit {
            Edit::NameKey(key) => Some(key.as_str()),
            _ => None,
        })
    }

    pub(super) fn name_keys(&self) -> HashSet<String> {
        self.0.keys().filter_map(|id| self.name_key(id).map(str::to_owned)).collect()
    }

    pub(super) fn apply(&self, item: &str, components: &mut Map<String, Value>) {
        let Some(edits) = self.0.get(item) else { return };
        if let Some(key) = self.name_key(item) {
            components.insert("minecraft:item_name".into(), json!({"translate": key}));
        }
        for edit in edits {
            match *edit {
                Edit::NameKey(_) => continue,
                Edit::Replacement(_, ref pending) => {
                    let action = pending.lock().unwrap().take();
                    if let Some(publish) = action { publish(); }
                }
                Edit::Int(key, n) => {
                    // ItemMixin.kjs$overrideComponent validates before replacing the map.
                    let conflict = match key {
                        "minecraft:max_damage" => components.get("minecraft:max_stack_size")
                            .and_then(Value::as_i64).is_some_and(|size| size > 1),
                        "minecraft:max_stack_size" => n > 1 && components.contains_key("minecraft:max_damage"),
                        _ => false,
                    };
                    if conflict {
                        eprintln!("[KubeJS] {item}: cannot combine max_damage and stack size > 1");
                        continue;
                    }
                    components.insert(key.into(), n.into());
                }
                Edit::Food(n, modifier) => {
                    let food = components.entry("minecraft:food").or_insert_with(|| json!({}));
                    if !food.is_object() {
                        eprintln!("[KubeJS] {item}: setFood requires a food component object");
                        continue;
                    }
                    food["nutrition"] = n.into();
                    food["saturation"] = json!(n as f32 * modifier * 2.0);
                    // 1.21.1 FoodProperties also made the item edible. Horizon splits
                    // this off; its default consumable matches FoodBuilder's 1.6 s.
                    components.entry("minecraft:consumable").or_insert_with(|| json!({}));
                }
            }
        }
    }
}

// File-local bindings are captured on registration. Global references in
// callbacks resolve after the last startup script has run.
pub(super) struct Listener<'a> {
    location: &'a str,
    source: &'a str,
    locals: Locals<'a>,
    callbacks: Vec<(&'a str, Vec<&'a str>)>,
}

pub(super) fn register<'a>(location: &'a str, source: &'a str, globals: &mut Globals)
    -> Result<Option<Listener<'a>>, String>
{
    let words = tokens(source)?;
    if !words.windows(3).any(|w| w == ["ItemEvents", ".", "modification"]) {
        return Ok(None);
    }
    let mut c = Parser(&words);
    let mut locals = HashMap::new();
    let mut callbacks = Vec::new();
    while !c.0.is_empty() {
        match c.next()? {
            "const" | "let" | "var" => {
                let key = c.next()?;
                c.expect("=")?;
                let value = c.value(globals, &locals)?;
                if locals.insert(key, value).is_some() {
                    return Err(format!("duplicate binding {key}"));
                }
            }
            "global" => {
                c.expect(".")?;
                let key = c.next()?;
                c.expect("=")?;
                let value = c.value(globals, &locals)?;
                globals.load_startup(&format!("global.{key} = {value};")).map_err(|e| e.message.to_string())?;
            }
            // The item registry pass owns these callbacks even when both
            // startup events occur in one file. Never run the builder twice.
            "StartupEvents" => {
                c.expect(".")?;
                c.expect("registry")?;
                c.group("(", ")")?;
            }
            "ItemEvents" => {
                c.expect(".")?;
                c.expect("modification")?;
                c.expect("(")?;
                callbacks.push(c.callback()?);
            }
            ";" => continue,
            other => return Err(format!("unsupported registration statement {other}")),
        }
        c.eat(";");
    }
    Ok(Some(Listener { location, source, locals, callbacks }))
}

pub(super) fn post(listeners: Vec<Listener<'_>>, globals: &Globals, report: impl FnMut(String)) -> Changes {
    let methods = {
        let mut registry = OPERATIONS.lock().unwrap();
        registry.sealed = true;
        registry.methods.clone()
    };
    post_with(listeners, globals, &methods, report)
}

#[test]
fn mixed_registry_and_modification_publish_in_phase_order_once() {
    static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn prepare(id: &str, arg: &str) -> Result<ItemModificationAction, String> {
        let value = format!("{id} {arg}");
        Ok(Box::new(move || CALLS.lock().unwrap().push(value)))
    }
    let methods = HashMap::from([("custom", prepare as Prepare)]);
    let source = r#"
        ItemEvents.modification(e => e.modify('kubejs:a', i => i.custom(overrideValue)))
        const rows = ['a', 'b']
        StartupEvents.registry('item', event => {
            rows.forEach(key => {
                let i = event.create(key).custom(first).maxStackSize(4)
                i = i.custom(make().test((s, v) => s.id === ')')).fireResistant()
            })
        })
    "#;
    let mut registry = crate::recipes::startup_items::Registry::with_methods(methods.clone());
    registry.collect("mixed.js", source, &mut |msg| panic!("{msg}"));
    let rows = registry.into_items();
    assert_eq!(rows.len(), 2);
    let mut globals = Globals::default();
    let listener = register("mixed.js", source, &mut globals).unwrap().unwrap();
    let changes = post_with(vec![listener], &globals, &methods, |msg| panic!("{msg}"));
    assert!(CALLS.lock().unwrap().is_empty());
    for row in &rows {
        assert_eq!(row.declaration().unwrap().max_stack_size, Some(4));
        for _ in 0..2 {
            crate::apply_startup_item(Some(row), &changes, &row.id, &mut Map::new());
        }
    }
    assert_eq!(*CALLS.lock().unwrap(), [
        "kubejs:a make().test((s, v) => s.id === ')')", "kubejs:a overrideValue",
        "kubejs:b make().test((s, v) => s.id === ')')",
    ]);
}

struct Execution<'a> {
    source: &'a str,
    globals: &'a Globals,
    methods: &'a HashMap<&'static str, Prepare>,
    changes: &'a mut Changes,
}

fn post_with(listeners: Vec<Listener<'_>>, globals: &Globals, methods: &HashMap<&'static str, Prepare>,
    mut report: impl FnMut(String)) -> Changes {
    let mut changes = Changes::default();
    for Listener { location, source, mut locals, callbacks } in listeners {
        let mut run = Execution { source, globals, methods, changes: &mut changes };
        for (event, body) in callbacks {
            // The event container catches at the listener boundary. Earlier writes survive.
            if let Err(e) = Parser(&body).calls(event, &mut run, &mut locals, false) {
                report(format!("{location}: {e}"));
            }
        }
    }
    changes
}

fn tokens(mut s: &str) -> Result<Vec<&str>, String> {
    let mut out = Vec::new();
    while !s.is_empty() {
        s = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        let Some(first) = s.chars().next() else { break };
        if s.starts_with("//") {
            s = &s[s.find(['\n','\r','\u{2028}','\u{2029}']).unwrap_or(s.len())..];
            continue;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            s = &rest[rest.find("*/").ok_or("unterminated comment")? + 2..];
            continue;
        }
        let n = if first == '"' || first == '\'' || first == '\x60' {
            let mut chars = s.char_indices().skip(1);
            loop {
                match chars.next() {
                    Some((i, ch)) if ch == first => break i + 1,
                    Some((_, '\\')) => { chars.next(); }
                    None => return Err("unterminated literal".into()),
                    _ => {}
                }
            }
        } else if first.is_ascii_digit() {
            s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len())
        } else if first.is_ascii_alphabetic() || matches!(first, '_' | '$') {
            s.find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$')).unwrap_or(s.len())
        } else { first.len_utf8() };
        out.push(&s[..n]);
        s = &s[n..];
    }
    Ok(out)
}

type Locals<'a> = HashMap<&'a str, Value>;
struct Parser<'s, 'a>(&'s [&'a str]);

impl<'s, 'a> Parser<'s, 'a> {
    fn next(&mut self) -> Result<&'a str, String> {
        let (word, rest) = self.0.split_first().ok_or("unexpected end of ItemEvents.modification")?;
        self.0 = rest;
        Ok(word)
    }
    fn eat(&mut self, word: &str) -> bool {
        if self.0.first() != Some(&word) { return false; }
        self.0 = &self.0[1..];
        true
    }
    fn expect(&mut self, word: &str) -> Result<(), String> {
        let got = self.next()?;
        if got == word { Ok(()) } else { Err(format!("expected {word}, got {got}")) }
    }
    fn group(&mut self, open: &str, close: &str) -> Result<&'s [&'a str], String> {
        self.expect(open)?;
        let start = self.0;
        let mut depth = 1;
        while depth > 0 {
            let word = self.next()?;
            if word == open { depth += 1; }
            if word == close { depth -= 1; }
        }
        Ok(&start[..start.len() - self.0.len() - 1])
    }
    fn callback(&mut self) -> Result<(&'a str, Vec<&'a str>), String> {
        let function = self.eat("function");
        let parens = self.eat("(");
        let param = self.next()?;
        if parens { self.expect(")")?; }
        if !function { self.expect("=")?; self.expect(">")?; }
        let body = if self.0.first() == Some(&"{") {
            self.group("{", "}")?.to_vec()
        } else {
            let start = self.0;
            while self.0.first() != Some(&")") {
                if self.0.first() == Some(&"(") { self.group("(", ")")?; }
                else { self.next()?; }
            }
            start[..start.len() - self.0.len()].to_vec()
        };
        self.expect(")")?;
        Ok((param, body))
    }

    fn value(&mut self, globals: &Globals, locals: &Locals<'a>) -> Result<Value, String> {
        if self.eat("global") {
            self.expect(".")?;
            return globals.literal(&[self.next()?]);
        }
        let literal = if self.0.first() == Some(&"[") {
            format!("[{}]", self.group("[", "]")?.join(" "))
        } else {
            let word = self.next()?;
            if let Some(v) = locals.get(word) { return Ok(v.clone()); }
            word.to_owned()
        };
        let mut parsed = Globals::default();
        parsed.load_startup(&format!("global.value = {literal};")).map_err(|e| e.message.to_string())?;
        parsed.literal(&["value"])
    }

    fn calls(&mut self, event: &str, run: &mut Execution<'_>, locals: &mut Locals<'a>, nested: bool)
        -> Result<(), String>
    {
        while !self.0.is_empty() {
            if self.eat(";") { continue; }
            if self.eat(event) {
                self.expect(".")?;
                self.expect("modify")?;
                self.expect("(")?;
                let selector = self.value(run.globals, locals)?;
                self.expect(",")?;
                let (item, body) = self.callback()?;
                let ids = selector.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(&selector));
                let mut seen = HashSet::new();
                for id in ids {
                    let id = id.as_str().ok_or("expected item id")?;
                    if id.starts_with('#') { return Err(format!("tag predicates unavailable at startup: {id}")); }
                    let id = if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") };
                    mod_api::Identifier::parse(&id).map_err(|_| format!("unsupported ItemPredicate {id}"))?;
                    if seen.insert(id.clone()) {
                        Parser(&body).edits(item, &id, run, locals)?;
                    }
                }
            } else {
                if nested { return Err("unsupported nested forEach".into()); }
                let list = self.value(run.globals, locals)?;
                self.expect(".")?;
                self.expect("forEach")?;
                self.expect("(")?;
                let (param, body) = self.callback()?;
                if param == event { return Err("shadowed event binding".into()); }
                let values = list.as_array().ok_or("forEach requires an array")?;
                let old = locals.remove(param);
                let result = values.iter().try_for_each(|value| {
                    locals.insert(param, value.clone());
                    Parser(&body).calls(event, run, locals, true)
                });
                locals.remove(param);
                if let Some(value) = old { locals.insert(param, value); }
                result?;
            }
            self.eat(";");
        }
        Ok(())
    }

    fn edits(&mut self, item: &str, id: &str, run: &mut Execution<'_>, locals: &Locals<'a>) -> Result<(), String> {
        let out = run.changes.0.entry(id.to_owned()).or_default();
        while !self.0.is_empty() {
            if self.eat(";") { continue; }
            self.expect(item)?;
            self.expect(".")?;
            let name = self.next()?;
            if let Some((&method, prepare)) = run.methods.get_key_value(name) {
                // All tokens borrow this script. Preserve comments, whitespace and
                // multi-character operators for the extension's argument grammar.
                let open = self.0.first().ok_or("expected argument list")?;
                let before = self.0;
                self.group("(", ")")?;
                let close = before[before.len() - self.0.len() - 1];
                let base = run.source.as_ptr().addr();
                let argument = &run.source[open.as_ptr().addr() + 1 - base..close.as_ptr().addr() - base];
                let action = prepare(id, argument).map_err(|e| format!("{id}.{name}: {e}"))?;
                out.retain(|edit| !matches!(edit, Edit::Replacement(key, _) if *key == method));
                out.push(Edit::Replacement(method, Mutex::new(Some(action))));
                self.eat(";");
                continue;
            }
            let call = self.eat("(");
            if !call { self.expect("=")?; }
            if call && !builtin(name) {
                return Err(format!("unsupported ItemModifications operation {name}"));
            }
            let value = self.value(run.globals, locals)?;
            let int = || value.as_i64().and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| format!("{name} requires an integer"));
            match (name, call) {
                ("maxDamage", false) | ("setMaxDamage", true) => out.push(Edit::Int("minecraft:max_damage", int()?)),
                ("maxStackSize", false) | ("setMaxStackSize", true) => out.push(Edit::Int("minecraft:max_stack_size", int()?)),
                ("damage", false) | ("setDamage", true) => out.push(Edit::Int("minecraft:damage", int()?)),
                ("repairCost", false) | ("setRepairCost", true) => out.push(Edit::Int("minecraft:repair_cost", int()?)),
                ("setFood", true) => {
                    self.expect(",")?;
                    let saturation = self.value(run.globals, locals)?.as_f64().ok_or("expected food saturation")? as f32;
                    out.push(Edit::Food(int()?, saturation));
                }
                ("setNameKey", true) | ("nameKey", false) => {
                    out.push(Edit::NameKey(value.as_str().ok_or("setNameKey requires a string")?.to_owned()));
                }
                _ => return Err(format!("unsupported ItemModifications operation {name}")),
            }
            if call { self.expect(")")?; }
            self.eat(";");
        }
        Ok(())
    }
}

#[test]
fn replacement_order_and_listener_failure_boundaries() {
    static PREPARED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static APPLIED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    fn prepare(id: &str, arg: &str) -> Result<ItemModificationAction, String> {
        let value = format!("{id}:{arg}");
        PREPARED.lock().unwrap().push(value.clone());
        if arg == "bad" { return Err("bad argument".into()); }
        Ok(Box::new(move || APPLIED.lock().unwrap().push(value)))
    }
    let mut registry = Operations::default();
    registry.register("extension", prepare).unwrap();
    assert!(registry.register("extension", prepare).is_err());
    assert!(registry.register("setFood", prepare).is_err());
    registry.sealed = true;
    assert!(registry.register("late", prepare).is_err());

    let src = "const ids = ['demo:a', 'demo:b', 'demo:a'];
        ItemEvents.modification(e => {
            e.modify(ids, i => { i.extension(build(x => x === 'a')); i.nameKey = 'first' });
            e.modify('demo:a', i => i.extension(second));
            e.modify(ids, i => { i.maxDamage = 9; i.extension(bad); i.nameKey = 'lost' });
            e.modify('demo:b', i => i.nameKey = 'lost');
        });
        ItemEvents.modification(e => {
            e.modify('demo:b', i => { i.damage = 2; i.missing(1); i.damage = 8 });
            e.modify('demo:a', i => i.damage = 7);
        });
        ItemEvents.modification(e => e.modify('demo:a', i => i.nameKey = 'next'));";
    let mut globals = Globals::default();
    let listener = register("startup:test", src, &mut globals).unwrap().unwrap();
    let mut errors = Vec::new();
    let changes = post_with(vec![listener], &globals, &registry.methods, |e| errors.push(e));
    assert_eq!(errors.len(), 2);
    assert!(errors[0].contains("demo:a.extension: bad argument"));
    assert!(errors[1].contains("unsupported ItemModifications operation missing"));
    assert_eq!(*PREPARED.lock().unwrap(), ["demo:a:build(x => x === 'a')", "demo:b:build(x => x === 'a')",
        "demo:a:second", "demo:a:bad"]);
    assert!(APPLIED.lock().unwrap().is_empty());
    assert_eq!(changes.name_keys(), HashSet::from(["first".into(), "next".into()]));
    let mut a = Map::new();
    let mut b = Map::new();
    changes.apply("demo:b", &mut b);
    changes.apply("demo:a", &mut a);
    changes.apply("demo:a", &mut a);
    assert_eq!(a["minecraft:max_damage"], 9);
    assert!(!a.contains_key("minecraft:damage"));
    assert_eq!(b["minecraft:damage"], 2);
    assert!(!b.contains_key("minecraft:max_damage"));
    assert_eq!(*APPLIED.lock().unwrap(), ["demo:b:build(x => x === 'a')", "demo:a:second"]);
}
