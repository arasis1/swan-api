use super::*;

#[test]
fn root_plugin_callbacks_use_real_bindings_in_priority_order() {
    use crate::server_events::{Listener, Program};
    static LISTENER: Listener = Listener {
        owner: "test_root_owner",
        compile: |path, name, globals, callback| {
            if name != "SampleEvents.ready" || !path.contains("sub") { return None; }
            Some(globals.literal(&["limit"]).and_then(|limit| {
                if callback.body.contains("fail") { return Err("rejected callback".into()); }
                Ok(Arc::new((callback.body.trim().to_string(), limit)) as Program)
            }))
        },
    };
    LISTENER.register();
    let active = Active::default();
    let loaded = ["test_root_owner".to_string()].into_iter().collect();
    let run = |body: &str| {
        let mut table = active.table(None).unwrap();
        table.loaded = Some(&loaded);
        let mut files = Vec::new();
        for (name, text) in [
            ("sub.js", body),
            ("recipes/sub.js", "// priority: 4\nSampleEvents.ready(e=>{ first() })"),
            ("late.js", "// priority: -1\nconst limit=42; ServerEvents.recipes(e=>{})"),
            ("other.js", "unsupported(); SampleEvents.ready(e=>{ fail() })"),
            ("sub_skip.js", r#"
                if (false) { SampleEvents.ready(e=>{fail()}) }
                if (false)
                    SampleEvents.ready(e=>{fail()});
                const alias = SampleEvents.ready(e=>{fail()});
                obj.SampleEvents.ready(e=>{fail()});
                SampleEvents.ready(e=>{fail()}).other();
                // SampleEvents.ready(e=>{fail()})
            "#),
        ] {
            files.push(script(name, text.into())?.unwrap());
        }
        compile_scripts(inputs::select(files, Some(&loaded))?, table)
    };
    let body = r#"
        const ignored = "SampleEvents.ready(e=>{fail()})";
        OtherEvents.ready(e=>{fail()});
        SampleEvents /* comment */ .ready(e=>{ second() })
        SampleEvents.ready(e=>{ third() });
        ServerEvents.tags('item',e=>{e.add('test:t','test:i')})
    "#;
    let result = run(body).unwrap();
    let callbacks = &result.snapshot.callbacks;
    assert_eq!(callbacks.len(), 3);
    for ((owner, program), expected) in callbacks.iter().zip(["first()", "second()", "third()"]) {
        assert!(matches!(owner, crate::server_events::Compiler::Plain(l) if std::ptr::eq(*l, &LISTENER)));
        let (body, limit) = program.downcast_ref::<(String, mod_api::serde_json::Value)>().unwrap();
        assert_eq!(body, expected);
        assert_eq!(*limit, 42);
    }
    assert_eq!(result.snapshot.item_tags.len(), 1);
    assert!(run("\nSampleEvents.ready(e=>{fail()})").err().unwrap()
        .contains("server_scripts:sub.js:2: SampleEvents.ready: rejected callback"));
    let root = script("sub.js", "SampleEvents.ready(e=>{fail()})".into()).unwrap().unwrap();
    assert!(inputs::select(vec![root], Some(&Default::default())).unwrap().is_empty());
}

#[test]
fn immediate_command_listeners_keep_lexical_bindings_and_order() {
    use crate::server_events::{Listener, Program};
    static OWNER: Listener = Listener {
        owner: "test_lexical",
        compile: |_, event, g, f| {
            if event != "ServerEvents.commandRegistry" { return None; }
            Some((|| {
                let class = g.literal(&["$Arg"])?;
                let helper = g.function(&["pick"])?;
                Ok(Arc::new(format!("{class} {} {}", helper.body.trim(), f.body.trim())) as Program)
            })())
        },
    };
    OWNER.register();
    let loaded = [OWNER.owner.to_string()].into_iter().collect();
    let active = Active::default();
    let mut table = active.table(None).unwrap();
    table.loaded = Some(&loaded);
    let mixed = r#"
        ServerEvents.commandRegistry(e=>{before()});
        (function () {
            'use strict';
            var $Arg = Java.loadClass("a.First");
            function pick(x) { return x; }
            ServerEvents.commandRegistry(function (e) { first() });
            ServerEvents.commandRegistry(function (e) { first() });
        })();
        (function () {
            var $Arg = Java.loadClass("b.Second");
            ServerEvents.commandRegistry(e=>{second()});
            function pick(x) { return 2; }
        })();
        ServerEvents.commandRegistry(e=>{after()});
        ServerEvents.recipes(e=>{});
    "#;
    let late = "// priority: -1\nconst $Arg='global'; function pick(x,y){return y;} ServerEvents.recipes(e=>{})";
    let files = vec![script("mix.js", mixed.into()).unwrap().unwrap(), script("late.js", late.into()).unwrap().unwrap()];
    let files = inputs::select(files, Some(&loaded)).unwrap();
    let snapshot = compile_scripts(files, table).unwrap().snapshot;
    let seen: Vec<_> = snapshot.callbacks.iter().map(|(_, p)| p.downcast_ref::<String>().unwrap().as_str()).collect();
    assert_eq!(seen, [
        r#""global" return y; before()"#, r#""a.First" return x; first()"#,
        r#""a.First" return x; first()"#, r#""b.Second" return 2; second()"#, r#""global" return y; after()"#,
    ]);
    assert_eq!(snapshot.globals.literal(&["$Arg"]).unwrap(), "global");
}

#[test]
fn immediate_projection_requires_an_unconditional_complete_call() {
    static OWNER: crate::server_events::Listener = crate::server_events::Listener {
        owner: "test_unconditional", compile: |_, _, _, _| None,
    };
    OWNER.register();
    let loaded = [OWNER.owner.to_string()].into_iter().collect();
    let call = "ServerEvents.commandRegistry(e=>{run()});";
    for source in [
        format!("(function(){{{call}}});"),
        format!("function later(){{{call}}} later();"),
        format!("if (ok)\n(function(){{{call}}})();"),
        format!("ok && (function(){{{call}}})();"),
        format!("run\n(function(){{{call}}})();"),
        format!("const run=function named(){{}}\n(function(){{{call}}})();"),
        format!("const obj={{}}\n(function(){{{call}}})();"),
        format!("(function(){{if (ok) {call}}})();"),
        format!("(function(){{function later(){{{call}}}}})();"),
        format!("(function(){{{call} unknown();}})();"),
        format!("(function(){{{call}}})(arg);"),
        format!("(function(){{{call}}})().next();"),
        format!("(function(){{var Java=Java.loadClass('x'); {call}}})();"),
        format!("(function(){{var x=Java.loadClass('a'); function x(){{}} {call}}})();"),
    ] {
        let file = script("skip.js", source.clone()).unwrap().unwrap();
        assert!(inputs::select(vec![file], Some(&loaded)).unwrap().is_empty(), "{source}");
    }
}

#[test]
fn server_tree() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("kjs-{}-{nonce}", std::process::id()));
    let dir = root.join("kubejs/server_scripts");
    let write = |path: &str, text: &str| {
        let target = dir.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    };
    fs::create_dir_all(root.join("kubejs/config")).unwrap();
    fs::write(root.join("kubejs/config/common.json"), r#"{"packmode":"expert"}"#).unwrap();
    let recipe = |id: &str| format!("ServerEvents.recipes(e=>{{e.custom({{type:'a:b'}}).id('a:{id}')}})");
    write("ports71.js", &format!("// requires: a\r// packmode: expert\rimport type from 'x'\r{}", recipe("root")));
    write("z/levels/sub.ts", &format!("// priority: 42\nPlayerEvents.loggedIn(e=>{{e.custom('not a recipe')}});\n{}", recipe("first")));
    write("A/a.js", "ServerEvents /* gap */ . recipes(e=>{e.custom({type:'a:b'}).id(sharedKey)})");
    write("lib/keys.js", "// priority: 2\nconst sharedKey = 'a:middle'");
    write("a/b/c/d/e/f/g/h/i/j.js", &recipe("deep"));
    for name in ["a/b/c/d/e/f/g/h/i/j/k.js", "ignored.d.ts", "wrong.JS"] {
        write(name, "ServerEvents[method](f)");
    }
    for (i, header) in ["// requires: client", "// requires: a\n// requires: b", "// packmode: normal", "// ignore: true"].iter().enumerate() {
        write(&format!("{i}.js"), &format!("{header}\nServerEvents[method](f)"));
    }
    write("other.js", r#"/* ServerEvents.recipes(f) */
        PlayerEvents.loggedIn(e=>{e.recipes("bad")})
        ServerEvents.tick(e=>{console.log("ServerEvents.recipes(f)")})"#);
    let loaded = ["a".to_owned()].into_iter().collect();
    let run = || compile_scripts(collect(&root, Some(&loaded))?, Active::default().table(None)?);
    let rows = run().unwrap().added;
    assert_eq!(rows.iter().map(|r|r.0.as_str()).collect::<Vec<_>>(),
        ["recipe/a:first","recipe/a:middle","recipe/a:deep","recipe/a:root"]);
    write("z/duplicate.js", "ServerEvents.recipes(e=>{e.custom({type:'a:last'}).id('a:root')})");
    let rows = run().unwrap().added;
    assert_eq!(rows.len(), 4);
    assert_eq!(mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(&rows[3].1).unwrap()["type"], "a:last");
    for bad in ["ServerEvents[method](f)", "const s=ServerEvents; s.recipes(f)", "ServerEvents.recipes(dynamic)", "if(flag) {ServerEvents.recipes(f)}", "eval(code)", "this['ServerEvents'].recipes(f)", "\x60\x24{ServerEvents.recipes(f)}\x60"] {
        write("z/duplicate.js", &format!("// header\n{bad}"));
        let err = run().err().unwrap();
        assert!(err.contains("server_scripts:z/duplicate.js:2:"), "{err}");
    }
}

#[test]
fn tag_scripts_share_selection_order_and_globals_with_recipes() {
    use crate::recipes::item_tags::Op;
    let loaded = ["a".to_owned()].into_iter().collect();
    let input = ScriptInput { loaded: Some(&loaded), mode: "expert", folder: "server_scripts" };
    let mut files = Vec::new();
    for (path, body) in [
        ("z.js", r#"ServerEvents.tags('item', e=>{e.add('a:t', ids)})
            ServerEvents.recipes(e=>{e.custom({type:'a:b'}).id('a:once')})
            ServerEvents.tags('item', e=>{e.add('a:t','a:last')})"#),
        ("other/deep/q.js", "// priority: 5\n// requires: a\n// packmode: expert\nServerEvents.tags('item', e=>{e.add('a:t','a:first')})"),
        ("A.js", "if (Platform.isLoaded('a')) {ServerEvents.tags('item', e=>{e.add('a:t','a:guard')})}"),
        ("b.js", "ServerEvents.tags('item',e=>{e.add('a:t',ids)}); if (Platform.isLoaded('a')) {ServerEvents.tags('item',e=>{e.add('a:t','a:middle')})} ServerEvents.tags('item',e=>{e.add('a:t','a:end')})"),
        ("c.js", "if (Platform.isLoaded('absent')) {ServerEvents.tags('item',e=>{unsupported()})}"),
        ("zz/defs.js", "const ids=['a:shared']"),
        ("skip.js", "// ignored: true\nServerEvents.tags(bad)"),
        ("mode.js", "// packmode: easy\nServerEvents.tags(bad)"),
        ("client.js", "// requires: client\nServerEvents.tags(bad)"),
        ("missing.js", "// requires: absent\nServerEvents.tags(bad)"),
        ("literal.js", "const text='ServerEvents.tags(bad)'"),
    ] {
        files.extend(preprocess(format!("server_scripts:{path}"), body.into(), Some(&input)).unwrap());
    }
    let selected = inputs::select(files, Some(&loaded)).unwrap();
    assert_eq!(selected.len(), 6);
    let active = Active::default();
    let mut table = active.table(None).unwrap();
    table.loaded = Some(&loaded);
    let result = compile_scripts(selected, table).unwrap();
    assert_eq!(result.added.len(), 1);
    assert_eq!(result.snapshot.item_tags.as_ref(), ["a:first","a:guard","a:shared","a:middle","a:end","a:shared","a:last"]
        .map(|item| Op::Add { tag: "a:t".into(), items: vec![item.into()] }));
    let bad = script("q.js", "PlayerEvents.loggedIn(e=>{\nServerEvents.tags('item',f)})".into()).unwrap().unwrap();
    assert!(inputs::select(vec![bad], Some(&loaded)).err().unwrap().contains("q.js:2:"));
}

#[test]
fn registry_targets_distinguish_absence_empty_and_membership_across_reloads() {
    use crate::recipes::item_tags::{Op, Registry, apply_registry};
    let source = r##"
        ServerEvents.tags("entity_type", e => { e.add("test:group", "@sample") })
        ServerEvents.tags("minecraft:entity_type", e => {
            e.remove("test:group", "sample:old")
            e.add("test:group", ["#test:base", "sample:new"])
        })
        ServerEvents.tags("sample:entity_type", e => { e.add("test:group", "sample:old") })
        ServerEvents.tags("worldgen/biome", e => { e.add("test:group", "sample:biome") })
    "##;
    let selected = inputs::select(vec![script("custom/tags.js", source.into()).unwrap().unwrap()], None).unwrap();
    let snapshot = compile_scripts(selected, Active::default().table(None).unwrap()).unwrap().snapshot;
    assert!(snapshot.item_tags.is_empty());
    let events = snapshot.registry_events;
    assert_eq!(events.keys().count(), 3);
    let mut warnings = Vec::new();
    let custom = "sample:entity_type";
    assert!(events.resolve(custom, None, |s| warnings.push(s)).unwrap().is_empty());
    assert!(warnings[0].contains("custom/tags.js") && warnings[0].contains("no tag registry provider"));
    let empty = events.resolve(custom, Some(&[]), |s| warnings.push(s)).unwrap();
    assert!(matches!(&empty[..], [Op::Add { items, .. }] if items.is_empty()));
    assert!(warnings[1].contains("no such element sample:old"));
    let mut files = Vec::new();
    for (key, members, expected) in [
        (custom, vec!["sample:old"], vec!["sample:old"]),
        ("minecraft:entity_type", vec!["sample:old","sample:new"], vec!["sample:new","#test:base","sample:new"]),
        ("minecraft:worldgen/biome", vec!["sample:biome"], vec!["sample:biome"]),
    ] {
        let ids = members.iter().copied().map(str::to_owned).collect::<Vec<_>>();
        let ops = events.resolve(key, Some(&ids), |w| panic!("{w}")).unwrap();
        let kind = Registry::from_key(key);
        apply_registry(kind, &ops, &mut files, &Default::default(), |id| members.contains(&id), |_| {});
        let folder = match key {
            "minecraft:entity_type" => "entity_type",
            "minecraft:worldgen/biome" => "worldgen/biome",
            _ => "sample/entity_type",
        };
        let layers = &files.iter().find(|f| f.0 == format!("tags/test:{folder}/group")).unwrap().1;
        assert_eq!(layers.len(), 1);
        let row: mod_api::serde_json::Value = mod_api::serde_json::from_slice(&layers[0]).unwrap();
        assert_eq!(row["values"], mod_api::serde_json::json!(expected));
    }
    let changed = events.resolve("minecraft:entity_type", Some(&["sample:new".into()]), |w| panic!("{w}")).unwrap();
    assert!(matches!(&changed[0], Op::Add { items, .. } if items == &["sample:new"]));
}
