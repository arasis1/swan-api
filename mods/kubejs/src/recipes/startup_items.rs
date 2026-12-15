//! StartupEvents.registry("item"). Parse data without executing JavaScript.
//! A declaration stays with its manifest owner, including any deferred food callback.
use super::{Cursor, Error, arrays::{Bindings, Element}, event::resource_id, function_decls::scan};
use mod_api::{Item, Rarity, Tag};
use std::collections::HashMap;
use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::{LazyLock, Mutex};
use crate::ItemModificationAction;

pub mod ownership;

type Prepare = fn(&str, &str) -> Result<ItemModificationAction, String>;
type Methods = HashMap<&'static str, Prepare>;
static METHODS: LazyLock<Mutex<Option<Methods>>> = LazyLock::new(|| Mutex::new(Some(Methods::new())));

/// Register a fluent replacement during Hooks::register. The pure preparation
/// receives the normalized ID and raw argument text. Only the last action per
/// method runs, once at actual defaults, before ItemEvents.modification edits.
pub fn register_item_builder_operation(name: &'static str, prepare: Prepare) -> Result<(), String> {
    add_method(&mut METHODS.lock().unwrap(), name, prepare)
}

fn add_method(methods: &mut Option<Methods>, name: &'static str, prepare: Prepare) -> Result<(), String> {
    let methods = methods.as_mut().ok_or_else(|| format!("late ItemBuilder operation {name}"))?;
    if matches!(name, "" | "maxStackSize" | "maxDamage" | "rarity" | "fireResistant" | "glow" | "food" | "unstackable")
        || methods.contains_key(name) {
        return Err(format!("invalid or duplicate ItemBuilder operation {name}"));
    }
    methods.insert(name, prepare);
    Ok(())
}

#[derive(Default)]
struct Actions(Mutex<Vec<(String, ItemModificationAction)>>);

impl std::fmt::Debug for Actions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.lock().unwrap().iter().map(|(name, _)| name)).finish()
    }
}

#[derive(Debug)]
pub struct StartupItem {
    pub id: String,
    pub location: String,
    pub line: usize,
    pub food_callback: Option<String>,
    max_stack_size: i32,
    max_damage: i32,
    rarity: Option<Rarity>,
    fire_resistant: bool,
    glow: bool,
    actions: Actions,
}

impl StartupItem {
    fn new(c: &Cursor<'_>, location: &str, raw: String) -> Result<Self, Error> {
        let id = if raw.contains(':') { raw } else { format!("kubejs:{raw}") };
        if !resource_id(&id) || id.split([':', '/']).any(|s| matches!(s, "" | "." | "..")) {
            return Err(c.error(format!("invalid item ID {id}")));
        }
        Ok(Self {
            id, location: location.into(), line: c.line(), food_callback: None,
            max_stack_size: -1, max_damage: 0, rarity: None, fire_resistant: false, glow: false,
            actions: Actions::default(),
        })
    }

    pub(crate) fn owned_by<'a>(&self, owner: &str, mut namespaces: impl Iterator<Item = &'a str>) -> bool {
        self.id.split_once(':').is_some_and(|(ns, _)| ns == owner || namespaces.any(|n| n == ns))
    }

    pub(crate) fn has_actions(&self) -> bool { !self.actions.0.lock().unwrap().is_empty() }

    pub(crate) fn publish(&self) {
        let actions = std::mem::take(&mut *self.actions.0.lock().unwrap());
        for (_, action) in actions { action(); }
    }

    /// A basic declaration only. Never silently discard a food builder.
    pub fn declaration(&self) -> Result<Item, String> {
        if self.food_callback.is_some() {
            return Err(format!("{}:{}: {} requires food builder support", self.location, self.line, self.id));
        }
        // Plain vanilla item with no tool, use or food properties.
        let mut item = Item::new(&self.id, "minecraft:stick");
        item.rarity = self.rarity.clone();
        if self.max_damage > 0 {
            item.max_stack_size = Some(1);
            item.components.push(("minecraft:max_damage".into(), Some(Tag::Int(self.max_damage))));
            item.components.push(("minecraft:damage".into(), Some(Tag::Int(0))));
        } else if self.max_stack_size != -1 {
            if !(1..=99).contains(&self.max_stack_size) {
                return Err(format!("{}:{}: invalid stack size for {}", self.location, self.line, self.id));
            }
            item.max_stack_size = Some(self.max_stack_size as u8);
        }
        if self.fire_resistant {
            let types = Tag::String("#minecraft:is_fire".into());
            item.components.push(("minecraft:damage_resistant".into(),
                Some(Tag::Compound([("types".into(), types)].into_iter().collect()))));
        }
        // ItemMixin.isFoil only overrides the normal foil result for true.
        if self.glow {
            item.components.push(("minecraft:enchantment_glint_override".into(), Some(Tag::Byte(1))));
        }
        Ok(item)
    }

    fn set(&mut self, c: &Cursor<'_>, method: &str, arg: Element) -> Result<(), Error> {
        let invalid = || c.error(format!("invalid or unsupported item builder call {method}"));
        match (method, arg) {
            ("maxStackSize", Element::Integer(v)) => self.max_stack_size = v.try_into().map_err(|_| invalid())?,
            ("maxDamage", Element::Integer(v)) => self.max_damage = v.try_into().map_err(|_| invalid())?,
            ("rarity", Element::Text(v)) => self.rarity = Some(match v.to_ascii_lowercase().as_str() {
                "common" => Rarity::Common,
                "uncommon" => Rarity::Uncommon,
                "rare" => Rarity::Rare,
                "epic" => Rarity::Epic,
                _ => return Err(invalid()),
            }),
            ("fireResistant", Element::Bool(v)) => self.fire_resistant = v,
            ("glow", Element::Bool(v)) => self.glow = v,
            ("food", Element::Expression(f)) => self.food_callback = Some(format!("({}) => {{{}}}", f.parameters.join(", "), f.body)),
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

fn argument(c: &mut Cursor<'_>) -> Result<Element, Error> {
    c.skip()?;
    if c.remaining().starts_with('(') {
        let param = c.callback_receiver()?;
        c.expect("{")?;
        let start = c.pos;
        scan(c, Some('}'))?;
        return Ok(Element::Expression(std::sync::Arc::new(super::listeners::Function {
            parameters: vec![param], body: c.source[start..c.pos - 1].into(), first_line: c.line(),
        })));
    }
    c.static_element(false, 0)
}

fn array(c: &mut Cursor<'_>) -> Result<Vec<Element>, Error> {
    let mut rows = Vec::new();
    while !c.eat("]")? {
        if rows.len() >= 65536 { return Err(c.error("too many item rows")); }
        if c.eat("{")? {
            let mut fields = Vec::new();
            while !c.eat("}")? {
                let key = if c.remaining().starts_with(['"', '\'']) { c.string()? } else { c.ident()? };
                if fields.len() >= 256 || key == "__proto__" || fields.iter().any(|(k, _)| k == &key) {
                    return Err(c.error("unsupported or duplicate item field"));
                }
                c.expect(":")?;
                fields.push((key, argument(c)?));
                if !c.eat(",")? { c.expect("}")?; break; }
            }
            rows.push(Element::Object(fields));
        } else {
            rows.push(c.static_element(false, 0)?);
        }
        if !c.eat(",")? { c.expect("]")?; break; }
    }
    Ok(rows)
}

fn chain(c: &mut Cursor<'_>, item: &mut StartupItem, methods: &Methods) -> Result<(), Error> {
    loop {
        let before = c.pos;
        if !c.eat(".")? { c.pos = before; return Ok(()); }
        let method = c.ident()?;
        c.expect("(")?;
        if let Some(prepare) = methods.get(method.as_str()) {
            let start = c.pos;
            scan(c, Some(')'))?;
            let action = prepare(&item.id, &c.source[start..c.pos - 1])
                .map_err(|reason| c.error(format!("{}.{method}: {reason}", item.id)))?;
            let actions = item.actions.0.get_mut().unwrap();
            actions.retain(|(name, _)| name != &method);
            actions.push((method, action));
        } else if c.eat(")")? {
            match method.as_str() {
                "unstackable" => item.max_stack_size = 1,
                "fireResistant" => item.fire_resistant = true,
                _ => return Err(c.error(format!("unsupported no-argument item method {method}"))),
            }
        } else {
            let arg = argument(c)?;
            c.expect(")")?;
            item.set(c, &method, arg)?;
        }
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    methods: Methods,
    items: Vec<StartupItem>,
    seen: HashMap<String, usize>,
}

impl Registry {
    pub(crate) fn startup() -> Self {
        Self { methods: METHODS.lock().unwrap().take().unwrap_or_default(), ..Self::default() }
    }

    #[cfg(test)]
    pub(crate) fn with_methods(methods: Methods) -> Self {
        Self { methods, ..Self::default() }
    }
    pub(crate) fn into_items(self) -> Vec<StartupItem> { self.items }

    pub(crate) fn collect(&mut self, location: &str, source: &str, report: &mut impl FnMut(String)) {
        let start = self.items.len();
        if let Err(e) = compile_file(location, source, self, report) {
            // Unsupported syntax still rejects the file. A duplicate is a runtime
            // listener exception and is handled separately inside compile_file.
            for item in self.items.drain(start..) { self.seen.remove(&item.id); }
            report(format!("{location}:{}: {}", e.line, e.message));
        }
    }
}

struct Listener<'a> {
    event: String,
    location: &'a str,
    arrays: &'a HashMap<String, Vec<Element>>,
    registry: &'a mut Registry,
    file_start: usize,
}

impl Listener<'_> {
    fn body(&mut self, c: &mut Cursor<'_>, nested: bool) -> Result<ControlFlow<Error>, Error> {
        let block = c.eat("{")?;
        let mut locals = HashMap::<String, usize>::new();
        loop {
            if block && c.eat("}")? { return Ok(Continue(())); }
            let mut name = c.ident()?;
            let mut active = true;
            if name == "if" {
                c.expect("(")?;
                let obj = c.ident()?;
                c.expect(".")?;
                let key = c.ident()?;
                c.parts(&["!==", "undefined", ")"])?;
                active = c.field(&obj, &key)?.is_some();
                name = c.ident()?;
            }
            let mut binding = None;
            if matches!(name.as_str(), "let" | "const" | "var") {
                let key = c.ident()?;
                if key == self.event || locals.contains_key(&key) || !active {
                    return Err(c.error("invalid item builder binding"));
                }
                binding = Some(key);
                c.expect("=")?;
                name = c.ident()?;
            }
            if name == self.event && active {
                c.parts(&[".", "create", "("])?;
                let id = c.string_value()?;
                c.expect(")")?;
                let mut item = StartupItem::new(c, self.location, id)?;
                // RegistryKubeEvent.addBuilder throws before the duplicate's chain runs.
                if let Some(&index) = self.registry.seen.get(&item.id) {
                    let first = &self.registry.items[index];
                    return Ok(Break(c.error(format!(
                        "duplicate {} (first at {}:{}), item registry listener aborted",
                        item.id, first.location, first.line
                    ))));
                }
                chain(c, &mut item, &self.registry.methods)?;
                let index = self.registry.items.len();
                if index - self.file_start >= 65536 { return Err(c.error("too many item declarations")); }
                if let Some(key) = binding { locals.insert(key, index); }
                self.registry.seen.insert(item.id.clone(), index);
                self.registry.items.push(item);
            } else if let Some(&index) = locals.get(&name) {
                if binding.is_some() { return Err(c.error("unsupported builder alias")); }
                if c.eat("=")? && c.ident()? != name { return Err(c.error("expected same builder")); }
                c.skip()?;
                if !c.remaining().starts_with('.') { return Err(c.error("expected builder method")); }
                if active {
                    chain(c, &mut self.registry.items[index], &self.registry.methods)?;
                } else {
                    c.expect(".")?;
                    c.ident()?;
                    c.expect("(")?;
                    scan(c, Some(')'))?;
                }
            } else if !nested && active && binding.is_none() && self.arrays.contains_key(&name) {
                c.parts(&[".", "forEach", "("])?;
                let param = c.callback_receiver()?;
                if param == self.event { return Err(c.error("shadowed registry event")); }
                let start = c.pos;
                let rows = &self.arrays[&name];
                if rows.is_empty() {
                    c.expect("{")?;
                    scan(c, Some('}'))?;
                }
                for row in rows {
                    c.pos = start;
                    c.binding = Some(Bindings::from([(param.clone(), row.clone())]));
                    if let Break(e) = self.body(c, true)? { return Ok(Break(e)); }
                }
                c.binding = None;
                c.expect(")")?;
            } else {
                return Err(c.error(format!("unsupported item registry statement {name}")));
            }
            if !block { return Ok(Continue(())); }
            c.statement_end()?;
        }
    }
}

fn compile_file(location: &str, source: &str, registry: &mut Registry, report: &mut impl FnMut(String))
    -> Result<(), Error>
{
    if !source.contains("StartupEvents") || !source.contains("registry") { return Ok(()); }
    let mut c = Cursor::new(source);
    let mut events = Vec::new();
    let mut declarations = Vec::new();
    loop {
        if c.eat(";")? { continue; }
        if c.remaining().is_empty() { break; }
        let start = c.pos;
        if c.eat("StartupEvents")? && c.eat(".")? && c.eat("registry")? && c.eat("(")? {
            c.skip()?;
            if c.remaining().starts_with(['"', '\'', '`']) && matches!(c.string()?.as_str(), "item" | "minecraft:item") {
                c.expect(",")?;
                events.push(c.pos);
            }
        } else {
            c.pos = start;
            if matches!(c.ident().as_deref(), Ok("const" | "let" | "var")) {
                let name = c.ident()?;
                if c.eat("=")? && c.eat("[")? { declarations.push((name, c.pos)); }
            }
        }
        c.pos = start;
        scan(&mut c, None)?;
    }
    if events.is_empty() { return Ok(()); }
    let mut arrays = HashMap::new();
    for (name, pos) in declarations {
        c.pos = pos;
        if arrays.insert(name, array(&mut c)?).is_some() {
            return Err(c.error("duplicate startup array"));
        }
        c.statement_end()?;
    }
    let file_start = registry.items.len();
    for pos in events {
        c.pos = pos;
        c.binding = None;
        let event = c.callback_receiver()?;
        let mut listener = Listener { event, location, arrays: &arrays, registry, file_start };
        if let Break(e) = listener.body(&mut c, false)? {
            // EventHandlerContainer.handle logs the exception and advances to child.
            report(format!("{location}:{}: {}", e.line, e.message));
            continue;
        }
        c.expect(")")?;
        c.statement_end()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(location: &str, source: &str) -> Result<Vec<StartupItem>, Error> {
        let mut registry = Registry::default();
        compile_file(location, source, &mut registry, &mut |msg| panic!("{msg}"))?;
        Ok(registry.into_items())
    }

    #[test]
    fn optional_builder_methods_validate_before_publication() {
        fn prepare(_: &str, arg: &str) -> Result<ItemModificationAction, String> {
            if arg == "bad" { return Err("invalid argument".into()); }
            Ok(Box::new(|| panic!("unpublished action")))
        }
        let mut methods = Some(Methods::new());
        add_method(&mut methods, "custom", prepare).unwrap();
        for name in ["", "custom", "food", "glow", "unstackable", "maxDamage"] {
            assert!(add_method(&mut methods, name, prepare).is_err());
        }
        let mut registry = Registry::with_methods(methods.take().unwrap());
        assert!(add_method(&mut methods, "late", prepare).is_err());
        let mut errors = Vec::new();
        registry.collect("bad.js", "StartupEvents.registry('item', e => {
            e.create('a').custom(ok); e.create('b').custom(bad)
        })", &mut |msg| errors.push(msg));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("kubejs:b.custom: invalid argument"));
        assert!(registry.items.is_empty());
        registry.collect("ok.js", "StartupEvents.registry('item', e => e.create('a').custom(ok))",
            &mut |msg| panic!("{msg}"));
        assert_eq!(registry.items.len(), 1);
        assert!(compile("absent", "StartupEvents.registry('item', e => e.create('a').custom(ok))").is_err());
    }

    #[test]
    fn defaults_and_ownership() {
        let rows = compile("example", r#"
            // StartupEvents.registry('item', e => e.create('ignored'))
            StartupEvents.registry("fluid", e => e.create("water"))
            StartupEvents.registry("item", e => {
                e.create("a/b")
                e.create("other:c").maxStackSize(3).unstackable().maxStackSize(5).glow(false)
            })
        "#).unwrap();
        assert_eq!(rows.len(), 2);
        let plain = rows[0].declaration().unwrap();
        assert_eq!(plain.id, "kubejs:a/b");
        assert!(plain.components.is_empty() && plain.rarity.is_none() && plain.max_stack_size.is_none());
        assert!(!rows[1].owned_by("kubejs", std::iter::empty()));
        assert!(rows[1].owned_by("owner", ["other"].into_iter()));
        let other = rows[1].declaration().unwrap();
        assert_eq!(other.max_stack_size, Some(5));
        assert!(other.components.is_empty());
    }

    #[test]
    fn properties_and_callbacks() {
        let rows = compile("example", r#"
            const entries = [{key:'a',lit:true},{key:'b',meal:(f)=>{f.nutrition(1)}}]
            StartupEvents.registry('item', event => {
                entries.forEach((x) => {
                    let i = event.create(`demo:${x.key}`)
                    if (x.lit !== undefined) i = i.glow(x.lit)
                    if (x.meal !== undefined) i = i.food(x.meal)
                })
                event.create('tool').maxDamage(40).maxStackSize(32).rarity('epic').fireResistant()
            })
        "#).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, "demo:a");
        assert_eq!(rows[0].declaration().unwrap().components[0].1, Some(Tag::Byte(1)));
        assert!(rows[1].food_callback.as_ref().unwrap().contains("nutrition"));
        assert!(rows[1].declaration().is_err());
        let item = rows[2].declaration().unwrap();
        assert_eq!(item.max_stack_size, Some(1));
        assert_eq!(item.rarity, Some(Rarity::Epic));
        assert_eq!(item.components[0].1, Some(Tag::Int(40)));
        assert_eq!(item.components[2].0, "minecraft:damage_resistant");
    }

    #[test]
    fn invalid_input_returns_no_prefix() {
        for bad in ["e.create('Bad')", "e.create('a:../b')", "e.create('b','other')", "e.create('b').unknown()"] {
            assert!(compile("example", &format!("StartupEvents.registry('item', e=>{{e.create('ok'); {bad}}})")).is_err());
        }
    }

    #[test]
    fn supplied_startup_fixture() {
        let Some(path) = std::env::var_os("KJS_ITEM_FIXTURE") else { return };
        let source = std::fs::read_to_string(path).unwrap();
        let rows = compile("fixture", &source).unwrap();
        let ids: std::collections::HashSet<_> = rows.iter().map(|r| &r.id).collect();
        assert_eq!(ids.len(), rows.len());
        for row in &rows {
            if row.food_callback.is_none() { row.declaration().unwrap(); }
        }
        let counts = format!("{}/{}/{}", rows.len(),
            rows.iter().filter(|r| r.food_callback.is_some()).count(),
            rows.iter().filter(|r| r.owned_by("kubejs", std::iter::empty())).count());
        assert_eq!(counts, std::env::var("KJS_ITEM_EXPECTED_COUNTS").unwrap());
    }
}
