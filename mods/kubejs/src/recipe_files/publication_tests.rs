use super::*;
use mod_api::serde_json::{self, Value, json};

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
fn contribution_is_atomic_across_callbacks_errors_and_reloads() {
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
