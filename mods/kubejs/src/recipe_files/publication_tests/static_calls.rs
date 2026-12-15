use super::*;
use crate::{
    bindings::{NativeClass, Plugin, StaticArg, StaticValue},
    native_events::Event,
    recipes::callback::{self, Schema, Value as V},
};
use mod_api::{Host, ItemStack, testing::FakeHost};

static LOOKUP: Plugin = Plugin { owner: "test_lookup", register_bindings: |r| {
    r.add_static_class("Lookup", "test.Lookup", NativeClass::new(())
        .static_method("target", &[StaticArg::Id], |host, args| {
            let [StaticValue::Id(id)] = args else { return Err("expected ID".into()) };
            Ok(StaticValue::Stack(host.item_key(id).map(ItemStack::of)))
        })
        .static_method("key", &[StaticArg::Stack], |host, args| {
            match args {
                [StaticValue::Stack(Some(item))] => Ok(StaticValue::Text(item.item().id(host))),
                [StaticValue::Stack(None)] => Ok(StaticValue::Null),
                _ => Err("expected stack".into()),
            }
        })
        .static_method("tags", &[], |_, _| Ok(StaticValue::Strings(["test:a".into()].into())))
        .static_method("unready", &[], |_, _| Err("runtime is not loaded".into())));
}};
static MASK: Plugin = Plugin { owner: "test_mask", register_bindings: |r| r.add("Lookup", Some(false)) };
static EVENT: Event<callback::Program> = Event {
    owner: "test_static_event", class: "test.LookupEvent",
    compile: |_, globals, f| callback::compile(f, globals, &Schema {
        properties: &[], methods: &[("emit", 1), ("target", 1)],
    }).map_err(|e| format!("{}: {}", e.line, e.message)),
};

struct Bridge<'a> {
    game: &'a dyn Host,
    objects: Vec<StaticValue>,
    out: Vec<V>,
}

impl callback::Host for Bridge<'_> {
    fn game(&self) -> Option<&dyn Host> { Some(self.game) }
    fn static_stack(&self, id: u32) -> Result<Option<ItemStack>, String> {
        match self.objects.get(id.wrapping_sub(1) as usize) {
            Some(StaticValue::Stack(v)) => Ok(v.clone()),
            _ => Err("invalid stack".into()),
        }
    }
    fn static_object(&mut self, value: StaticValue) -> Result<u32, String> {
        self.objects.push(value);
        Ok(self.objects.len() as u32)
    }
    fn get(&mut self, _: u32, _: &str) -> Result<V, String> { Err("no property".into()) }
    fn call(&mut self, object: u32, name: &str, args: &[V]) -> Result<V, String> {
        assert_eq!(object, callback::EVENT);
        match (name, args) {
            ("emit", [v]) => { self.out.push(v.clone()); Ok(V::Undefined) }
            ("target", [_]) => Ok(V::String("local".into())),
            _ => Err("unknown event method".into()),
        }
    }
    fn log(&mut self, _: &str) {}
}

fn load(source: &str, order: &[&str]) -> Result<Published, String> {
    let order: Vec<_> = order.iter().copied().chain([EVENT.owner]).map(str::to_owned).collect();
    let loaded = order.iter().cloned().collect();
    let routes = crate::server_events::routes(Some(&loaded), &order);
    let files = vec![script("query.js", source.into())?.unwrap()];
    let active = Active::default();
    let mut table = active.table(None)?;
    table.loaded = Some(&loaded);
    compile_with_routes(inputs::select_with_routes(files, &routes)?, table, Default::default(), None, &routes)
}

#[test]
fn registered_static_methods_dispatch_through_the_native_callback_evaluator() {
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    EVENT.register().unwrap();
    LOOKUP.register_sided();
    MASK.register();
    let owner = RecipeFiles::default();
    let source = r#"
        const Other = Java.loadClass('test.Lookup');
        NativeEvents.onEvent('test.LookupEvent', e => {
            e.emit(Other.key(Lookup.target('test:stone')));
            e.emit(Lookup.key(Other.target('test:missing')));
            e.emit(Lookup.tags());
            try { Lookup.unready() } catch (err) { e.emit(err) }
            if (true) { let Lookup = e; e.emit(Lookup.target('test:stone')) }
        });
        NativeEvents.onEvent('test.LookupEvent', Lookup => { Lookup.emit(Lookup.target('test:stone')) });
    "#;
    let order = ["test_lookup", "test_mask"];
    owner.publication(load(source, &order).unwrap()).apply();
    let run = |game: &dyn Host| {
        let mut bridge = Bridge { game, objects: vec![], out: vec![] };
        assert_eq!(EVENT.dispatch(&mut bridge, |_| false, |p, b| p.run(b).unwrap()), 2);
        assert!(matches!(bridge.objects[1], StaticValue::Stack(None)));
        assert!(matches!(&bridge.objects[2], StaticValue::Strings(s) if s.contains("test:a")));
        assert_eq!(bridge.out[1..], [V::Null, V::Handle(3), V::String("runtime is not loaded".into()),
            V::String("local".into()), V::String("local".into())]);
        bridge.out.remove(0)
    };
    let mut game = FakeHost::new();
    assert_eq!(run(&game), V::Null);
    game.registries.resolve_items([Identifier::parse("test:stone").unwrap()]).unwrap();
    assert_eq!(run(&game), V::String("test:stone".into()));
    for bad in ["Lookup.unknown()", "Lookup.target()", "Lookup.Target('test:stone')"] {
        let source = format!("NativeEvents.onEvent('test.LookupEvent', e => {{ e.emit({bad}) }})");
        assert!(load(&source, &order).err().unwrap().contains("unsupported static method"));
    }
    for bad in ["let Lookup = Lookup.tags()", "if (true) { Lookup.tags() } let Lookup = e"] {
        let source = format!("NativeEvents.onEvent('test.LookupEvent', e => {{ {bad} }})");
        assert!(load(&source, &order).err().unwrap().contains("before initialization"));
    }
    MASK.register_sided();
    assert!(load(source, &order).is_err());
    assert!(load(source, &["test_mask", "test_lookup"]).is_ok());
    assert_eq!(run(&game), V::String("test:stone".into()));
    crate::level_calls::publish(None);
}
