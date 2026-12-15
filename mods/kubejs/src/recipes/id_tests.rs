use super::*;
use mod_api::serde_json::json;
use filter::{Candidate, State};

struct Schema(Option<&'static str>);

impl SchemaProvider for Schema {
    fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> {
        Ok(Some(&["name"]))
    }

    fn encode(&self, _: &SchemaCall) -> Result<Value, String> {
        Ok(json!({"type":"t:m", "zz":[true, null, {"a":2.5}]}))
    }

    fn create_id(&self, call: &SchemaCall, _: &[BuilderStep], _: &Value, _: bool)
        -> Result<CreateId, String>
    {
        assert!(call.id.is_empty());
        Ok(CreateId {
            serialization_type: "resolved:machine".into(),
            unique: self.0.map(String::from),
            json_keys: Some(["zz", "a", "type"].map(String::from).into()),
        })
    }
}

const AUTO: &str = "ServerEvents.recipes(e => {e.recipes.test.machine('abc')})";

#[test]
fn interleaved_declarations_keep_listener_order_and_recipe_offsets() {
    let mut ids = ServerRecipeIds::delegated_only();
    let source = r#"const before = 'm:early'
ServerEvents.recipes(e => {
    e.custom({type:'m:t', out:after}).id(before)
})
const after = 'm:late' // 한글
ServerEvents.commandRegistry(function (e) { e.register(after) })
function lookup(arg) { return arg }
PlayerEvents.loggedIn((e) => { e.notify(before) })
ServerEvents.recipes(e => {
    e.custom({type:'m:t', out:before}).id(after)
})"#;
    let script = ids.load_script(source.to_owned()).unwrap();
    assert_eq!(script.source.len(), source.len());
    assert_eq!(script.bindings.iter().map(|b| b.line).collect::<Vec<_>>(), [6, 8]);
    let globals = ids.globals();
    assert_eq!(globals.literal(&["after"]).unwrap(), "m:late");
    assert_eq!(globals.function(&["lookup"]).unwrap().first_line, 7);
    let edits = ids.compile_loaded(&script, &[], &(), &Schema(None), |_,_| Ok(()), |_| panic!()).unwrap();
    let rows = edits.into_iter().map(|e| match e {
        Edit::Add(recipe) => (recipe.id, recipe.line),
        _ => panic!(),
    }).collect::<Vec<_>>();
    assert_eq!(rows, [("m:early".into(), 3), ("m:late".into(), 10)]);
}

#[test]
fn late_declaration_failure_does_not_leak_prefix_or_repeat_mutations() {
    let mut ids = ServerRecipeIds::delegated_only();
    let first = "const rows = []; rows.push('a'); ServerEvents.recipes(e=>{});";
    for tail in ["const rows = []", "notBound()", "const late = missing.name"] {
        assert!(ids.load_script(format!("{first}\n{tail}")).is_err());
        assert!(ids.globals().literal(&["rows"]).is_err());
    }
    let script = ids.load_script(format!("{first}\nrows.push('b')")).unwrap();
    assert!(script.has_callbacks());
    assert_eq!(ids.globals().literal(&["rows"]).unwrap(), json!(["a","b"]));
}

#[test]
fn shared_literals_commit_only_after_the_whole_file_succeeds() {
    let mut ids = ServerRecipeIds::delegated_only();
    assert!(run(&mut ids, "const num = 3; const Obj = {inner:{id:'a:b', n:num}};").unwrap().is_empty());
    assert!(run(&mut ids, "const Obj = {};").is_err());
    assert!(run(&mut ids, "const Alias = Obj.inner; unknown()").is_err());
    assert!(run(&mut ids, "const Alias = Obj.inner;").is_ok());
    for expr in ["Alias.missing", "Obj[dynamic]", "Obj.inner.id()", "Obj.inner.__proto__"] {
        let src = format!("ServerEvents.recipes(e=>{{\ne.custom({{type:'a:t', x:{expr}}}).id('a:b')}})");
        assert_eq!(run(&mut ids, &src).unwrap_err().line, 2);
    }
    let src = "ServerEvents.recipes(e=>{e.custom({type:'a:t', x:Alias.n}).id(Alias.id)})";
    assert_eq!(run(&mut ids, src).unwrap(), ["a:b"]);
    assert!(run(&mut ServerRecipeIds::delegated_only(), src).is_err());
}

#[test]
fn delegated_only_defers_take_id_even_with_a_known_unique_key() {
    let mut ids = ServerRecipeIds::delegated_only();
    let edits = ids.compile(AUTO, &[], &(), &Schema(Some("a:b/c")), |_,_| Ok(()), |_| panic!()).unwrap();
    assert!(matches!(&edits[..], [Edit::PendingJson { base, .. }] if base == "resolved:kjs/a_b/c"));
    let mut counters = ProviderIdCounters::default();
    assert_eq!(counters.next_index("one:recipe", "a:b").unwrap(), 0);
    assert_eq!(counters.next_index("two:recipe", "a:b").unwrap(), 0);
    assert_eq!(counters.next_index("one:recipe", "a:b").unwrap(), 1);
}

fn run(ids: &mut ServerRecipeIds, src: &str) -> Result<Vec<String>, Error> {
    ids.compile(src, &[], &(), &Schema(Some("a:b/c")), |_, _| Ok(()), |_| panic!())
        .map(|edits| edits.into_iter().map(|e| match e {
            Edit::Add(r) => r.id,
            _ => panic!(),
        }).collect())
}

#[test]
fn crafting_result_ids_share_the_reload_scope_and_use_the_final_serializer() {
    let value = json!({"type":"t:m"});
    let row = Candidate { state: State::Original, original_id:"minecraft:kjs/mod_a_b_c",
        id:"t:changed", serializer:"t:m", json:&value };
    let mut ids = ServerRecipeIds::new(&[row], false).unwrap();
    let source = r#"ServerEvents.recipes(e=>{
        e.shaped('2x mod:a/b.-__c_', ['A'], {A:'t:x'})
        e.shapeless(Item.of('mod:a_b_c',3), ['t:y'])
        e.shapeless('mod:a_b_c',['t:y']).keepIngredient(0)
        e.shaped('kubejs:gear',['A'],{A:'t:y'}).damageIngredient(0)
        e.shapeless('minecraft:gear',['t:y'])
        e.shapeless('kubejs:gear',['t:y'])
    })"#;
    assert_eq!(run(&mut ids, source).unwrap(), [
        "minecraft:kjs/mod_a_b_c_2", "minecraft:kjs/mod_a_b_c_3",
        "kubejs:kjs/mod_a_b_c", "kubejs:kjs/gear", "minecraft:kjs/gear", "minecraft:kjs/gear_2"
    ]);
    assert_eq!(run(&mut ids, "ServerEvents.recipes(e=>{e.shapeless('mod:a_b_c',['t:x'])})").unwrap(),
        ["minecraft:kjs/mod_a_b_c_4"]);
    assert!(crate::recipes::compile(source).is_err());
}

#[test]
fn crafting_hash_uses_original_ingredient_objects_and_source_marker() {
    for (s, raw) in [
        ("e.shaped('t:x',['BA'],{B:'#t:ores',A:'t:a'})",
         r#"{"type":"minecraft:crafting_shaped","result":{"id":"t:x"},"pattern":["BA"],"key":{"B":{"tag":"t:ores"},"A":{"item":"t:a"}}}"#),
        ("e.shapeless('t:x',['t:a','#t:ores'])",
         r#"{"type":"minecraft:crafting_shapeless","result":{"id":"t:x"},"ingredients":[{"item":"t:a"},{"tag":"t:ores"}]}"#)
    ] {
        let mut ids = ServerRecipeIds::new(&[], true).unwrap();
        let script = format!("ServerEvents.recipes(e=>{{{s}}})");
        let edits = ids.compile(&script,&[],&(),&Schema(None),|_,_|Ok(()),|_|Ok(("file".into(),7))).unwrap();
        let Edit::Add(r) = &edits[0] else { panic!() };
        assert_eq!(r.id, format!("minecraft:kjs/{}",json_hash::ordered(raw,"file",7).unwrap()));
    }
}

#[test]
fn reserves_original_map_keys_even_after_removal_and_across_scripts() {
    let value = json!({"type":"t:m"});
    let mut row = Candidate { state: State::Original, original_id: "resolved:kjs/a_b/c",
        id: "t:changed", serializer: "t:m", json: &value };
    let mut ids = ServerRecipeIds::new(std::slice::from_ref(&row), false).unwrap();
    let two = "ServerEvents.recipes(e => {
        e.recipes.test.machine('x') // ASI
        e.recipes.test.machine('y');
    })";
    assert_eq!(run(&mut ids, two).unwrap(), ["resolved:kjs/a_b/c_2", "resolved:kjs/a_b/c_3"]);
    assert_eq!(run(&mut ids, AUTO).unwrap(), ["resolved:kjs/a_b/c_4"]);
    row.state = State::Unresolved;
    assert!(ServerRecipeIds::new(&[row], false).is_err());
}

#[test]
fn explicit_ids_do_not_change_take_id_suffixes() {
    let mut ids = ServerRecipeIds::new(&[], false).unwrap();
    run(&mut ids, "ServerEvents.recipes(e=>{e.recipes.test.machine('x').id('resolved:kjs/a_b/c')})").unwrap();
    assert_eq!(run(&mut ids, AUTO).unwrap(), ["resolved:kjs/a_b/c"]);
    assert_eq!(run(&mut ids, AUTO).unwrap(), ["resolved:kjs/a_b/c_2"]);
}

#[test]
fn custom_hash_keeps_source_order_through_schema_validation_and_deferred_ids() {
    struct Custom(bool);
    impl SchemaProvider for Custom {
        fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> {
            panic!("event.custom does not invoke constructors")
        }
        fn raw_json_id(&self, _: &str) -> bool { self.0 }
        fn encode(&self, call: &SchemaCall) -> Result<Value, String> {
            assert!(!self.0 && call.deserialize && call.id.is_empty());
            assert_eq!(call.fields["z"][0]["n"].as_i64(), Some(250));
            assert_eq!(call.fields["z"][0]["a"].as_i64(), Some(0));
            if call.fields["a"] != "t:one" { return Err("invalid field".into()); }
            Ok(json!({"type":call.schema,"z":call.fields["z"]}))
        }
        fn create_id(&self, call: &SchemaCall, steps: &[BuilderStep], body: &Value, _: bool)
            -> Result<CreateId, String>
        {
            assert!(steps.is_empty());
            assert_eq!(body.as_object(), Some(&call.fields));
            Ok(CreateId { serialization_type: call.schema.clone(), unique: None, json_keys: None })
        }
    }
    // JsonIO.getJsonHashString from 2101.7.2-build.381, with SourceLine appended.
    for (literal, hash) in [
        ("z:[{n:2.5e2,a:-0.0},-0.0,1.25],type:'test:mix',a:'t:one'", "n7mfhoklgq01g6v7a8fz7c2i"),
        ("a:'t:one',type:'test:mix',z:[{n:250.0,a:0},-0.0,1.25]", "6jb47p28ky1k4ig4y6mpcluj6"),
        ("z:[{a:0,n:250},-0.0,1.25],type:'test:mix',a:'t:one'", "e4smgevkhlr6k2xbwwlszsm7c"),
    ] {
        let src = format!("ServerEvents.recipes(e=>{{e.custom({{{literal}}})}})");
        let compile = |ids: &mut ServerRecipeIds, raw, src: &str| ids.compile(src, &[], &(),
            &Custom(raw), |_,_| Ok(()), |_| Ok(("s.js".into(),12)));
        let base = format!("test:kjs/{hash}");
        let mut ids = ServerRecipeIds::new(&[],false).unwrap();
        assert!(compile(&mut ids, false, &src.replace("t:one","bad")).is_err());
        let [Edit::Add(first)] = &compile(&mut ids,false,&src).unwrap()[..] else { panic!() };
        assert_eq!(first.id,base);
        assert!(first.json.contains("t:one") && !first.json.contains("_kubejs_changed_marker"));
        let [Edit::Add(second)] = &compile(&mut ids,true,&src).unwrap()[..] else { panic!() };
        assert_eq!(second.id,format!("{base}_2"));
        let edits = compile(&mut ServerRecipeIds::delegated_only(),false,&src).unwrap();
        assert!(matches!(&edits[..], [Edit::PendingJson { base: b, json, .. }] if b == &base && json == &first.json));
    }
}

#[test]
fn ordered_json_hash_matches_installed_json_io() {
    let raw = r#"{"type":"immersiveengineering:cloche","input":{"item":"minecraft:melon_seeds"},"render":{"type":"immersiveengineering:stem","attachedStem":"minecraft:attached_melon_stem","crop":"minecraft:melon","stem":"minecraft:melon_stem"},"results":[{"item":"minecraft:melon"},{"item":"minecraft:melon_seeds"}],"soil":{"item":"minecraft:dirt"},"time":160}"#;
    let key = json_hash::ordered(raw,"server_scripts:recipes/mods/immersive_garden_cloche.js",536).unwrap();
    assert_eq!(key, "hacpe3hvh4mw7b4rcliaoct8");
}

#[test]
fn failure_rolls_back_pending_and_does_not_invent_authority() {
    let mut ids = ServerRecipeIds::new(&[], false).unwrap();
    let bad = "ServerEvents.recipes(e=>{e.recipes.test.machine('ok'); e.recipes.test.machine()})";
    assert!(run(&mut ids, bad).is_err());
    assert_eq!(run(&mut ids, AUTO).unwrap(), ["resolved:kjs/a_b/c"]);
    let err = super::super::compile_with_schemas(AUTO, &[], &(), &Schema(Some("a"))).unwrap_err();
    assert!(err.message.contains("server reload state"));
    for key in [None, Some(""), Some("BAD")] {
        assert!(ids.compile(AUTO, &[], &(), &Schema(key), |_,_| Ok(()),
            |_| Err("unknown source".into())).is_err());
    }
}

#[test]
fn hash_fallback_uses_gson_order_source_line_and_common_property() {
    // Independent digest of the DataOutputStream bytes: 3eea4d84a4c5816c2792928b3b35f5fa.
    for (ignore, key) in [(false, None), (false, Some("")), (true, Some("skip"))] {
        let mut ids = ServerRecipeIds::new(&[], ignore).unwrap();
        let edits = ids.compile(AUTO, &[], &(), &Schema(key), |_,_| Ok(()),
            |_| Ok(("src.js".into(), 13))).unwrap();
        let [Edit::Add(r)] = &edits[..] else { panic!() };
        assert_eq!(r.id, "resolved:kjs/3q3985j4l148ihvkcapod8wze");
        assert_eq!(r.serializer, "t:m");
        assert!(!r.json.contains("_kubejs_changed_marker"));
    }
    let body = json!({"a":1, "b":2});
    for order in [vec!["a"], vec!["a","a"], vec!["a","c"], vec!["a","b","c"]] {
        assert!(json_hash::unique(&body, order.into_iter().map(String::from).collect(), "s", 1).is_err());
    }
}
