use super::*;
pub(super) static SCREEN_TEST:std::sync::Mutex<()>=std::sync::Mutex::new(());
use mod_api::serde_json::json;

fn sample() -> Runtime {
    let mut rt=Runtime::default();
    for (i,name) in ["Red Ore","Blue Ore","Red Rock"].iter().enumerate() {
        rt.add_item(i,&format!("unit:{i}"),json!({"variant":i}),"Example Mod",
            &[format!("common:group/{i}")],false,||vec![name.to_string(),"Hot".into()]);
    }
    rt.finish();
    rt
}

#[test]
fn search_tokens_and_default_modes() {
    let rt=sample();
    assert_eq!(rt.filtered(r#""Red Ore"|#group/2"#),[0,2]);
    assert_eq!(rt.filtered(r"@examplemod ore -blue $hot"),[0]);
    assert_eq!(rt.filtered("missing -blue"),[0,2]);
    assert_eq!(rt.filtered(r"red\ rock"),[2]);
    assert_eq!(rt.filtered("@ | #"),[0,1,2]);
    assert!(rt.filtered("#common").is_empty());
    assert!(rt.filtered("$red").is_empty());
    assert!(rt.filtered("&unit").is_empty());
}

#[test]
fn tags_and_uid() {
    let mut rt=Runtime::default();
    for (i,value) in ["water","water","healing"].iter().enumerate() {
        rt.add_item(i,"minecraft:potion",json!({"minecraft:potion_contents":{"potion":value}}),
            "Minecraft",&[],false,||vec![value.to_string()]);
    }
    rt.add_item(3,"unit:a",Value::Null,"unit",&[HIDDEN_TAG.into()],false,Vec::new);
    rt.add_item(4,"unit:b",Value::Null,"unit",&[],true,Vec::new);
    rt.finish();
    assert_eq!(rt.items.len(),4);
    assert_eq!(rt.filtered(""),[0,1]);
    assert_eq!(rt.items[0].handle,1);
    assert_eq!(rt.items[1].handle,2);
}

#[test]
fn registration_replaces_in_place_but_creative_collection_keeps_first() {
    let mut rt=Runtime::default();
    let id="unit:sample";
    rt.add_creative_item(1,id,json!({"v":1}),"Unit",&[],false,||vec!["First".into()]);
    assert!(rt.add_creative_item(2,id,json!({"v":2}),"Unit",&[],false,
        ||panic!("duplicate creative stack should not be rendered")).is_none());
    assert_eq!(rt.items[0].handle,1);
    rt.add_item(3,"unit:other",Value::Null,"Unit",&[],false,Vec::new);
    let item=rt.add_item(4,id,json!({"v":4}),"Unit",&["unit:metal".into()],false,
        ||vec!["Last".into(),"Polished".into()]).unwrap();
    item.count=5;
    item.damage=7;
    rt.finish();
    assert_eq!(rt.items.iter().map(|i|i.handle).collect::<Vec<_>>(),[4,3]);
    assert_eq!((rt.items[0].count,rt.items[0].damage),(5,7));
    assert!(rt.filtered("first").is_empty());
    assert_eq!(rt.filtered("last $polished #metal"),[0]);
    rt.remove_items(|_,c|c["v"]==4);
    assert_eq!(rt.filtered(""),[1]);
}

#[test]
fn live_readd_updates_manager_and_restores_existing_search_element() {
    let mut rt=Runtime::default();
    let id="unit:sample";
    rt.add_item(1,id,json!({"v":1}),"Unit",&[],false,||vec!["Original".into()]);
    rt.add_item(2,"minecraft:stone",Value::Null,"Minecraft",&[],false,Vec::new);
    rt.finish();
    rt.remove_items(|_,c|c["v"]==1);
    assert_eq!(rt.filtered(""),[0]);
    rt.add_item(3,id,json!({"v":3}),"Unit",&[],false,||vec!["New".into()]).unwrap();
    assert_eq!(rt.filtered("original"),[1]);
    assert_eq!(rt.items[1].handle,1);
    assert!(rt.filtered("new").is_empty());
    rt.remove_items(|_,c|c["v"]==1);
    assert_eq!(rt.filtered(""),[0,1]);
    rt.remove_items(|_,c|c["v"]==3);
    assert_eq!(rt.filtered(""),[0]);
}

#[test]
fn category_visibility() {
    let mut rt=sample();
    rt.category("unit:empty",&[]);
    rt.category("unit:explicit",&[]).recipes.push("a".into());
    rt.categories[1].hidden=true;
    let cat=rt.category("unit:cook",&["unit:0","unit:1"]);
    cat.recipes.push("a".into());
    assert_eq!(rt.visible_categories().count(),1);
    rt.categories[2].hidden_recipes.insert("a".into());
    assert_eq!(rt.visible_categories().count(),0);
    rt.categories[2].hidden_recipes.clear();
    rt.remove_items(|id,_|id=="unit:0");
    assert_eq!(rt.visible_categories().count(),1);
    rt.remove_items(|id,_|id=="unit:1");
    assert_eq!(rt.visible_categories().count(),0);
}

#[test]
fn registration_to_screen_and_replacement() {
    let _guard=SCREEN_TEST.lock().unwrap_or_else(|e|e.into_inner());
    use std::sync::atomic::AtomicBool;
    static REMOVE:AtomicBool=AtomicBool::new(true);
    struct Listener;
    impl Plugin for Listener {
        fn uid(&self)->&'static str {"unit:listener"}
        fn register_categories(&self,r:&mut Runtime) {r.category("unit:test",&[]);}
        fn register_recipes(&self,r:&mut Runtime) {r.categories[0].recipes.push("r".into());}
        fn on_runtime_available(&self,r:&mut Runtime) {
            assert_eq!(r.visible_categories().count(),1);
            if REMOVE.load(Ordering::Acquire) {
                r.remove_items(|_,components|components["variant"]==1);
                r.hide_categories(|id|id=="unit:test");
            }
        }
    }
    assert!(register_plugin(&Listener));
    assert!(!register_plugin(&Listener));
    for remove in [true,false] {
        REMOVE.store(remove,Ordering::Release);
        request_refresh();
        let mut r=Runtime::begin();
        r.items=sample().items;
        r.finish();
        install(r);
        let f=frame(100.,160.,80.,&[]).unwrap();
        assert_eq!(f.slots.len(),if remove {2}else{3});
        assert_eq!(filtered_items(|_,indices|indices.len()),Some(f.slots.len()));
        let (_,x,y)=f.slots[1];
        assert_eq!(item_under_mouse([x,y], |i|i.components["variant"].clone()),Some(json!(if remove {2}else{1})));
        assert_eq!(runtime().unwrap().visible_categories().count(),usize::from(!remove));
        stop();
    }
}
