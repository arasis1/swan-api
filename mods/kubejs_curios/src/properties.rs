//! Curios 9.6.1 events. The game event and the KubeJSCurios 1.0.4
//! attribute wrapper have different copy-on-write maps.
use curios::{attributes::CurioModifierEntry as Entry, equipment::Context,
    extensions::{self, ModifierMap, Side}};
use kubejs::{ScriptSources, bindings::BindingRegistry, native_events::Event,
    recipes::{Globals, ServerRecipeIds, callback::{self, Value as V}, listeners::{Function, Registration}},
    server_events::Program};
use mod_api::{EntityRef, Host, Identifier, ItemStack};
use std::sync::{Arc, Once, RwLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind { Attribute, Change, Updated }

struct Listener {
    kind: Kind,
    code: callback::Program,
}

const SCHEMA: callback::Schema<'static> = callback::Schema {
    properties: &["stack","slotContext","id","itemStack","originalModifiers","modifiers","entity",
        "identifier","index","cosmetic","visible","slotType","slotIndex","from","to","oldStack",
        "newStack","types","count","amount","operation"],
    methods: &[("getSlotContext",0),("getItemStack",0),("getId",0),("getModifiers",0),
        ("getOriginalModifiers",0),("getEntity",0),("getFrom",0),("getTo",0),("getIdentifier",0),
        ("getSlotIndex",0),("getTypes",0),("isPlayer",0),("isEmpty",0),("size",0),
        ("contains",1),("containsKey",1),("get",1),("keySet",0),("values",0),
        ("toString",0),("identifier",0),("index",0),("cosmetic",0),("visible",0),("entity",0),
        ("clearModifiers",0),("removeAttribute",1),("addModifier",2),("removeModifier",2),
        ("id",0),("amount",0),("operation",0)],
};

fn compile(kind: Kind, globals: &Globals, f: &Function) -> Result<Listener, String> {
    callback::compile(f, globals, &SCHEMA).map(|code| Listener { kind, code })
        .map_err(|e| format!("{e:?}"))
}

pub(super) fn compile_js(name: &str, globals: &Globals, f: &Function, bindings: &BindingRegistry)
    -> Option<Result<Program, String>>
{
    let kind = match name {
        "CuriosJSEvents.attributeModifier" => Kind::Attribute,
        "CuriosJSEvents.change" => Kind::Change,
        "CuriosJSEvents.slotModifiersUpdated" => Kind::Updated,
        _ => return None,
    };
    Some(compile(kind, &globals.with_static_bindings(bindings), f).map(|l| Arc::new(l) as Program))
}

macro_rules! native {
    ($name:ident, $class:literal, $kind:ident) => {
        static $name: Event<Listener> = Event {
            owner: crate::ids::MOD_ID,
            class: concat!("top.theillusivec4.curios.api.event.", $class),
            compile: |_, g, f| compile(Kind::$kind, g, f),
        };
    };
}
native!(ATTR, "CurioAttributeModifierEvent", Attribute);
native!(CHANGE, "CurioChangeEvent", Change);
native!(UPDATED, "SlotModifiersUpdatedEvent", Updated);

#[derive(Default)]
struct Client {
    js: Vec<Program>,
    native: Vec<(u8, Listener)>,
}
static CLIENT: RwLock<Option<Arc<Client>>> = RwLock::new(None);

pub(super) fn reload(sources: Option<&ScriptSources>) {
    let Some(sources) = sources else { return };
    let result = sources.read_client_bound().and_then(|(files, bindings)| {
        let mut client = Client::default();
        for file in files {
            if !file.source.contains("CuriosJSEvents") && !file.source.contains("curios.api.event.") {
                continue;
            }
            client.load(file.source, &bindings).map_err(|e| format!("{}: {e}", file.location))?;
        }
        client.native.sort_by_key(|(priority, _)| *priority);
        Ok(client)
    });
    match result {
        Ok(client) => *CLIENT.write().unwrap() = Some(Arc::new(client)),
        Err(e) => eprintln!("[kubejs_curios] client reload: {e}"),
    }
}

impl Client {
    fn load(&mut self, source: String, bindings: &BindingRegistry) -> Result<(), String> {
        let mut ids = ServerRecipeIds::delegated_only();
        let script = ids.load_script(source.clone()).map_err(|e| format!("{e:?}"))?;
        let globals = ids.into_globals();
        // Binding.native_priority is private. Read only the priority of calls
        // validated by load_script, never infer the event class from text.
        let tokens = crate::native::tokens(&source);
        let mut priorities = tokens.windows(5).filter_map(|w| {
            if w[..4] != ["NativeEvents", ".", "onEvent", "("] { return None; }
            Some(match w[4].trim_matches(['\'', '"', '`']).to_ascii_lowercase().as_str() {
                "highest" | "0" => 0, "high" | "1" => 1, "low" | "3" => 3,
                "lowest" | "4" => 4, _ => 2,
            })
        });
        for binding in script.bindings {
            match binding.registration {
                Registration::Extension {event, callback} if event != "CuriosJSEvents.change" => {
                    if let Some(l) = compile_js(&event, &globals, &callback, bindings) {
                        self.js.push(l?);
                    }
                }
                Registration::Native {class, callback} => {
                    let priority = priorities.next().ok_or("missing native priority")?;
                    let kind = if class == ATTR.class { Kind::Attribute }
                        else if class == UPDATED.class { Kind::Updated } else { continue };
                    self.native.push((priority, compile(kind, &globals.with_static_bindings(bindings), &callback)?));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

enum Data<'a> {
    Attribute(Context<'a>, Option<&'a ItemStack>, &'a Identifier, &'a mut ModifierMap),
    Change(&'a str, usize, Option<&'a ItemStack>, Option<&'a ItemStack>),
    Updated(&'a [String]),
}
struct Frame<'a> {
    game: Option<&'a dyn Host>,
    wearer: Option<EntityRef>,
    data: Data<'a>,
    js: bool,
    snapshot: Vec<Entry>,
    edited: Option<Vec<Entry>>,
    handles: Vec<Entry>,
}

impl Frame<'_> {
    fn kind(&self) -> Kind {
        match self.data {
            Data::Attribute(..) => Kind::Attribute,
            Data::Change(..) => Kind::Change,
            Data::Updated(..) => Kind::Updated,
        }
    }

    fn run(&mut self, listener: &Listener) {
        if self.kind() == listener.kind {
            if let Err(e) = listener.code.run(self) {
                eprintln!("[kubejs_curios] {:?}: {e:?}", self.kind());
            }
            self.handles.clear();
        }
    }

    fn wrapper(&mut self, programs: &[Program]) {
        if let Data::Attribute(_, _, _, map) = &self.data {
            self.snapshot = map.entries().to_vec();
        }
        self.js = true;
        for program in programs {
            if let Some(listener) = program.downcast_ref::<Listener>() { self.run(listener); }
        }
        self.js = false;
        self.edited = None;
        self.snapshot.clear();
    }

    fn entries(&self, original: bool) -> Result<&[Entry], String> {
        let Data::Attribute(_, _, _, map) = &self.data else { return Err("no modifier map".into()) };
        Ok(if self.js {
            if original { &self.snapshot } else { self.edited.as_deref().unwrap_or(&self.snapshot) }
        } else if original { map.original() } else { map.entries() })
    }

    fn stack(&self, object: u32) -> Result<Option<&ItemStack>, String> {
        match (&self.data, object) {
            (Data::Attribute(_, s, ..), STACK) => Ok(*s),
            (Data::Change(_, _, old, _), BEFORE) => Ok(*old),
            (Data::Change(_, _, _, new), AFTER) => Ok(*new),
            _ => Err("expected stack".into()),
        }
    }

    fn objects(&mut self, entries: Vec<Entry>) -> V {
        V::Array(entries.into_iter().map(|entry| {
            self.handles.push(entry);
            V::Handle(BASE + self.handles.len() as u32 - 1)
        }).collect())
    }
}

const ENTITY: u32 = 1;
const STACK: u32 = 2;
const BEFORE: u32 = 3;
const AFTER: u32 = 4;
const SLOT: u32 = 5;
const TYPES: u32 = 6;
const ORIGINAL: u32 = 7;
const CURRENT: u32 = 8;
const ID: u32 = 9;
const BASE: u32 = 10;

impl callback::Host for Frame<'_> {
    fn game(&self) -> Option<&dyn Host> { self.game }
    fn static_stack(&self, id: u32) -> Result<Option<ItemStack>, String> {
        Ok(self.stack(id)?.cloned())
    }
    fn static_id(&self, id: u32) -> Result<Identifier, String> {
        match (&self.data, id) {
            (Data::Attribute(_, _, id, _), ID) => Ok((*id).clone()),
            _ => Err("expected modifier identifier".into()),
        }
    }
    fn log(&mut self, message: &str) { eprintln!("[kubejs_curios] {message}"); }

    fn get(&mut self, obj: u32, name: &str) -> Result<V, String> {
        let entity = || self.wearer.map_or(V::Null, |_| V::Handle(ENTITY));
        match (obj, name, &self.data) {
            (0, "entity", Data::Attribute(..)) if !self.js => {}
            (0, "entity", _) => return Ok(entity()),
            (0, "slotContext", Data::Attribute(..)) => return Ok(V::Handle(SLOT)),
            (0, "stack", Data::Attribute(..)) if self.js => return Ok(V::Handle(STACK)),
            (0, "itemStack", Data::Attribute(..)) if !self.js => return Ok(V::Handle(STACK)),
            (0, "id", Data::Attribute(..)) => return Ok(V::Handle(ID)),
            (0, "originalModifiers", Data::Attribute(..)) => return Ok(V::Handle(ORIGINAL)),
            (0, "modifiers", Data::Attribute(..)) => return Ok(V::Handle(CURRENT)),
            (0, "types", Data::Updated(_)) => return Ok(V::Handle(TYPES)),
            (0, field, Data::Change(slot, index, ..)) => {
                return match (self.js, field) {
                    (true,"oldStack") | (false,"from") => Ok(V::Handle(BEFORE)),
                    (true,"newStack") | (false,"to") => Ok(V::Handle(AFTER)),
                    (true,"index") | (false,"slotIndex") => Ok(V::Number(*index as f64)),
                    (true,"slotType") | (false,"identifier") => Ok(V::String((*slot).into())),
                    _ => Err(format!("unknown change property {field}")),
                }
            }
            (SLOT, field, Data::Attribute(ctx, ..)) => return match field {
                "identifier" => Ok(V::String(ctx.id.into())),
                "index" => Ok(V::Number(ctx.index as f64)),
                "visible" => Ok(V::Bool(ctx.visible)),
                "cosmetic" => Ok(V::Bool(ctx.cosmetic)),
                "entity" => Ok(entity()),
                _ => Err(format!("unknown slot property {field}")),
            },
            (STACK | BEFORE | AFTER, "id", _) =>
                return Ok(V::String(match self.stack(obj)? {
                    Some(stack) => stack.item().id(self.game.ok_or("missing host")?).to_string(),
                    None => "minecraft:air".into(),
                })),
            (STACK | BEFORE | AFTER, "count", _) =>
                return Ok(V::Number(self.stack(obj)?.map_or(0., |s| s.count() as f64))),
            (i, field, _) if i >= BASE => {
                let m = self.handles.get((i - BASE) as usize).ok_or("expired modifier")?;
                return match field {
                    "id" => Ok(V::String(m.id.clone())),
                    "amount" => Ok(V::Number(m.amount)),
                    "operation" => Ok(V::String(match m.operation {
                        mod_api::AttributeOperation::AddValue => "ADD_VALUE",
                        mod_api::AttributeOperation::AddMultipliedBase => "ADD_MULTIPLIED_BASE",
                        mod_api::AttributeOperation::AddMultipliedTotal => "ADD_MULTIPLIED_TOTAL",
                        _ => return Err("unknown operation".into()),
                    }.into())),
                    _ => Err(format!("unknown modifier property {field}")),
                }
            }
            _ => {}
        }
        Err(format!("unknown Curios property {name}"))
    }

    fn call(&mut self, obj: u32, name: &str, args: &[V]) -> Result<V, String> {
        if obj == 0 && args.is_empty() && name.starts_with("get") {
            let field = &name[3..];
            if self.js && !matches!(field, "Entity" | "Types" | "Modifiers") {
                return Err(format!("no JS wrapper method {name}"));
            }
            return self.get(0, &format!("{}{}", field[..1].to_ascii_lowercase(), &field[1..]));
        }
        match (obj, name, args) {
            (SLOT, _, []) => return self.get(obj, name),
            (i, _, []) if i >= BASE => return self.get(obj, name),
            (ID, "toString", []) => return Ok(V::String(self.static_id(ID)?.to_string())),
            (ENTITY, "isPlayer", []) => {
                let game = self.game.ok_or("missing host")?;
                return Ok(V::Bool(self.wearer.and_then(|w| w.kind(game))
                    .is_some_and(|k| k.id(game).to_string() == "minecraft:player")));
            }
            (BEFORE | AFTER | STACK, "isEmpty", []) =>
                return Ok(V::Bool(self.stack(obj)?.is_none_or(|s| s.count() == 0))),
            (TYPES, _, _) => if let Data::Updated(types) = &self.data {
                return match (name, args) {
                    ("contains", [V::String(id)]) => Ok(V::Bool(types.contains(id))),
                    ("isEmpty", []) => Ok(V::Bool(types.is_empty())),
                    ("size", []) => Ok(V::Number(types.len() as f64)),
                    _ => Err(format!("unknown set method {name}")),
                }
            },
            (ORIGINAL | CURRENT, _, _) => {
                let list = self.entries(obj == ORIGINAL)?;
                return match (name, args) {
                    ("isEmpty", []) => Ok(V::Bool(list.is_empty())),
                    ("size", []) => Ok(V::Number(list.len() as f64)),
                    ("containsKey", [V::String(key)]) =>
                        Ok(V::Bool(list.iter().any(|e| e.attribute == *key))),
                    ("keySet", []) => {
                        let mut keys = Vec::new();
                        for e in list {
                            let key = V::String(e.attribute.clone());
                            if !keys.contains(&key) { keys.push(key); }
                        }
                        Ok(V::Array(keys))
                    }
                    ("values", []) => Ok(self.objects(list.to_vec())),
                    ("get", [V::String(key)]) => Ok(self.objects(list.iter()
                        .filter(|e| e.attribute == *key).cloned().collect())),
                    _ => Err(format!("unknown map method {name}")),
                }
            }
            (0, "clearModifiers" | "removeAttribute" | "addModifier" | "removeModifier", _) =>
                return self.edit(name, args),
            _ => {}
        }
        Err(format!("unsupported Curios method {name}"))
    }
}

impl Frame<'_> {
    fn edit(&mut self, name: &str, args: &[V]) -> Result<V, String> {
        let Data::Attribute(_, _, _, map) = &mut self.data else { return Err("no modifiers".into()) };
        let mut copy = self.js.then(|| self.edited.get_or_insert_with(|| self.snapshot.clone()));
        match (name, args) {
            ("clearModifiers", []) => {
                if let Some(list) = copy { list.clear(); } else { map.clear(); }
                Ok(V::Undefined)
            }
            ("removeAttribute", [V::String(key)]) => {
                let entries = copy.as_deref().map_or_else(|| map.entries(), |v| v.as_slice());
                let removed: Vec<_> = entries.iter().filter(|e| e.attribute == *key).cloned().collect();
                if let Some(list) = copy { list.retain(|e| e.attribute != *key); }
                else { for entry in &removed { map.remove(key, &entry.id); } }
                Ok(self.objects(removed))
            }
            ("addModifier" | "removeModifier", [V::String(key), V::Handle(i)]) if *i >= BASE => {
                let mut entry = self.handles.get((*i - BASE) as usize).ok_or("expired modifier")?.clone();
                entry.attribute = key.clone();
                let entries = copy.as_deref().map_or_else(|| map.entries(), |v| v.as_slice());
                let index = entries.iter().position(|e| e.attribute == *key && e.id == entry.id
                    && e.amount.to_bits() == entry.amount.to_bits() && e.operation == entry.operation);
                if name == "addModifier" {
                    if index.is_some() { return Ok(V::Bool(false)); }
                    if let Some(list) = copy.take() { list.push(entry); } else { map.insert(entry); }
                } else if let Some(index) = index {
                    if let Some(list) = copy { list.remove(index); } else {
                        // remove(attribute, id) also removes same-ID entries with
                        // different amounts. Preserve those and insertion order.
                        let mut remaining = map.entries().to_vec();
                        remaining.remove(index);
                        map.clear();
                        for other in remaining { map.insert(other); }
                    }
                } else { return Ok(V::Bool(false)); }
                Ok(V::Bool(true))
            }
            _ => Err(format!("invalid arguments to {name}")),
        }
    }
}

fn post<'a>(side: Side, game: &'a dyn Host, wearer: Option<EntityRef>, data: Data<'a>) {
    let mut frame = Frame { game: Some(game), wearer, data, js: false, snapshot: vec![], edited: None, handles: vec![] };
    match side {
        Side::Server => {
            let native = match frame.kind() {
                Kind::Attribute => &ATTR, Kind::Change => &CHANGE, Kind::Updated => &UPDATED,
            };
            frame.wrapper(&crate::events::current());
            native.dispatch(&mut frame, |_| false, |listener, frame| frame.run(listener));
        }
        Side::Client => {
            let current = CLIENT.read().unwrap().clone();
            if let Some(client) = current {
                let split = client.native.partition_point(|(p, _)| *p < 2);
                for (_, listener) in &client.native[..split] { frame.run(listener); }
                frame.wrapper(&client.js);
                for (_, listener) in &client.native[split..] { frame.run(listener); }
            }
        }
    }
}

pub(super) fn register() -> Result<(), String> {
    ATTR.register()?;
    CHANGE.register()?;
    UPDATED.register()?;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        extensions::register_attribute_modifier(|side, game, wearer, ctx, stack, id, map| {
            let side = if wearer.is_none() { Side::Client } else { side };
            post(side, game, wearer, Data::Attribute(ctx, Some(stack), id, map));
        });
        extensions::register_curio_change(|game, wearer, slot, index, old, new| {
            post(Side::Server, game, Some(wearer), Data::Change(slot, index, old, new));
        });
        extensions::register_slot_modifiers_updated(|side, game, wearer, types| {
            post(side, game, Some(wearer), Data::Updated(types));
        });
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use callback::Host as _;

    fn frame(data: Data<'_>) -> Frame<'_> {
        Frame { game: None, wearer: None, data, js: false, snapshot: vec![], edited: None, handles: vec![] }
    }

    fn listener(kind: Kind, body: &str) -> Result<Listener, String> {
        compile(kind, &Globals::default(), &Function {
            parameters: vec!["e".into()], body: body.into(), first_line: 1,
        })
    }

    #[test]
    fn modifier_copy_and_native_result() {
        let mut map = ModifierMap::default();
        let id = Identifier::parse("curios:ring").unwrap();
        for amount in [1., 2.] {
            assert!(map.insert(Entry { attribute: "minecraft:luck".into(), id: id.to_string(),
                amount, operation: mod_api::AttributeOperation::AddValue, slot: None }));
        }
        let ctx = Context { id: "ring", index: 0, cosmetic: false, visible: true, active: true };
        let mut e = frame(Data::Attribute(ctx, None, &id, &mut map));
        let first = listener(Kind::Attribute, "switch (e.slotContext.identifier()) {
            case 'ring': switch (e.id.toString()) { case 'curios:ring': e.clearModifiers(); }
        }").unwrap();
        let second = listener(Kind::Attribute, "if (e.modifiers.isEmpty() && e.originalModifiers.size() > 1) {
            e.originalModifiers.values().forEach(m => { e.addModifier('minecraft:luck', m); });
        }").unwrap();
        e.snapshot = e.entries(false).unwrap().to_vec();
        e.js = true;
        first.code.run(&mut e).unwrap();
        assert!(e.entries(false).unwrap().is_empty());
        second.code.run(&mut e).unwrap();
        assert_eq!(e.entries(false).unwrap().len(), 2);
        e.js = false;
        e.wrapper(&[Arc::new(first)]);
        assert_eq!(e.entries(false).unwrap().len(), 2);
        let native = listener(Kind::Attribute, "e.getModifiers().values().forEach(m => {
            if (m.amount > 1) e.removeModifier('minecraft:luck', m);
        });").unwrap();
        native.code.run(&mut e).unwrap();
        assert_eq!(map.entries().len(), 1);
        assert_eq!(map.entries()[0].amount, 1.);
    }

    #[test]
    fn exact_change_and_update_surfaces() {
        let mut e = frame(Data::Change("ring", 3, None, None));
        assert_eq!(e.call(0, "getFrom", &[]).unwrap(), V::Handle(BEFORE));
        assert_eq!(e.get(0, "to").unwrap(), V::Handle(AFTER));
        assert_eq!(e.get(0, "slotIndex").unwrap(), V::Number(3.));
        assert!(e.get(0, "newStack").is_err());
        e.js = true;
        assert_eq!(e.get(0, "newStack").unwrap(), V::Handle(AFTER));
        assert_eq!(e.get(0, "oldStack").unwrap(), V::Handle(BEFORE));
        assert_eq!(e.get(0, "slotType").unwrap(), V::String("ring".into()));
        assert_eq!(e.get(BEFORE, "id").unwrap(), V::String("minecraft:air".into()));
        assert!(e.get(0, "from").is_err());
        let types = ["ring".into(), "head".into()];
        let mut e = frame(Data::Updated(&types));
        for js in [false, true] {
            e.js = js;
            let program = listener(Kind::Updated,
                "if (e.getTypes().contains('head') && e.types.size() > 1) {} else e.clearModifiers();").unwrap();
            program.code.run(&mut e).unwrap();
        }
        assert!(listener(Kind::Updated, "e.cancel();").is_err());
    }
}
