use crate::native::{self, literal, tokens};
use curios::{extensions, slots::{DropRule, validation::EquipResult}};
use kubejs::{bindings::{BindingRegistry, Plugin}, server_events::{BoundListener, Program}, recipes::{Globals, listeners::Function}};
use mod_api::{Flow, Host, ItemStack};
use std::sync::{Arc, Once};

#[derive(Clone, Copy, PartialEq)]
enum Kind { Equip, Unequip, Drops, Rules }

struct Handler {
    kind: Kind,
    body: Vec<Statement>,
}

enum Statement {
    If(Condition, Vec<Statement>, Vec<Statement>),
    Set(EquipResult),
    Return,
    Cancel,
    Success,
    Clear,
    Override(String, DropRule),
}

#[derive(Debug)]
pub(super) enum Condition {
    Constant(bool),
    Or(Vec<Self>),
    And(Vec<Self>),
    Not(Box<Self>),
    Item(String),
    Slot(String),
    Index(i64),
    Cosmetic,
    Visible,
    Result(Option<EquipResult>),
    Source(String),
    Hit,
    Empty,
    OverridesEmpty,
    Player,
    Slots(InventoryLookup, usize),
    Equipped(InventoryLookup, usize, String),
}

type InventoryLookup = fn(mod_api::EntityRef, &mut dyn FnMut(&curios::equipment::Inventory));

fn active(wearer: mod_api::EntityRef, visit: &mut dyn FnMut(&curios::equipment::Inventory)) {
    extensions::with_active_inventory(wearer, visit);
}

static PLUGIN: Plugin = Plugin {
    owner: crate::ids::MOD_ID,
    register_bindings: |scope| {
        use kubejs::bindings::NativeClass;
        scope.add_class("net.neoforged.neoforge.common.util.TriState", NativeClass::new(())
            .constant("TRUE", EquipResult::True)
            .constant("FALSE", EquipResult::False)
            .constant("DEFAULT", EquipResult::Default));
        scope.add("CuriosApi", Some(active as InventoryLookup));
        type Builder = fn(&str, &str) -> Result<crate::capability::Capability, String>;
        scope.add("CuriosJSCapabilityBuilder", Some(crate::capability::attachment as Builder));
    },
};

// Resolve host data only if a short-circuited condition actually needs it.
#[derive(Default)]
pub(super) struct Event<'a> {
    stack: Option<(&'a dyn Host, &'a ItemStack)>,
    wearer: Option<(&'a dyn Host, mod_api::EntityRef)>,
    slot: &'a str,
    index: i64,
    cosmetic: bool,
    visible: bool,
    result: Option<EquipResult>,
    source: Option<&'a str>,
    hit: bool,
    empty: bool,
    clear: bool,
    overrides: Vec<curios::death::Override>,
}

impl<'a> Event<'a> {
    pub(super) fn target(host: &'a dyn Host,
        test: &curios::slots::validation::SlotResult<'a, mod_api::EntityRef, ItemStack>) -> Self {
        Self {
            stack: Some((host, test.stack)), wearer: test.entity.map(|w| (host, *w)),
            slot: test.id, index: test.index.into(), cosmetic: test.cosmetic,
            visible: test.visible, ..Default::default()
        }
    }

    pub(super) fn slot(ctx: curios::equipment::Context<'a>, source: Option<&'a str>, hit: bool) -> Self {
        Self { slot: ctx.id, index: ctx.index as i64, cosmetic: ctx.cosmetic,
            visible: ctx.visible, source, hit, ..Default::default() }
    }

    pub(super) fn equipped(host: &'a dyn Host, wearer: mod_api::EntityRef,
        ctx: curios::equipment::Context<'a>, stack: Option<&'a ItemStack>,
        source: Option<&'a str>, hit: bool) -> Self {
        Self { stack: stack.map(|s| (host, s)), wearer: Some((host, wearer)), ..Self::slot(ctx, source, hit) }
    }
}

impl Condition {
    pub(super) fn matches(&self, e: &Event<'_>) -> bool {
        self.evaluate(e).unwrap_or(false)
    }

    fn evaluate(&self, e: &Event<'_>) -> Option<bool> {
        Some(match self {
            Self::Constant(value) => *value,
            Self::Or(v) => v.iter().try_fold(false, |a, c| Some(a || c.evaluate(e)?))?,
            Self::And(v) => v.iter().try_fold(true, |a, c| Some(a && c.evaluate(e)?))?,
            Self::Not(c) => !c.evaluate(e)?,
            Self::Slots(lookup, _) | Self::Equipped(lookup, _, _) => {
                let (host, wearer) = e.wearer?;
                let mut value = None;
                lookup(wearer, &mut |inv| {
                    value = Some(match self {
                        Self::Slots(_, n) => inv.handlers().map(|(_, n)| n).sum::<usize>() == *n,
                        Self::Equipped(_, i, id) =>
                            native::slot_id(host, native::equipped_slots(inv).nth(*i).flatten()) == *id,
                        _ => unreachable!(),
                    });
                });
                value?
            }
            Self::Item(id) => e.stack.is_some_and(|(h,s)| s.item().id(h).to_string() == *id),
            Self::Slot(id) => e.slot == id,
            Self::Index(i) => e.index == *i,
            Self::Cosmetic => e.cosmetic,
            Self::Visible => e.visible,
            Self::Result(r) => e.result == *r,
            Self::Source(id) => e.source == Some(id.as_str()),
            Self::Hit => e.hit,
            Self::Empty => e.empty,
            Self::OverridesEmpty => e.overrides.is_empty(),
            Self::Player => e.wearer.is_some_and(|(h,w)| w.kind(h)
                .is_some_and(|k| k.id(h).to_string() == "minecraft:player")),
        })
    }
}

enum Exit { Return, Cancel, Success }

impl Event<'_> {
    fn run(&mut self, body: &[Statement]) -> Option<Exit> {
        for statement in body {
            match statement {
                Statement::If(test, yes, no) => {
                    let Some(matches) = test.evaluate(self) else { return Some(Exit::Return) };
                    let branch = if matches { yes } else { no };
                    if let Some(exit) = self.run(branch) { return Some(exit); }
                }
                Statement::Set(value) => self.result = Some(*value),
                Statement::Return => return Some(Exit::Return),
                Statement::Cancel => return Some(Exit::Cancel),
                Statement::Success => return Some(Exit::Success),
                Statement::Clear => {
                    self.clear = true;
                    self.empty = true;
                }
                Statement::Override(id, rule) => {
                    let id = id.clone();
                    self.overrides.push((Box::new(move |host, stack|
                        stack.item().id(host).to_string() == id), *rule));
                }
            }
        }
        None
    }

    fn drop_rules(&mut self, programs: Vec<Program>) -> Vec<curios::death::Override> {
        let _ = self.dispatch(Kind::Rules, programs);
        // 1.0.4 posts a wrapper with its own list and never copies it back.
        // Curios appends the returned entries to the raw event's overrides.
        Vec::new()
    }

    fn dispatch(&mut self, kind: Kind, programs: Vec<Program>) -> Flow {
        for program in programs {
            let Some(h) = program.downcast_ref::<Handler>() else { continue };
            if h.kind != kind { continue; }
            match self.run(&h.body) {
                Some(Exit::Cancel) => return Flow::Cancel,
                Some(Exit::Success) => break,
                Some(Exit::Return) | None => {}
            }
        }
        Flow::Continue
    }
}

pub(crate) fn result(value: &str) -> Result<EquipResult, String> {
    match value {
        "true" | "TRUE" => Ok(EquipResult::True),
        "false" | "FALSE" => Ok(EquipResult::False),
        "default" | "DEFAULT" => Ok(EquipResult::Default),
        _ => Err(format!("invalid TriState {value}")),
    }
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    Event(Kind, &'a Globals),
    Capability { stack: &'a str, source: Option<&'a str>, hit: Option<&'a str> },
}

pub(super) fn predicate<'a>(rest: &'a [&'a str], receiver: &'a str, stack: &'a str,
    source: Option<&'a str>, hit: Option<&'a str>) -> Result<(Condition, &'a [&'a str]), String> {
    let mut parser = Parser { rest, receiver, scope: Scope::Capability { stack, source, hit }, api: None };
    let condition = parser.condition(0)?;
    parser.expect(")")?;
    Ok((condition, parser.rest))
}

struct Parser<'a> {
    rest: &'a [&'a str],
    receiver: &'a str,
    scope: Scope<'a>,
    api: Option<InventoryLookup>,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, token: &str) -> bool {
        if self.rest.first() != Some(&token) { return false; }
        self.rest = &self.rest[1..];
        true
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.eat(token) { Ok(()) } else { Err(format!("expected {token}, found {:?}", self.rest.first())) }
    }

    fn next(&mut self) -> Result<&'a str, String> {
        let (word, tail) = self.rest.split_first().ok_or("incomplete Curios callback")?;
        self.rest = tail;
        Ok(word)
    }

    fn string(&mut self) -> Result<String, String> {
        let token = self.next()?;
        let Scope::Event(_, globals) = self.scope else { return literal(token) };
        if token != "global" || self.receiver == "global" { return literal(token); }
        self.expect(".")?;
        let mut path = vec![self.next()?];
        while self.eat(".") { path.push(self.next()?); }
        globals.literal(&path)?.as_str().map(str::to_owned).ok_or("expected global string".into())
    }

    fn equip(&self) -> bool { matches!(self.scope, Scope::Event(Kind::Equip | Kind::Unequip, _)) }

    fn condition(&mut self, depth: usize) -> Result<Condition, String> {
        let mut alternatives = Vec::new();
        loop {
            let mut terms = vec![self.atom(depth)?];
            while self.eat("&&") { terms.push(self.atom(depth)?); }
            alternatives.push(if terms.len() == 1 { terms.pop().unwrap() } else { Condition::And(terms) });
            if !self.eat("||") { break; }
        }
        Ok(if alternatives.len() == 1 { alternatives.pop().unwrap() } else { Condition::Or(alternatives) })
    }

    fn atom(&mut self, depth: usize) -> Result<Condition, String> {
        if depth > 64 { return Err("Curios condition nesting limit".into()); }
        if self.eat("!") {
            let grouped = self.rest.first() == Some(&"(");
            let inner = self.atom(depth+1)?;
            if !grouped && matches!(inner, Condition::Slot(_) | Condition::Index(_) |
                Condition::Item(_) | Condition::Result(_) | Condition::Source(_) | Condition::Not(_)) {
                return Err("parenthesize the negated comparison".into());
            }
            return Ok(Condition::Not(Box::new(inner)));
        }
        if self.eat("(") {
            let c = self.condition(depth+1)?;
            self.expect(")")?;
            return Ok(c);
        }
        if self.eat("true") { return Ok(Condition::Constant(true)); }
        if self.eat("false") { return Ok(Condition::Constant(false)); }
        if let Scope::Capability { stack, source, hit } = self.scope {
            if hit.is_some_and(|name| self.eat(name)) { return Ok(Condition::Hit); }
            if source.is_some_and(|name| self.eat(name)) { return self.damage_type(); }
            if self.eat(stack) {
                self.expect(".")?;
                self.expect("id")?;
                return self.comparison("stack");
            }
            self.expect(self.receiver)?;
            self.expect(".")?;
            return self.slot_field();
        }
        if self.equip() && self.receiver != "CuriosApi" && self.eat("CuriosApi") {
            let lookup = self.api.ok_or("missing or shadowed CuriosApi")?;
            for token in [".", "getCuriosInventory", "(", self.receiver, ".", "entity", ")", ".", "get", "(", ")"] {
                self.expect(token)?;
            }
            return self.inventory(lookup);
        }
        self.expect(self.receiver)?;
        self.expect(".")?;
        let field = self.next()?;
        match field {
            "entity" if self.equip() && matches!(self.rest, [".", "getEquippedCurios" | "equippedCurios", ..]) =>
                return self.inventory(active),
            "entity" => return self.player(),
            "recentlyHit" if !self.equip() => return Ok(Condition::Hit),
            "source" if !self.equip() => return self.damage_type(),
            "drops" | "overrides" if matches!((self.scope, field),
                (Scope::Event(Kind::Drops, _), "drops") | (Scope::Event(Kind::Rules, _), "overrides")) => {
                self.expect(".")?;
                self.expect("isEmpty")?;
                self.expect("(")?;
                self.expect(")")?;
                return Ok(if field == "overrides" { Condition::OverridesEmpty } else { Condition::Empty });
            }
            "stack" if self.equip() => {
                self.expect(".")?;
                self.expect("id")?;
            }
            "slotContext" if self.equip() => {
                self.expect(".")?;
                return self.slot_field();
            }
            "result" if self.equip() => {}
            _ => return Err(format!("unsupported Curios field {field}")),
        }
        self.comparison(field)
    }

    fn inventory(&mut self, lookup: InventoryLookup) -> Result<Condition, String> {
        self.expect(".")?;
        if self.eat("getEquippedCurios") {
            self.expect("(")?;
            self.expect(")")?;
        } else {
            self.expect("equippedCurios")?;
        }
        self.expect(".")?;
        let index = if self.eat("getStackInSlot") {
            self.expect("(")?;
            let index = self.next()?.parse().map_err(|_| "expected slot index")?;
            for token in [")", ".", "id"] { self.expect(token)?; }
            Some(index)
        } else {
            for token in ["getSlots", "(", ")"] { self.expect(token)?; }
            None
        };
        let negate = match self.next()? {
            "==" | "===" => false,
            "!=" | "!==" => true,
            op => return Err(format!("unsupported comparison {op}")),
        };
        let condition = match index {
            Some(i) => Condition::Equipped(lookup, i, self.string()?),
            None => Condition::Slots(lookup, self.next()?.parse().map_err(|_| "expected slot count")?),
        };
        Ok(if negate { Condition::Not(Box::new(condition)) } else { condition })
    }

    fn player(&mut self) -> Result<Condition, String> {
        self.expect(".")?;
        self.expect("isPlayer")?;
        self.expect("(")?;
        self.expect(")")?;
        Ok(Condition::Player)
    }

    fn damage_type(&mut self) -> Result<Condition, String> {
        self.expect(".")?;
        self.expect("typeHolder")?;
        self.expect("(")?;
        self.expect(")")?;
        self.expect(".")?;
        self.expect("getRegisteredName")?;
        self.expect("(")?;
        self.expect(")")?;
        self.comparison("source")
    }

    fn slot_field(&mut self) -> Result<Condition, String> {
        let field = self.next()?;
        if self.eat("(") { self.expect(")")?; }
        match field {
            "entity" if matches!(self.scope, Scope::Capability { .. }) => self.player(),
            "cosmetic" => Ok(Condition::Cosmetic),
            "visible" => Ok(Condition::Visible),
            "identifier" | "index" => self.comparison(field),
            _ => Err(format!("unknown slot field {field}")),
        }
    }

    fn comparison(&mut self, field: &str) -> Result<Condition, String> {
        let negate = match self.next()? {
            "===" | "==" => false,
            "!==" | "!=" => true,
            op => return Err(format!("unsupported comparison {op}")),
        };
        let c = match field {
            "stack" => Condition::Item(self.string()?),
            "identifier" => Condition::Slot(self.string()?),
            "index" => Condition::Index(self.next()?.parse().map_err(|_| "expected slot index")?),
            "result" if self.eat("null") => Condition::Result(None),
            "result" => Condition::Result(Some(result(&self.string()?)?)),
            "source" => Condition::Source(self.string()?),
            _ => unreachable!(),
        };
        Ok(if negate { Condition::Not(Box::new(c)) } else { c })
    }

    fn block(&mut self, depth: usize) -> Result<Vec<Statement>, String> {
        let mut body = Vec::new();
        while !self.rest.is_empty() && self.rest[0] != "}" {
            if !self.eat(";") { body.push(self.statement(depth)?); }
        }
        Ok(body)
    }

    fn branch(&mut self, depth: usize) -> Result<Vec<Statement>, String> {
        if !self.eat("{") { return Ok(vec![self.statement(depth)?]); }
        let body = self.block(depth)?;
        self.expect("}")?;
        Ok(body)
    }

    fn statement(&mut self, depth: usize) -> Result<Statement, String> {
        if depth > 64 { return Err("Curios block nesting limit".into()); }
        if self.eat("if") {
            self.expect("(")?;
            let test = self.condition(0)?;
            self.expect(")")?;
            let yes = self.branch(depth+1)?;
            let no = if self.eat("else") { self.branch(depth+1)? } else { Vec::new() };
            return Ok(Statement::If(test, yes, no));
        }
        let op = if self.eat("return") { Statement::Return } else {
            self.expect(self.receiver)?;
            self.expect(".")?;
            let method = self.next()?;
            if method == "result" && self.equip() {
                self.expect("=")?;
                Statement::Set(result(&self.string()?)?)
            } else {
                if method == "drops" {
                    self.expect(".")?;
                    self.expect("clear")?;
                }
                self.expect("(")?;
                let Scope::Event(kind, _) = self.scope else { return Err("expected event callback".into()) };
                let action = match (kind, method) {
                    (Kind::Equip | Kind::Unequip, "setResult") => Statement::Set(result(&self.string()?)?),
                    (Kind::Drops, "cancel") => Statement::Cancel,
                    (Kind::Drops, "success") => Statement::Success,
                    (Kind::Drops, "drops") => Statement::Clear,
                    (Kind::Rules, "addOverride") => {
                        let [var, "=>", obj, ".", "id", "===", id, ",", tail @ ..] = self.rest
                            else { return Err("expected item id predicate".into()) };
                        if var != obj { return Err("unbound item predicate".into()); }
                        self.rest = tail;
                        Statement::Override(literal(id)?, match self.string()?.to_ascii_uppercase().as_str() {
                            "ALWAYS_DROP" => DropRule::AlwaysDrop,
                            "ALWAYS_KEEP" => DropRule::AlwaysKeep,
                            "DESTROY" => DropRule::Destroy,
                            "DEFAULT" => DropRule::Default,
                            _ => return Err("invalid Curios drop rule".into()),
                        })
                    }
                    _ => return Err(format!("unsupported Curios operation {method}")),
                };
                self.expect(")")?;
                action
            }
        };
        if !self.rest.is_empty() && self.rest[0] != "}" { self.expect(";")?; }
        Ok(op)
    }
}

fn compile(event: &str, globals: &Globals, callback: &Function, api: Option<InventoryLookup>) -> Option<Result<Program, String>> {
    let name = event.strip_prefix("CuriosJSEvents.")?;
    Some((|| {
        let kind = match name {
            "canEquip" => Kind::Equip,
            "canUnequip" => Kind::Unequip,
            "drops" => Kind::Drops,
            "dropRules" => Kind::Rules,
            _ => return Err(format!("unsupported Curios event {name}")),
        };
        let [receiver] = callback.parameters.as_slice() else { return Err("expected one event".into()) };
        let words = tokens(&callback.body);
        let mut parser = Parser { rest: &words, receiver, scope: Scope::Event(kind, globals), api };
        let body = parser.block(0)?;
        if !parser.rest.is_empty() { return Err("unexpected closing brace".into()); }
        Ok(Arc::new(Handler { kind, body }) as Program)
    })())
}

static EVENTS: BoundListener = BoundListener {
    owner: crate::ids::MOD_ID,
    compile: |_, event, globals, callback, bindings: &BindingRegistry| {
        crate::properties::compile_js(event, globals, callback, bindings).or_else(||
            compile(event, globals, callback, bindings.get::<InventoryLookup>("CuriosApi").copied()))
    },
};

pub(super) fn current() -> Vec<Program> { EVENTS.current() }

pub fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        PLUGIN.register();
        EVENTS.register();
        extensions::register_can_equip(|host, test, previous| {
            let mut e = Event { result: Some(previous), ..Event::target(host, test) };
            let _ = e.dispatch(Kind::Equip, EVENTS.current());
            native::check(host, test, e.result.unwrap_or(previous))
        });
        extensions::register_can_unequip(|host, wearer, ctx, stack, previous| {
            let mut e = Event { result: previous, ..Event::equipped(host, wearer, ctx, stack, None, false) };
            let _ = e.dispatch(Kind::Unequip, EVENTS.current());
            e.result
        });
        extensions::register_curio_drops(|host, wearer, source, hit, drops| {
            let mut e = Event {
                wearer: Some((host, wearer)), source: Some(source.damage_type), hit,
                empty: drops.is_empty(), ..Default::default()
            };
            let flow = e.dispatch(Kind::Drops, EVENTS.current());
            if e.clear { drops.clear(); }
            flow
        });
        extensions::register_drop_rules(|host, wearer, source, hit| {
            let mut e = Event {
                wearer: Some((host, wearer)), source: Some(source.damage_type), hit, ..Default::default()
            };
            e.drop_rules(EVENTS.current())
        });
    });
}

#[test]
fn event_programs_are_complete() {
    use kubejs::recipes::{ServerRecipeIds, listeners::Registration};
    use EquipResult::{True, False, Default as Unset};
    register();
    let mut globals = Globals::default();
    globals.load_startup("global.slotName = 'ring';").unwrap();
    let read = |source: &str| -> Result<Vec<Program>, String> {
        let script = ServerRecipeIds::delegated_only().load_script(source.to_owned()).unwrap();
        script.bindings.into_iter().map(|b| {
            let Registration::Extension { event, callback } = b.registration else { panic!() };
            compile(&event, &globals, &callback, Some(active)).unwrap()
        }).collect()
    };
    let queries = read("
        CuriosJSEvents.canEquip(e => {
            if (e.entity.equippedCurios.getSlots() === 2 &&
                e.entity.getEquippedCurios().getStackInSlot(1).id === 'test:ring')
                e.result = 'false';
        });
        CuriosJSEvents.canUnequip(e => {
            if (CuriosApi.getCuriosInventory(e.entity).get().getEquippedCurios().getSlots() !== 1)
                e.result = 'true';
        });").unwrap();
    assert_eq!(queries.len(), 2);
    let mut absent = Event::default();
    absent.dispatch(Kind::Unequip, queries);
    assert_eq!(absent.result, None);
    let equip = read("
        CuriosJSEvents.canEquip(e => {
            if (e.slotContext.identifier === global.slotName && (e.slotContext.index() === 1 || e.slotContext.cosmetic)) {
                e.result = 'false';
                if (!e.slotContext.visible) return;
                e.setResult('true');
            }
        });
        CuriosJSEvents.canEquip(x => {
            if (x.result === 'TRUE' && !x.slotContext.cosmetic) x.result = 'default';
        });
        CuriosJSEvents.canUnequip(e => {
            if (e.stack.id === 'test:lock' && e.slotContext.identifier !== 'ring') {
                e.setResult('false'); return;
            }
            if (e.result === null || e.slotContext.index === 0 && e.slotContext.visible) e.setResult('false');
            else e.result = 'true';
        });").unwrap();
    let mut e = Event { slot: "ring", index: 1, result: Some(Unset), ..Event::default() };
    let _ = e.dispatch(Kind::Equip, equip.clone());
    assert_eq!(e.result, Some(False));
    e.visible = true;
    let _ = e.dispatch(Kind::Equip, equip.clone());
    assert_eq!(e.result, Some(Unset));
    e.cosmetic = true;
    let _ = e.dispatch(Kind::Equip, equip.clone());
    assert_eq!(e.result, Some(True));
    e.result = None;
    let _ = e.dispatch(Kind::Unequip, equip.clone());
    assert_eq!(e.result, Some(False));
    let _ = e.dispatch(Kind::Unequip, equip);
    assert_eq!(e.result, Some(True));

    let drops = read("
        CuriosJSEvents.drops(d => {
            if (!d.recentlyHit) d.success();
            if (!d.drops.isEmpty()) d.drops.clear();
        });
        CuriosJSEvents.drops(d => { if (d.recentlyHit && d.drops.isEmpty()) d.cancel(); });
        CuriosJSEvents.drops(d => { d.drops.clear(); });
        CuriosJSEvents.dropRules(d => { if (d.recentlyHit) d.addOverride(s => s.id === 'test:x', 'always_keep'); });
        CuriosJSEvents.dropRules(next => {
            if (!next.overrides.isEmpty()) next.addOverride(s => s.id === 'test:y', 'destroy');
        });
    ").unwrap();
    assert!(matches!(e.dispatch(Kind::Drops, drops.clone()), Flow::Continue));
    assert!(!e.clear);
    e.hit = true;
    assert!(matches!(e.dispatch(Kind::Drops, drops.clone()), Flow::Cancel));
    assert!(e.clear);
    let cancel = read("CuriosJSEvents.drops(d => { d.cancel(); d.drops.clear(); });
                       CuriosJSEvents.drops(d => { d.drops.clear(); });").unwrap();
    e.clear = false;
    assert!(matches!(e.dispatch(Kind::Drops, cancel), Flow::Cancel));
    assert!(!e.clear);
    let mut wrapper = Event { hit: true, ..Event::default() };
    let raw_additions = wrapper.drop_rules(drops.clone());
    assert!(raw_additions.is_empty());
    assert_eq!(wrapper.overrides.iter().map(|(_, rule)| *rule).collect::<Vec<_>>(),
        [DropRule::AlwaysKeep, DropRule::Destroy]);
    let mut next_death = Event::default();
    assert!(next_death.drop_rules(drops).is_empty());
    assert!(next_death.overrides.is_empty());
    assert!(read("CuriosJSEvents.canEquip(e => { e.result = 'bad'; });").is_err());
    assert!(read("CuriosJSEvents.drops(e => { e.cancel(); other(); });").is_err());
    assert!(read("CuriosJSEvents.canUnequip(e => { if (e.stack.id === 'test:lock') e.cancel(); });").is_err());

    let source_events = read("
        CuriosJSEvents.drops(d => {
            if (d.source.typeHolder().getRegisteredName() === 'minecraft:lava' && d.recentlyHit) d.cancel();
        });
        CuriosJSEvents.dropRules(d => {
            if (d.source.typeHolder().getRegisteredName() !== 'minecraft:out_of_world') {
                d.addOverride(s => s.id === 'test:x', 'always_keep');
            }
        });
    ").unwrap();
    let mut lava = Event { source: Some("minecraft:lava"), hit: true, ..Event::default() };
    assert!(matches!(lava.dispatch(Kind::Drops, source_events.clone()), Flow::Cancel));
    let mut fall = Event { source: Some("minecraft:fall"), hit: true, ..Event::default() };
    assert!(matches!(fall.dispatch(Kind::Drops, source_events.clone()), Flow::Continue));
    let mut unhit = Event { source: Some("minecraft:lava"), hit: false, ..Event::default() };
    assert!(matches!(unhit.dispatch(Kind::Drops, source_events.clone()), Flow::Continue));
    let mut rules_match = Event { source: Some("minecraft:lava"), ..Event::default() };
    assert!(rules_match.drop_rules(source_events.clone()).is_empty());
    assert_eq!(rules_match.overrides.iter().map(|(_, rule)| *rule).collect::<Vec<_>>(),
        [DropRule::AlwaysKeep]);
    let mut rules_skip = Event { source: Some("minecraft:out_of_world"), ..Event::default() };
    assert!(rules_skip.drop_rules(source_events).is_empty());
    assert!(rules_skip.overrides.is_empty());

    let booleans = read("CuriosJSEvents.drops(d => {
        if (false || !true) d.success();
        if ((true || false && false) && !false && !d.recentlyHit) d.cancel();
    });").unwrap();
    let mut death = Event::default();
    assert!(matches!(death.dispatch(Kind::Drops, booleans.clone()), Flow::Cancel));
    death.hit = true;
    assert!(matches!(death.dispatch(Kind::Drops, booleans), Flow::Continue));

    for invalid in [
        "CuriosJSEvents.canEquip(e => { if (true || e.recentlyHit) e.result = 'false'; });",
        "CuriosJSEvents.canUnequip(e => { if (false && unknownFlag) e.result = 'false'; });",
        "CuriosJSEvents.drops(d => { if (true === false) d.cancel(); });",
        "CuriosJSEvents.drops(d => { if ((true, false)) d.cancel(); });",
        "CuriosJSEvents.drops(d => { if (d.source.id === 'minecraft:lava') d.cancel(); });",
        "CuriosJSEvents.drops(d => { if (d.source.damageType === 'minecraft:lava') d.cancel(); });",
        "CuriosJSEvents.drops(d => { if (d.source.getMsgId() === 'lava') d.cancel(); });",
        "CuriosJSEvents.dropRules(d => { if (d.source.typeHolder.getRegisteredName() === 'minecraft:lava') d.addOverride(s => s.id === 'test:x', 'always_keep'); });",
        "CuriosJSEvents.canEquip(e => { if (e.source.typeHolder().getRegisteredName() === 'minecraft:lava') e.result = 'false'; });",
        "CuriosJSEvents.canUnequip(e => { if (e.source.typeHolder().getRegisteredName() === 'minecraft:lava') e.result = 'false'; });",
    ] {
        assert!(read(invalid).is_err(), "{invalid}");
    }
}
