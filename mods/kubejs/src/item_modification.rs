//! Startup ItemEvents.modification.

use crate::recipes::Globals;
use mod_api::serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Changes(HashMap<String, Vec<Edit>>);

#[derive(Clone, Debug)]
enum Edit {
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
    Ok(Some(Listener { location, locals, callbacks }))
}

pub(super) fn post(listeners: Vec<Listener<'_>>, globals: &Globals, mut report: impl FnMut(String)) -> Changes {
    let mut changes = Changes::default();
    for Listener { location, mut locals, callbacks } in listeners {
        for (event, body) in callbacks {
            let mut pending = Vec::new();
            let mut diagnostic = |message: String| report(format!("{location}: {message}"));
            match Parser(&body).calls(event, globals, &mut locals, &mut pending, false) {
                Ok(()) => for (id, edits) in pending {
                    changes.0.entry(id).or_default().extend(edits);
                },
                Err(e) => diagnostic(e),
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

    fn calls(&mut self, event: &str, globals: &Globals, locals: &mut Locals<'a>,
        pending: &mut Vec<(String, Vec<Edit>)>, nested: bool)
        -> Result<(), String>
    {
        while !self.0.is_empty() {
            if self.eat(";") { continue; }
            if self.eat(event) {
                self.expect(".")?;
                self.expect("modify")?;
                self.expect("(")?;
                let selector = self.value(globals, locals)?;
                self.expect(",")?;
                let (item, body) = self.callback()?;
                let edits = Parser(&body).edits(item, globals, locals)?;
                let ids = selector.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(&selector));
                let mut seen = HashSet::new();
                for id in ids {
                    let id = id.as_str().ok_or("expected item id")?;
                    if id.starts_with('#') { return Err(format!("tag predicates unavailable at startup: {id}")); }
                    let id = if id.contains(':') { id.to_owned() } else { format!("minecraft:{id}") };
                    mod_api::Identifier::parse(&id).map_err(|_| format!("unsupported ItemPredicate {id}"))?;
                    if seen.insert(id.clone()) { pending.push((id, edits.clone())); }
                }
            } else {
                if nested { return Err("unsupported nested forEach".into()); }
                let list = self.value(globals, locals)?;
                self.expect(".")?;
                self.expect("forEach")?;
                self.expect("(")?;
                let (param, body) = self.callback()?;
                if param == event { return Err("shadowed event binding".into()); }
                let old = locals.remove(param);
                for value in list.as_array().ok_or("forEach requires an array")? {
                    locals.insert(param, value.clone());
                    Parser(&body).calls(event, globals, locals, pending, true)?;
                }
                locals.remove(param);
                if let Some(value) = old { locals.insert(param, value); }
            }
            self.eat(";");
        }
        Ok(())
    }

    fn edits(&mut self, item: &str, globals: &Globals, locals: &Locals<'a>) -> Result<Vec<Edit>, String> {
        let mut out = Vec::new();
        while !self.0.is_empty() {
            if self.eat(";") { continue; }
            self.expect(item)?;
            self.expect(".")?;
            let name = self.next()?;
            let call = self.eat("(");
            if !call { self.expect("=")?; }
            let value = self.value(globals, locals)?;
            let int = || value.as_i64().and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| format!("{name} requires an integer"));
            match (name, call) {
                ("maxDamage", false) | ("setMaxDamage", true) => out.push(Edit::Int("minecraft:max_damage", int()?)),
                ("maxStackSize", false) | ("setMaxStackSize", true) => out.push(Edit::Int("minecraft:max_stack_size", int()?)),
                ("damage", false) | ("setDamage", true) => out.push(Edit::Int("minecraft:damage", int()?)),
                ("repairCost", false) | ("setRepairCost", true) => out.push(Edit::Int("minecraft:repair_cost", int()?)),
                ("setFood", true) => {
                    self.expect(",")?;
                    let saturation = self.value(globals, locals)?.as_f64().ok_or("expected food saturation")? as f32;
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
        Ok(out)
    }
}
