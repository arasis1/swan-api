use super::*;
use mod_api::serde_json::{self, Value, json};

mod static_calls;

fn compile(source: &str) -> Result<Published, String> {
    let file = script("events.js", source.into())?.unwrap();
    compile_scripts(vec![file], Active::default().table(None)?)
}

fn contribute(owner: &RecipeFiles) -> Files {
    let mut files = Vec::new();
    owner.contribute(&mut DataPackFilesEvent { files: &mut files });
    files
}

#[test]
fn merge_steps_keep_one_selection_and_next_script_reads_the_last_step() {
    let first = r#"ServerEvents.recipes(e=>{
        e.forEachRecipe({output:'t:bar'}, r=>{
            r.merge({result:{id:'t:mid',count:2},data:{old:1}}) // same receiver
              .merge({ingredient:'t:dust',values:[1,2]})
            r.merge({result:{id:'t:new'}}) /*
            */ r.merge({data:{new:2}})
        })
    })"#;
    let second = r#"ServerEvents.recipes(e=>{
        e.findRecipes({output:'t:new',input:'t:dust'}).forEach(function(row){
            row.merge({result:{id:'t:final'}}); row.merge({values:[3]}).merge({group:'done'})
        })
        e.forEachRecipe({output:'t:new'}, r=>{r.merge({stale:true})})
        e.forEachRecipe({output:'t:final',group:'done'}, r=>{r.merge({experience:2})})
    })"#;
    let files = vec![script("a.js", first.into()).unwrap().unwrap(),
        script("b.js", second.into()).unwrap().unwrap()];
    let plan = compile_scripts(files, Active::default().table(None).unwrap()).unwrap().snapshot.output_plan.unwrap();
    let rows = ["bar","other"].map(|name| (format!("t:{name}"),
        json!({"type":"minecraft:smelting","ingredient":"t:ore","result":{"id":format!("t:{name}")}})));
    let mut layers = Vec::new();
    plan.apply_to_layers(rows, Some(&Default::default()), |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].0, "recipe/t:bar");
    let row: Value = serde_json::from_slice(layers[0].1.last().unwrap()).unwrap();
    assert_eq!(row["result"], json!({"id":"t:final"}));
    assert_eq!(row["ingredient"], "t:dust");
    assert_eq!(row["values"], json!([3]));
    assert_eq!(row["data"], json!({"new":2}));
    assert_eq!(row["experience"], 2);
    assert!(row.get("stale").is_none());
}

#[test]
fn merge_can_overwrite_optional_cooking_values_and_defaulted_counts() {
    let source = r#"ServerEvents.recipes(e=>{
        e.forEachRecipe('t:one',r=>{
            r.merge({result:{id:'t:bar',count:0},experience:-1,cookingtime:-1})
             .merge({result:{id:'t:bar',count:100},cookingtime:2147483648})
            r.merge({result:{id:'t:bar',count:2},experience:0,cookingtime:0})
        })
    })"#;
    let plan = compile(source).unwrap().snapshot.output_plan.unwrap();
    let original = json!({"type":"minecraft:smelting","ingredient":"t:ore","result":{"id":"t:bar"}});
    let files = plan.resolve([("t:one".into(), original)]).unwrap();
    let row: Value = serde_json::from_slice(&files[0].1).unwrap();
    assert_eq!(row["result"]["count"], 2);
    assert_eq!(row["experience"], 0);
    assert_eq!(row["cookingtime"], 0);
}

#[test]
fn later_merge_cannot_hide_a_failed_component_read_or_publish_a_prefix() {
    for bad in ["result:{count:2}", "ingredient:42", "ingredient:['t:ore',false]"] {
        let source = format!(r#"ServerEvents.recipes(e=>{{
            e.forEachRecipe('t:one',r=>{{r.merge({{group:'first'}})}})
            e.findRecipes('t:two').forEach(r=>{{
                r.merge({{group:'start'}}).merge({{{bad}}}); r.merge({{result:{{id:'t:ok'}},ingredient:'t:ore'}})
            }})
        }})"#);
        let plan = compile(&source).unwrap().snapshot.output_plan.unwrap();
        let rows = ["t:one","t:two"].map(|id| (id.to_owned(),
            json!({"type":"minecraft:smelting","ingredient":"t:ore","result":{"id":"t:bar"}})));
        let mut layers = Vec::new();
        let err = plan.apply_to_layers(rows, None, |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap_err();
        assert!(err.contains("t:two, step 2"), "{err}");
        assert!(layers.is_empty());
    }
}

static PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn contribution_is_atomic_across_callbacks_errors_and_reloads() {
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    let owner = RecipeFiles::default();
    let source = r#"ServerEvents.recipes(e=>{
        e.custom({type:'a:first'}).id('a:key')
        e.custom({type:'a:other'}).id('a:unique')
        e.custom({type:'a:second'}).id('a:key')
    })
    ServerEvents.recipes(e=>{e.custom({type:'a:last'}).id('a:key')})"#;
    let apply = owner.publication(compile(source).unwrap());
    assert!(contribute(&owner).is_empty());
    apply.apply();
    {
        let live = owner.live.lock().unwrap();
        let types: Vec<_> = live.log_entries().iter().map(|(_, bytes)|
            serde_json::from_slice::<Value>(bytes).unwrap()["type"].clone()).collect();
        assert_eq!(types, ["a:first", "a:other", "a:second", "a:last"]);
    }
    let files = contribute(&owner);
    assert_eq!(files.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["recipe/a:key", "recipe/a:unique"]);
    assert_eq!(serde_json::from_slice::<Value>(&files[0].1).unwrap()["type"], "a:last");
    assert_eq!(serde_json::from_slice::<Value>(&files[1].1).unwrap()["type"], "a:other");
    let plan = crate::level_calls::output_plan().unwrap();
    let original = json!({"type":"a:from_pack"});
    let mut layers = vec![
        (files[0].0.clone(), vec![files[0].1.clone(), original.to_string().into_bytes()]),
        (files[1].0.clone(), vec![files[1].1.clone()]),
    ];
    plan.apply_to_layers([("a:key".into(),original)], None, |_| true, |_| panic!(),
        &mut layers, |_, _| panic!()).unwrap();
    assert_eq!(layers[0].1.last(), Some(&files[0].1));
    assert_eq!(layers[1].1.len(), 1);
    let bad = source.replace("a:last'}).id('a:key", "a:last'}).id('a:BAD");
    let err = compile(&bad).err().unwrap();
    assert!(err.contains("server_scripts:events.js:6: invalid recipe id"), "{err}");
    drop(owner.publication(compile("").unwrap()));
    assert_eq!(contribute(&owner), files);
    let replacement = compile("ServerEvents.recipes(e=>{e.custom({type:'a:new'}).id('a:key')})").unwrap();
    owner.publication(replacement).apply();
    let files = contribute(&owner);
    assert_eq!(files.len(), 1);
    assert_eq!(serde_json::from_slice::<Value>(&files[0].1).unwrap()["type"], "a:new");
    owner.publication(compile("").unwrap()).apply();
    assert!(contribute(&owner).is_empty());
    assert!(crate::level_calls::output_plan().is_none());
    crate::level_calls::publish(None);
}

#[test]
fn native_class_aliases_are_typed_and_scoped_to_the_reload() {
    use crate::{bindings::{NativeClass, Plugin}, native_events::Event};
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    static CLASSES: Plugin = Plugin { owner: "class_provider", register_bindings: |r| {
        r.add_class("test.Mode", NativeClass::new(7_u8).constant("ACTIVE", 42_u32));
    }};
    static REPLACE: Plugin = Plugin { owner: "class_override", register_bindings: |r| {
        r.add_class("test.Mode", NativeClass::new(7_u8).constant("ACTIVE", 13_u32));
    }};
    static SHADOW: Plugin = Plugin { owner: "java_shadow", register_bindings: |r| {
        r.add("Java", Some(true));
    }};
    static EVENT: Event<u32> = Event {
        owner: "class_test", class: "test.Use$Before",
        compile: |_, g, f| {
            if f.parameters[0] == "$Mode" {
                assert!(g.native_handle::<u8>(&["$Mode"]).is_err());
                return Ok(0);
            }
            let key = *g.native_handle::<u8>(&["$Mode"])?;
            assert_eq!(key, 7);
            assert!(g.literal(&["$Mode"]).is_err());
            assert!(g.native_handle::<String>(&["$Mode"]).is_err());
            assert!(g.native_handle::<u32>(&["$Mode","active"]).is_err());
            let value = *g.native_handle::<u32>(&["$Mode","ACTIVE"])?;
            assert_eq!(*g.native_handle::<u32>(&["selected"])?, value);
            Ok(value)
        },
    };
    EVENT.register().unwrap();
    REPLACE.register();
    CLASSES.register();
    SHADOW.register();
    let active = Active::default();
    let reload = |providers: &[&str], defs: &str| -> Result<Published, String> {
        let order: Vec<_> = providers.iter().copied().chain(["class_test"]).map(str::to_owned).collect();
        let loaded = order.iter().cloned().collect();
        let routes = crate::server_events::routes(Some(&loaded), &order);
        let files = vec![
            script("calls.js", "NativeEvents.onEvent(Target, e=>{e.set($Mode.ACTIVE,selected)})\nNativeEvents.onEvent('test.Use$Before', $Mode=>{use($Mode)})".into())?.unwrap(),
            script("z.js", format!("// priority: 100\nvar Target = Java.loadClass('test.Use$Before');\n{defs}"))?.unwrap(),
        ];
        let mut table = active.table(None)?;
        table.loaded = Some(&loaded);
        compile_with_routes(inputs::select_with_routes(files, &routes)?, table, Default::default(), None, &routes)
    };
    let defs = "const $Mode = Java.loadClass('test.Mode'); const selected = $Mode.ACTIVE; const unused = Java.loadClass('missing');";
    let owner = RecipeFiles::default();
    let read = || {
        let mut values = Vec::new();
        EVENT.dispatch(&mut values, |_| false, |value, out| out.push(*value));
        values
    };
    owner.publication(reload(&["class_provider"], defs).unwrap()).apply();
    assert_eq!(read(), [42, 0]);
    let err = reload(&[], defs).err().unwrap();
    assert!(err.contains("z.js:3: $Mode: unregistered native class test.Mode"), "{err}");
    for (bad, message) in [
        ("const $Mode = Java.loadClass(dynamic);", "expected literal native class name"),
        ("const $Mode = Java.loadClass('test.Mode').exec();", "unregistered native constant"),
        ("const $Mode = Java.loadClass('test.Mode'); const selected = $Mode.MISSING;", "unregistered native constant"),
        ("const $Mode = 'test.Mode';", "not a native handle"),
    ] {
        let error = reload(&["class_provider"], bad).err().unwrap();
        assert!(error.contains(message), "{error}");
    }
    assert!(reload(&["java_shadow","class_provider"], defs).err().unwrap().contains("Java.loadClass is shadowed"));
    let pending = owner.publication(reload(&["class_provider","class_override"], defs).unwrap());
    assert_eq!(read(), [42, 0]);
    pending.apply();
    assert_eq!(read(), [13, 0]);
    crate::level_calls::publish(None);
}

#[test]
fn bindings_follow_dispatch_order_and_publish_with_native_callbacks() {
    use crate::{bindings::Plugin, native_events::Event, server_events::{BoundListener, Program}};
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    static FIRST: Plugin = Plugin { owner: "binding_z", register_bindings: |r| {
        assert_eq!(r.kind(), ScriptKind::Server);
        r.add("Value", Some(1_u32));
    }};
    static SECOND: Plugin = Plugin { owner: "binding_a", register_bindings: |r| {
        r.add("Value", Some(2_u32));
        r.add::<u32>("Value", None);
    }};
    static SHADOW: Plugin = Plugin { owner: "binding_shadow", register_bindings: |r| {
        r.add("NativeEvents", Some(false));
    }};
    static LISTENER: BoundListener = BoundListener {
        owner: "binding_z",
        compile: |_, name, _, _, r| (name == "TestEvents.read").then(|| {
            Ok(Arc::new(*r.get::<u32>("Value").unwrap()) as Program)
        }),
    };
    static EVENT: Event<()> = Event {
        owner: "binding_z", class: "test.BindingEvent", compile: |_,_,_| Ok(()),
    };
    SECOND.register();
    FIRST.register();
    SHADOW.register();
    LISTENER.register();
    EVENT.register().unwrap();
    let active = Active::default();
    let reload = |order: &[&str], path: &str, source: &str| -> Result<Published, String> {
        let order: Vec<_> = order.iter().map(|s| s.to_string()).collect();
        let loaded = order.iter().cloned().collect();
        let routes = crate::server_events::routes(Some(&loaded), &order);
        let mut table = active.table(None)?;
        table.loaded = Some(&loaded);
        let scripts = inputs::select_with_routes(vec![script(path, source.into())?.unwrap()], &routes)?;
        compile_with_routes(scripts, table, Default::default(), None, &routes)
    };
    let owner = RecipeFiles::default();
    let code = "TestEvents.read(e=>{})\nNativeEvents.onEvent('test.BindingEvent', e=>{})";
    let current = || *LISTENER.current()[0].downcast_ref::<u32>().unwrap();
    let count = || EVENT.dispatch(&mut (), |_| false, |_,_| {});
    owner.publication(reload(&["binding_z", "binding_a"], "a.js", code).unwrap()).apply();
    assert_eq!((current(), count()), (2, 1));
    for path in ["a.js", "recipes/a.js"] {
        let err = reload(&["binding_shadow","binding_z"], path, code).err().unwrap();
        assert!(err.contains("a.js:2: NativeEvents.onEvent is shadowed"), "{err}");
    }
    let missing = reload(&["binding_shadow"], "other.js",
        "NativeEvents.onEvent('test.Unknown', e=>{})").err().unwrap();
    assert!(missing.contains("other.js:1: NativeEvents.onEvent is shadowed"));
    let pending = owner.publication(reload(&["binding_a","binding_z","binding_shadow"],
        "recipes/b.js", "TestEvents.read(e=>{})").unwrap());
    assert_eq!((current(), count()), (2, 1));
    pending.apply();
    assert_eq!((current(), count()), (1, 0));
    owner.publication(reload(&["binding_z"], "recipes/a.js", code).unwrap()).apply();
    assert_eq!((current(), count()), (1, 1));
    crate::level_calls::publish(None);
}

#[test]
fn native_server_group_uses_committed_callbacks_and_one_cancellation_gate() {
    use crate::native_events::Event;
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    static EVENT: Event<String> = Event {
        owner: "native_test", class: "test.Change$Before",
        compile: |_, globals, callback| {
            if callback.body.contains("reject") { return Err("bad body".into()); }
            if callback.body.contains("shared$values") {
                assert_eq!(globals.literal(&["shared$values"])?[0], "shared");
                assert_eq!(globals.literal(&["localValues"])?[0], "local");
            }
            Ok(callback.parameters[0].clone())
        },
    };
    static OTHER: Event<bool> = Event {
        owner: "other", class: "test.Change$Before", compile: |_,_,_| Ok(true),
    };
    EVENT.register().unwrap();
    EVENT.register().unwrap();
    assert!(OTHER.register().is_err());
    let loaded = ["native_test".to_string()].into_iter().collect();
    let active = Active::default();
    let compile = |sources: &[(&str, &str)]| -> Result<Published, String> {
        let mut table = active.table(None)?;
        table.loaded = Some(&loaded);
        let files = sources.iter().map(|(path, src)| script(path, src.to_string()).unwrap().unwrap()).collect();
        compile_scripts(inputs::select(files, Some(&loaded))?, table)
    };
    let call = "NativeEvents.onEvent('test.Change$Before', late=>{})";
    assert!(inputs::select(vec![script("z.js", call.into()).unwrap().unwrap()], None).unwrap().is_empty());
    let next = compile(&[
        ("z.js", call),
        ("b.js", "// priority: 1\nNativeEvents.onEvent('test.Change$Before', first=>{})"),
        ("a.js", r#"const localValues = ["local"]
            NativeEvents.onEvent("test.Change$Before", /* arg */ (second) => {
                shared$values.forEach(v => { second.apply(v, localValues) })
            })
            NativeEvents.onEvent('test.Change$Before', function(third) {})
            if (flag) NativeEvents.onEvent('test.Change$Before', conditional=>{})
            NativeEvents.onEvent('test.Unknown', unmatched=>{})
            NativeEvents.onEvent('test.Change$Before', extra=>{}, false)"#),
        ("helpers.js", "let foreign = Java.loadClass('test.External')\nfunction f() {}\nconst value = 'shared'; const shared$values = [value,]"),
    ]).unwrap();
    let owner = RecipeFiles::default();
    let pending = owner.publication(next);
    let mut seen = Vec::new();
    let mut canceled = false;
    assert_eq!(EVENT.dispatch(&mut canceled, |e| *e, |_,_| panic!()), 0);
    pending.apply();
    assert!(compile(&[("bad.js", "NativeEvents.onEvent('test.Change$Before', e=>{ reject() })")])
        .err().unwrap().contains("bad.js:1: test.Change$Before: bad body"));
    drop(owner.publication(compile(&[]).unwrap()));
    assert_eq!(OTHER.dispatch(&mut canceled, |_| false, |_,_| panic!()), 0);
    assert_eq!(EVENT.dispatch(&mut canceled, |e| *e, |program, e| {
        assert!(crate::level_calls::globals().is_ok());
        assert_eq!(*e, !seen.is_empty());
        seen.push(program.clone());
        *e = true;
    }), 4);
    assert_eq!(seen, ["first", "second", "third", "late"]);
    assert_eq!(EVENT.dispatch(&mut canceled, |e| *e, |_,_| panic!()), 0);
    owner.publication(compile(&[
        ("a.js", r#"const Target = Java.loadClass("test.Change$Before")
            NativeEvents.onEvent("lowest", Target, last=>{})
            NativeEvents.onEvent(Target, normal=>{})
            NativeEvents.onEvent("HiGh", Java.loadClass("test.Change$Before"), cancel=>{})
            NativeEvents.onEvent(1, Target, sibling=>{})
            NativeEvents.onEvent("HIGHEST", "test.Change$Before", top=>{})"#),
        ("recipes/full.js", r#"NativeEvents.onEvent("low", "test.Change$Before", low=>{})
            NativeEvents.onEvent("normal", "test.Change$Before", peer=>{})"#),
    ]).unwrap()).apply();
    assert!(compile(&[("bad.js", "NativeEvents.onEvent('invalid', 'test.Change$Before', e=>{})")])
        .err().unwrap().contains("invalid event priority"));
    seen.clear();
    assert_eq!(EVENT.dispatch(&mut false, |e| *e, |p,e| {
        seen.push(p.clone());
        if p == "cancel" { *e = true; }
    }), 3);
    assert_eq!(seen, ["top", "cancel", "sibling"]);
    seen.clear();
    let mut checks = 0;
    assert_eq!(EVENT.dispatch(&mut false, |e| { checks += 1; *e }, |p,e| {
        seen.push(p.clone());
        *e = p == "cancel";
    }), 7);
    assert_eq!(checks, 5);
    assert_eq!(seen, ["top", "cancel", "sibling", "normal", "peer", "low", "last"]);
    owner.publication(compile(&[("recipes/full.js", call)]).unwrap()).apply();
    assert_eq!(EVENT.dispatch(&mut (), |_| false, |p,_| assert_eq!(p, "late")), 1);
    owner.publication(compile(&[]).unwrap()).apply();
    assert_eq!(EVENT.dispatch(&mut (), |_| false, |_,_| panic!()), 0);
    crate::level_calls::publish(None);
}

#[test]
fn native_compiler_events_honor_event_priority_and_atomic_reloads() {
    use crate::native_events::{OnExpiry, Priority, register_expiry, register_forked_interaction};
    const INTERACT: &str = "net.neoforged.neoforge.event.entity.player.PlayerInteractEvent$EntityInteract";
    const EXPIRED: &str = "net.neoforged.neoforge.event.entity.living.MobEffectEvent$Expired";
    const PREFIX: &str = "server_scripts:recipes/priority_test/";
    let _guard = PUBLICATION.lock().unwrap_or_else(|p| p.into_inner());
    crate::level_calls::publish(None);

    fn high(_: &dyn mod_api::Host, _: &mod_api::MobEffectExpiredEvent) { std::hint::black_box(1); }
    fn normal_a(_: &dyn mod_api::Host, _: &mod_api::MobEffectExpiredEvent) { std::hint::black_box(2); }
    fn normal_b(_: &dyn mod_api::Host, _: &mod_api::MobEffectExpiredEvent) { std::hint::black_box(3); }
    fn lowest(_: &dyn mod_api::Host, _: &mod_api::MobEffectExpiredEvent) { std::hint::black_box(4); }
    register_forked_interaction("priority_test_forked_interact", |path, priority, name, cb, _| {
        if !path.starts_with(PREFIX) { return Ok(None); }
        if cb.body.contains("reject_err") { return Err("rejected interact callback".into()); }
        if cb.body.contains("reject_none") { return Ok(None); }
        match (name, priority, cb.parameters[0].as_str()) {
            ("rngLow", 10, "low_i") | ("rngNorm", 0, "norm_i") | ("rngHigh", -5, "high_i") => {}
            _ => return Err("unexpected script priority or fork".into()),
        }
        Ok(Some(Arc::new(|_, _, _, _| Ok(None))))
    });
    register_expiry("priority_test_effect_expired", |path, priority, cb| {
        if !path.starts_with(PREFIX) || cb.body.contains("reject") { return None; }
        match (cb.parameters[0].as_str(), priority) {
            ("high_e", -5) => Some(high),
            ("norm_a", 0) => Some(normal_a),
            ("norm_b", -2) => Some(normal_b),
            ("low_e", 10) => Some(lowest),
            _ => None,
        }
    });
    let active = Active::default();
    let compile_batch = |sources: &[(&str, &str)]| -> Result<Published, String> {
        let mut files = Vec::new();
        for (path, src) in sources {
            files.push(script(&format!("recipes/priority_test/{path}.js"), (*src).into())?.unwrap());
        }
        compile_scripts(files, active.table(None)?)
    };
    let low_src = format!("// priority: 10\nlet rngLow = Utils.getRandom().fork()
        NativeEvents.onEvent('LOWEST', '{INTERACT}', low_i => {{ ok(rngLow) }})
        NativeEvents.onEvent('lowest', '{EXPIRED}', low_e => {{ ok(low_e) }})");
    let norm_src = format!("let rngNorm = Utils.getRandom().fork()
        NativeEvents.onEvent('{INTERACT}', norm_i => {{ ok(rngNorm) }})
        NativeEvents.onEvent('{EXPIRED}', norm_a => {{ ok(norm_a) }})");
    let peer_src = format!("// priority: -2\nNativeEvents.onEvent('NORMAL', '{EXPIRED}', norm_b => {{}})");
    let high_src = format!("// priority: -5\nlet rngHigh = Utils.getRandom().fork()
        NativeEvents.onEvent('HIGH', '{INTERACT}', high_i => {{ ok(rngHigh) }})
        NativeEvents.onEvent('HiGh', '{EXPIRED}', high_e => {{ ok(high_e) }})");
    let initial = compile_batch(&[("high", &high_src), ("peer", &peer_src),
        ("normal", &norm_src), ("low", &low_src)]).unwrap();
    let interactions = initial.snapshot.native_interactions.clone();
    let expiries = initial.snapshot.expiries.clone();
    assert_eq!(interactions.iter().map(|h| h.priority).collect::<Vec<_>>(),
        [Priority::High, Priority::Normal, Priority::Lowest]);
    let expected: [OnExpiry; 4] = [high, normal_a, normal_b, lowest];
    assert_eq!(expiries.len(), expected.len());
    for (actual, expected) in expiries.iter().zip(expected) {
        assert!(std::ptr::fn_addr_eq(*actual, expected));
    }
    let owner = RecipeFiles::default();
    let pending = owner.publication(initial);
    assert!(crate::level_calls::globals().is_err());
    pending.apply();
    let retained = || {
        let live = owner.live.lock().unwrap();
        assert!(Arc::ptr_eq(&live.snapshot.native_interactions, &interactions));
        assert!(Arc::ptr_eq(&live.snapshot.expiries, &expiries));
    };
    for bad in [high_src.replace("ok(rngHigh)", "reject_err()"),
        high_src.replace("ok(rngHigh)", "reject_none()"),
        high_src.replace("ok(high_e)", "reject()"),
        high_src.replace("'HIGH'", "'INVALID'"), high_src.replace("'HiGh'", "'INVALID'")] {
        assert!(compile_batch(&[("low", &low_src), ("bad", &bad)]).is_err());
        retained();
    }
    drop(owner.publication(compile_batch(&[]).unwrap()));
    let pending = owner.publication(compile_batch(&[("high", &high_src)]).unwrap());
    retained();
    pending.apply();
    let counts = || {
        let live = owner.live.lock().unwrap();
        (live.snapshot.native_interactions.len(), live.snapshot.expiries.len())
    };
    assert_eq!(counts(), (1, 1));
    owner.publication(compile_batch(&[]).unwrap()).apply();
    assert_eq!(counts(), (0, 0));
    assert_eq!((interactions.len(), expiries.len()), (3, 4));
    crate::level_calls::publish(None);
}

#[test]
fn automatic_and_explicit_share_winners_but_only_automatic_reserves() {
    let fixed = "e.custom({type:'a:explicit'}).id('minecraft:kjs/stick')";
    let auto = "e.shapeless('minecraft:stick',['minecraft:bamboo'])";
    let key = "recipe/minecraft:kjs/stick";
    for (a, b, expected) in [(fixed, auto, "minecraft:crafting_shapeless"), (auto, fixed, "a:explicit")] {
        let source = format!("ServerEvents.recipes(e=>{{{a}}})\nServerEvents.recipes(e=>{{{b}; {auto}}})");
        let published = compile(&source).unwrap();
        assert!(published.added.is_empty());
        let plan = published.snapshot.output_plan.as_ref().unwrap();
        assert!(published.log_entries().is_empty());
        for _ in 0..2 {
            let mut warnings = Vec::new();
            let mut layers = Vec::new();
            plan.apply_to_layers([], None, |_| true, |s| warnings.push(s.to_owned()),
                &mut layers, |_, _| panic!()).unwrap();
            assert_eq!(layers.len(), 2);
            assert_eq!(published.log_entries().len(), 3);
            assert_eq!(layers[0].0, key);
            assert_eq!(layers[1].0, format!("{key}_2"));
            assert_eq!(serde_json::from_slice::<Value>(layers[0].1.last().unwrap()).unwrap()["type"], expected);
            assert_eq!(warnings.len(), 3);
            assert!(warnings[0].contains("same ID") && warnings[1].starts_with("Recipe A JSON:")
                && warnings[2].starts_with("Recipe B JSON:") && warnings[2].contains(expected));
        }
        // The same plan against a reload with an accepted original must
        // reserve its ID and overlay it silently with the explicit addition.
        let original = json!({"type":"a:original"});
        let mut layers = vec![(key.to_owned(), vec![original.to_string().into_bytes()])];
        plan.apply_to_layers([("minecraft:kjs/stick".into(),original)], None, |_| true, |_| panic!(),
            &mut layers, |_, _| panic!()).unwrap();
        assert_eq!(layers.len(), 3);
        assert_eq!(published.log_entries().last().unwrap().0, format!("{key}_3"));
        assert_eq!(layers[0].1.len(), 2);
        assert_eq!(serde_json::from_slice::<Value>(layers[0].1.last().unwrap()).unwrap()["type"], "a:explicit");
        assert!(layers.iter().any(|r| r.0 == format!("{key}_2")));
        assert!(layers.iter().any(|r| r.0 == format!("{key}_3")));
    }
}

#[test]
fn removed_original_still_reserves_base_and_suffix_collision_keeps_last() {
    let source = r#"ServerEvents.recipes(e=>{
        e.remove({id:"minecraft:kjs/stick"})
        e.shapeless("minecraft:stick", ["minecraft:bamboo"])
        e.custom({type:"a:winner"}).id("minecraft:kjs/stick_2")
        e.shapeless("minecraft:stick", ["minecraft:oak_planks"])
    })"#;
    let published = compile(source).unwrap();
    let plan = published.snapshot.output_plan.as_ref().unwrap();
    let mut warnings = vec![];
    let mut layers = vec![];
    plan.apply_to_layers([("minecraft:kjs/stick".into(), json!({"type":"a:base"}))], None,
        |_| true, |msg| warnings.push(msg.to_owned()), &mut layers, |_, _| panic!()).unwrap();
    assert_eq!(warnings.len(), 3);
    assert_eq!(layers[0].0, "recipe/minecraft:kjs/stick_2");
    assert_eq!(serde_json::from_slice::<Value>(&layers[0].1[0]).unwrap()["type"], "a:winner");
    assert_eq!(layers[1].0, "recipe/minecraft:kjs/stick_3");
    assert_eq!(layers[2].0, "recipe_filter/kubejs:removed_originals");
    assert_eq!(published.log_entries().len(), 3);
}
