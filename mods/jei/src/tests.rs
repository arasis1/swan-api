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

#[test]
fn bookmarks_toggle_dedup_reorder_capacity_and_persistence() {
    let mut list = BookmarkList::default();
    let stone_null = Bookmark::item("minecraft:stone", Value::Null);
    let stone_empty = Bookmark::item("minecraft:stone", json!({}));
    assert_eq!(list.toggle(stone_null.clone()), ToggleResult::Added(0));
    assert!(list.contains(BookmarkKind::Item, "minecraft:stone", &json!({})));
    // Empty object and null normalize to the same bare item.
    assert_eq!(list.toggle(stone_empty), ToggleResult::Removed(0));
    assert!(list.is_empty());

    let heal = Bookmark::item("minecraft:potion", json!({"minecraft:potion_contents":{"potion":"minecraft:healing"}}));
    let swift = Bookmark::item("minecraft:potion", json!({"minecraft:potion_contents":{"potion":"minecraft:swiftness"}}));
    let water = Bookmark::fluid("minecraft:water", Value::Null);
    assert_eq!(list.toggle(heal.clone()), ToggleResult::Added(0));
    assert_eq!(list.toggle(swift.clone()), ToggleResult::Added(1));
    assert_eq!(list.toggle(water.clone()), ToggleResult::Added(2));
    assert_eq!(list.len(), 3);
    assert!(list.move_slot(2, 0));
    assert_eq!(list.get(0), Some(&water));
    assert_eq!(list.get(1), Some(&heal));
    assert_eq!(list.get(2), Some(&swift));

    // JSON round-trip preserves order, kinds, and components.
    let json_text = list.to_json();
    let parsed = BookmarkList::from_text(&json_text);
    assert_eq!(parsed, list);

    // Tolerant TSV fallback parser.
    let tsv = "# comment\nminecraft:iron_ingot\t1\t\nfluid\tminecraft:lava\n";
    let from_tsv = BookmarkList::from_text(tsv);
    assert_eq!(from_tsv.len(), 2);
    assert_eq!(from_tsv.get(0), Some(&Bookmark::item("minecraft:iron_ingot", Value::Null)));
    assert_eq!(from_tsv.get(1), Some(&Bookmark::fluid("minecraft:lava", Value::Null)));

    // Capacity bound.
    let mut full = BookmarkList::default();
    for i in 0..bookmarks::MAX_BOOKMARKS {
        assert_eq!(full.toggle(Bookmark::item(format!("test:item_{i}"), Value::Null)), ToggleResult::Added(i));
    }
    assert_eq!(full.toggle(Bookmark::item("test:overflow", Value::Null)), ToggleResult::Full);
}

#[test]
fn recipe_and_usage_lookup_respects_visibility_catalysts_and_subtypes() {
    let mut rt = Runtime::default();
    rt.add_item(0, "minecraft:oak_planks", Value::Null, "Minecraft", &["minecraft:planks".into()], false, || vec!["Oak Planks".into()]);
    rt.add_item(1, "minecraft:stick", Value::Null, "Minecraft", &[], false, || vec!["Stick".into()]);
    rt.add_item(2, "minecraft:raw_iron", Value::Null, "Minecraft", &[], false, || vec!["Raw Iron".into()]);
    rt.add_item(3, "minecraft:iron_ingot", Value::Null, "Minecraft", &[], false, || vec!["Iron Ingot".into()]);
    rt.add_item(4, "minecraft:furnace", Value::Null, "Minecraft", &[], false, || vec!["Furnace".into()]);
    rt.add_item(5, "minecraft:crafting_table", Value::Null, "Minecraft", &[], false, || vec!["Crafting Table".into()]);
    rt.add_item(6, "minecraft:potion", json!({"minecraft:potion_contents":{"potion":"minecraft:healing"}}), "Minecraft", &[], false, || vec!["Potion of Healing".into()]);
    rt.add_item(7, "minecraft:potion", json!({"minecraft:potion_contents":{"potion":"minecraft:water"}}), "Minecraft", &[], false, || vec!["Water Bottle".into()]);
    rt.add_fluid("minecraft:water", true, Value::Null, BUCKET_VOLUME, "Minecraft", &[], "Water");

    rt.category("minecraft:crafting", &["minecraft:crafting_table"]);
    rt.category("minecraft:smelting", &["minecraft:furnace"]);
    rt.category("minecraft:brewing", &[]);
    rt.category("mod:mixer", &[]);

    rt.add_recipe(RecipeEntry {
        id: "minecraft:stick".into(),
        category: "minecraft:crafting".into(),
        kind: RecipeKind::CraftingShaped,
        width: 1,
        height: 2,
        inputs: vec![
            RecipeSlot::single(RecipeIngredient::item("minecraft:oak_planks", 1, Value::Null)),
            RecipeSlot::single(RecipeIngredient::item("minecraft:oak_planks", 1, Value::Null)),
        ],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:stick", 4, Value::Null))],
        cooking_time: None,
        experience: None,
        note: String::new(),
    });
    rt.add_recipe(RecipeEntry {
        id: "minecraft:iron_ingot_from_smelting".into(),
        category: "minecraft:smelting".into(),
        kind: RecipeKind::Smelting,
        width: 1,
        height: 1,
        inputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:raw_iron", 1, Value::Null))],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:iron_ingot", 1, Value::Null))],
        cooking_time: Some(200),
        experience: Some(0.7),
        note: String::new(),
    });
    rt.add_recipe(RecipeEntry {
        id: "minecraft:brew_healing".into(),
        category: "minecraft:brewing".into(),
        kind: RecipeKind::Brewing,
        width: 1,
        height: 2,
        inputs: vec![
            RecipeSlot::single(RecipeIngredient::item("minecraft:potion", 1, json!({"minecraft:potion_contents":{"potion":"minecraft:water"}}))),
            RecipeSlot::single(RecipeIngredient::item("minecraft:stick", 1, Value::Null)),
        ],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:potion", 1, json!({"minecraft:potion_contents":{"potion":"minecraft:healing"}})))],
        cooking_time: None,
        experience: None,
        note: String::new(),
    });
    rt.add_recipe(RecipeEntry {
        id: "mod:water_mix".into(),
        category: "mod:mixer".into(),
        kind: RecipeKind::Generic,
        width: 0,
        height: 0,
        inputs: vec![RecipeSlot::single(RecipeIngredient::fluid("minecraft:water", 250, Value::Null))],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:iron_ingot", 1, Value::Null))],
        cooking_time: Some(40),
        experience: None,
        note: String::new(),
    });
    rt.finish();

    assert_eq!(rt.recipes_for_item("minecraft:stick", &Value::Null).len(), 1);
    assert_eq!(rt.uses_for_item("minecraft:oak_planks", &Value::Null).len(), 1);
    // Furnace is a catalyst for minecraft:smelting -> shows smelting recipes in Uses!
    assert_eq!(rt.uses_for_item("minecraft:furnace", &Value::Null).len(), 1);
    // Subtype precision: healing potion has 1 recipe, water bottle has 0 recipes and 1 use.
    let heal_comp = json!({"minecraft:potion_contents":{"potion":"minecraft:healing"}});
    let water_comp = json!({"minecraft:potion_contents":{"potion":"minecraft:water"}});
    assert_eq!(rt.item_counts("minecraft:potion", &heal_comp), RecipeCounts { recipes: 1, uses: 0 });
    assert_eq!(rt.item_counts("minecraft:potion", &water_comp), RecipeCounts { recipes: 0, uses: 1 });
    // Fluid lookup.
    assert_eq!(rt.fluid_counts("minecraft:water", &Value::Null), RecipeCounts { recipes: 0, uses: 1 });
    // KubeJS hiding a category removes it from recipe lookup.
    assert_eq!(rt.recipes_for_item("minecraft:iron_ingot", &Value::Null).len(), 2);
    rt.hide_categories(|id| id == "mod:mixer");
    assert_eq!(rt.recipes_for_item("minecraft:iron_ingot", &Value::Null).len(), 1);
    // Hiding a specific recipe hides it from lookup.
    rt.category("minecraft:smelting", &[]).hidden_recipes.insert("minecraft:iron_ingot_from_smelting".into());
    assert!(rt.recipes_for_item("minecraft:iron_ingot", &Value::Null).is_empty());
}

#[test]
fn generic_json_recipe_parser_handles_modded_item_fluid_tag_and_chance() {
    let raw = json!({
        "type": "example:crusher",
        "ingredients": [
            "#c:ores/iron",
            {"fluid": "minecraft:water", "amount": 500}
        ],
        "results": [
            {"id": "minecraft:raw_iron", "count": 2},
            {"item": "minecraft:cobblestone", "chance": 0.25}
        ],
        "processingTime": 100,
        "experience": 0.5
    });
    let tags = |tag: &str| {
        if tag == "c:ores/iron" {
            vec!["minecraft:iron_ore".into(), "minecraft:deepslate_iron_ore".into()]
        } else {
            Vec::new()
        }
    };
    let entry = recipes::parse_generic_recipe("example:crush_iron", "example:crusher", &raw, &tags).unwrap();
    assert_eq!(entry.id, "example:crush_iron");
    assert_eq!(entry.category, "example:crusher");
    assert_eq!(entry.inputs.len(), 2);
    assert_eq!(entry.inputs[0].alternatives.len(), 2);
    assert_eq!(
        entry.inputs[1].alternatives[0],
        RecipeIngredient::fluid("minecraft:water", 500, Value::Null)
    );
    assert_eq!(entry.outputs.len(), 2);
    assert_eq!(entry.outputs[0].alternatives[0], RecipeIngredient::item("minecraft:raw_iron", 2, Value::Null));
    assert_eq!(entry.outputs[1].chance, Some(25.0));
    assert_eq!(entry.cooking_time, Some(100));
    assert_eq!(entry.experience, Some(0.5));
}

#[test]
fn recipe_viewer_navigation_tabs_paging_cycling_and_history() {
    let mut rt = Runtime::default();
    rt.add_item(0, "minecraft:oak_log", Value::Null, "Minecraft", &[], false, || vec!["Oak Log".into()]);
    rt.add_item(1, "minecraft:birch_log", Value::Null, "Minecraft", &[], false, || vec!["Birch Log".into()]);
    rt.add_item(2, "minecraft:oak_planks", Value::Null, "Minecraft", &[], false, || vec!["Oak Planks".into()]);
    rt.add_item(3, "minecraft:stick", Value::Null, "Minecraft", &[], false, || vec!["Stick".into()]);
    rt.add_item(4, "minecraft:charcoal", Value::Null, "Minecraft", &[], false, || vec!["Charcoal".into()]);
    rt.category("minecraft:crafting", &[]);
    rt.category("minecraft:smelting", &[]);
    rt.add_recipe(RecipeEntry {
        id: "minecraft:oak_planks".into(),
        category: "minecraft:crafting".into(),
        kind: RecipeKind::CraftingShapeless,
        width: 0,
        height: 0,
        inputs: vec![RecipeSlot {
            alternatives: vec![
                RecipeIngredient::item("minecraft:oak_log", 1, Value::Null),
                RecipeIngredient::item("minecraft:birch_log", 1, Value::Null),
            ],
            chance: None,
        }],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:oak_planks", 4, Value::Null))],
        cooking_time: None,
        experience: None,
        note: String::new(),
    });
    rt.add_recipe(RecipeEntry {
        id: "minecraft:stick".into(),
        category: "minecraft:crafting".into(),
        kind: RecipeKind::CraftingShaped,
        width: 1,
        height: 2,
        inputs: vec![
            RecipeSlot::single(RecipeIngredient::item("minecraft:oak_planks", 1, Value::Null)),
            RecipeSlot::single(RecipeIngredient::item("minecraft:oak_planks", 1, Value::Null)),
        ],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:stick", 4, Value::Null))],
        cooking_time: None,
        experience: None,
        note: String::new(),
    });
    rt.add_recipe(RecipeEntry {
        id: "minecraft:charcoal".into(),
        category: "minecraft:smelting".into(),
        kind: RecipeKind::Smelting,
        width: 1,
        height: 1,
        inputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:oak_log", 1, Value::Null))],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:charcoal", 1, Value::Null))],
        cooking_time: Some(200),
        experience: Some(0.15),
        note: String::new(),
    });
    rt.finish();

    let mut viewer = RecipeViewerState::default();
    assert!(!viewer.is_open());
    // Uses for oak_log spans 2 categories: crafting + smelting.
    assert!(viewer.open_uses(&rt, Bookmark::item("minecraft:oak_log", Value::Null)));
    let f0 = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 0).unwrap();
    assert_eq!(f0.tabs.len(), 2);
    assert_eq!(f0.category_id, "minecraft:crafting");
    assert_eq!(f0.cards[0].badge, "Shapeless");
    // Cycling tag slot alternates between oak_log (tick 0) and birch_log (tick 1).
    assert_eq!(
        f0.cards[0].slots[0].ingredient,
        Some(RecipeIngredient::item("minecraft:oak_log", 1, Value::Null))
    );
    let f1 = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 1).unwrap();
    assert_eq!(
        f1.cards[0].slots[0].ingredient,
        Some(RecipeIngredient::item("minecraft:birch_log", 1, Value::Null))
    );
    // Switch to smelting tab.
    viewer.select_tab(1);
    let f_smelt = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 0).unwrap();
    assert_eq!(f_smelt.category_id, "minecraft:smelting");
    assert!(f_smelt.cards[0].flame.is_some());
    assert!(f_smelt.cards[0].caption.contains("10.0s"));

    // Drill down into stick recipes (pushes onto history).
    assert!(viewer.open_recipes(&rt, Bookmark::item("minecraft:stick", Value::Null)));
    assert!(viewer.can_go_back());
    let f_stick = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 0).unwrap();
    assert_eq!(f_stick.cards[0].recipe_id, "minecraft:stick");
    // Back returns to oak_log uses (and remembers smelting tab).
    assert!(viewer.back());
    let f_back = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 0).unwrap();
    assert_eq!(f_back.category_id, "minecraft:smelting");
    // Open whole crafting category.
    assert!(viewer.open_category(&rt, "minecraft:crafting"));
    let f_cat = viewer.layout(&rt, 420.0, 260.0, [0.0, 0.0], 0).unwrap();
    assert_eq!(f_cat.tabs[0].recipe_count, 2);
    viewer.close();
    assert!(!viewer.is_open());
}

fn screen_with_stick_recipe() -> Runtime {
    // Build runtime with distinct mod/name/id orderings + a crafting recipe.
    let mut rt = Runtime::default();
    rt.add_item(0, "zzz:alpha", Value::Null, "Zeta", &[], false, || vec!["Alpha".into()]);
    rt.add_item(1, "minecraft:stick", Value::Null, "Minecraft", &[], false, || vec!["Stick".into()]);
    rt.add_item(2, "aaa:zebra", Value::Null, "AlphaMod", &[], false, || vec!["Zebra".into()]);
    rt.category("minecraft:crafting", &[]);
    rt.add_recipe(RecipeEntry {
        id: "minecraft:stick".into(),
        category: "minecraft:crafting".into(),
        kind: RecipeKind::CraftingShapeless,
        width: 0,
        height: 0,
        inputs: vec![RecipeSlot::single(RecipeIngredient::item("aaa:zebra", 1, Value::Null))],
        outputs: vec![RecipeSlot::single(RecipeIngredient::item("minecraft:stick", 4, Value::Null))],
        cooking_time: None,
        experience: None,
        note: String::new(),
    });
    rt.finish();
    rt
}

#[test]
fn show_item_recipes_respects_screen_lifecycle_and_output_focus() {
    let _guard = SCREEN_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let rt = screen_with_stick_recipe();
    stop();
    assert!(!show_item_recipes("minecraft:stick"));
    install(rt);
    assert!(!mod_screen_ready("example"));
    let modal = |owner| mod_screen_frame(owner, 420., 260., [0., 0.], 0);
    assert!(modal("example").is_none());
    assert!(mod_screen_ready("example"));
    assert!(!mod_screen_ready("other"));
    assert!(!show_item_recipes("minecraft:missing"));
    assert!(!mod_screen_viewer_open("example"));
    assert!(show_item_recipes("minecraft:stick"));
    assert!(mod_screen_viewer_open("example"));
    assert!(!show_item_recipes("aaa:zebra")); // input only, never an OUTPUT
    let opened = modal("example").unwrap();
    assert!(opened.grid.is_none() && opened.bookmarks.is_none());
    let viewer = opened.viewer.unwrap();
    assert_eq!(viewer.cards[0].recipe_id, "minecraft:stick");
    assert!(!viewer.can_go_back);
    assert!(modal("other").is_none());
    assert!(!mod_screen_ready("example"));
    stop();
}

#[test]
fn sort_modes_and_search_editing_with_bookmarks_and_tooltips() {
    let _guard = SCREEN_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use mod_api::{*, __private::game::BackendRefOf};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::LazyLock;

    struct MemConfig {
        files: Mutex<HashMap<String, Vec<u8>>>,
    }
    impl ConfigFiles for MemConfig {
        fn read(&self, file: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> {
            self.files.lock().unwrap().get(file.as_str()).cloned().ok_or(ConfigFileError::NotFound)
        }
        fn write(&self, file: &ConfigPath, bytes: &[u8]) -> Result<(), ConfigFileError> {
            self.files.lock().unwrap().insert(file.as_str().to_owned(), bytes.to_vec());
            Ok(())
        }
        fn list(&self, _: &ConfigPath, _: Option<&str>, _: u32) -> Result<Vec<ConfigEntry>, ConfigFileError> {
            Ok(Vec::new())
        }
        fn stat(&self, _: &ConfigPath) -> Result<Option<ConfigStat>, ConfigFileError> {
            Ok(None)
        }
        fn delete(&self, file: &ConfigPath) -> Result<(), ConfigFileError> {
            self.files.lock().unwrap().remove(file.as_str());
            Ok(())
        }
    }
    static MEM_CFG: LazyLock<MemConfig> = LazyLock::new(|| MemConfig { files: Mutex::new(HashMap::new()) });

    struct MockClient {
        clipboard: RefCell<String>,
        hovered: Option<ItemKey>,
    }
    impl Host for MockClient {
        fn backend(&self) -> Option<BackendRef<'_>> { Some(BackendRef::of(self)) }
    }
    mod_api::impl_host_areas!(MockClient, except(config));
    impl mod_api::prelude::ConfigHost for MockClient {
        fn config_files(&self) -> &'static dyn ConfigFiles { &*MEM_CFG }
    }
    impl ClientHost for MockClient {}
    mod_api::impl_client_host_areas!(MockClient, except(config, client_input, screens));
    impl mod_api::prelude::ConfigClientHost for MockClient {
        fn setting_bool(&self, key: &str) -> Option<bool> {
            match key { "bookmarks" | "hints" => Some(true), _ => None }
        }
        fn setting_choice(&self, key: &str) -> Option<u32> {
            (key == "sort").then_some(0)
        }
    }
    impl mod_api::prelude::ClientInputClientHost for MockClient {
        fn mod_key(&self, _: &str, _: &str) -> Option<(String, ClientModifiers)> { None }
        fn clipboard_text(&self) -> Option<String> { Some(self.clipboard.borrow().clone()) }
        fn set_clipboard_text(&self, text: &str) -> bool {
            *self.clipboard.borrow_mut() = text.to_owned();
            true
        }
    }
    impl mod_api::prelude::ScreensClientHost for MockClient {
        fn screen_hovered_item(&self) -> Option<ItemKey> { self.hovered }
    }
    impl Backend for MockClient {}
    mod_api::impl_backend_areas!(MockClient, except(keys));
    impl mod_api::prelude::KeysBackend for MockClient {
        fn item_key_id(&self, _: ItemKey) -> String { "minecraft:stick".into() }
    }

    let rt = screen_with_stick_recipe();

    // Verify all 3 SortModes.
    assert_eq!(rt.filtered_sorted("", SortMode::Mod).iter().map(|&i| rt.items[i].id.as_str()).collect::<Vec<_>>(),
        ["minecraft:stick", "aaa:zebra", "zzz:alpha"]);
    assert_eq!(rt.filtered_sorted("", SortMode::Name).iter().map(|&i| rt.items[i].id.as_str()).collect::<Vec<_>>(),
        ["zzz:alpha", "minecraft:stick", "aaa:zebra"]);
    assert_eq!(rt.filtered_sorted("", SortMode::Id).iter().map(|&i| rt.items[i].id.as_str()).collect::<Vec<_>>(),
        ["aaa:zebra", "minecraft:stick", "zzz:alpha"]);

    MEM_CFG.files.lock().unwrap().clear();
    install(rt);
    let mut host = MockClient { clipboard: RefCell::new("zebra".into()), hovered: None };
    let hooks = hooks();
    hooks.client_player_logging_in(&mut host, &mut ClientPlayerLoggingInEvent { player_id: 1, uuid: 1 });

    // Layout full overlay and locate the first item cell (minecraft:stick).
    let ov = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [0.0, 0.0], 0);
    let grid = ov.grid.unwrap();
    let (_, sx, sy) = grid.slots[0];
    let screen_on_stick = mod_api::__private::built::ScreenView {
        id: "inventory", menu: None, title: None, rect: [120.0, 40.0, 176.0, 166.0],
        slots: 45, mouse: [sx + 4.0, sy + 4.0], partial_tick: 0.0,
    }.into();

    // Press 'A' over stick -> bookmarks and persists to MemConfig!
    let res = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.a", repeat: false, modifiers: 0, cancelled: false,
    });
    assert!(matches!(res, Flow::Cancel));
    assert!(is_bookmarked(BookmarkKind::Item, "minecraft:stick", &Value::Null));
    assert!(MEM_CFG.files.lock().unwrap().contains_key(bookmarks::BOOKMARK_FILE));

    // Left-side bookmark bar now renders minecraft:stick!
    let ov_bm = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [10.0, 30.0], 0);
    let bar = ov_bm.bookmarks.expect("bookmark bar should be visible");
    assert_eq!(bar.cells.len(), 1);
    assert_eq!(bar.cells[0].id, "minecraft:stick");

    // Bookmark bar cell is pickable for ghost drags too!
    let bm_cell = &bar.cells[0];
    assert_eq!(item_under_mouse([bm_cell.x + 4.0, bm_cell.y + 4.0], |i| i.id.clone()), Some("minecraft:stick".into()));

    // Press 'R' over stick -> opens recipe viewer!
    let res_r = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.r", repeat: false, modifiers: 0, cancelled: false,
    });
    assert!(matches!(res_r, Flow::Cancel));
    let ov_rv = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [0.0, 0.0], 0);
    assert!(ov_rv.viewer.is_some());

    // Escape closes recipe viewer cleanly.
    let res_esc = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.escape", repeat: false, modifiers: 0, cancelled: false,
    });
    assert!(matches!(res_esc, Flow::Cancel));
    let ov_closed = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [0.0, 0.0], 0);
    assert!(ov_closed.viewer.is_none());

    // Ctrl+F focuses search bar, Ctrl+V pastes "zebra" from clipboard!
    let res_f = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.f", repeat: false, modifiers: 2, cancelled: false,
    });
    assert!(matches!(res_f, Flow::Cancel));
    // Clear swallow_next_char from Ctrl+F, then Ctrl+V pastes.
    let _ = hooks.screen_char_typed_pre(&host, &mut ScreenCharTypedPreEvent {
        screen: &screen_on_stick, c: 'f', modifiers: 2, field: &mut None, cancelled: false,
    });
    let res_v = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.v", repeat: false, modifiers: 2, cancelled: false,
    });
    assert!(matches!(res_v, Flow::Cancel));
    let ov_search = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [0.0, 0.0], 0);
    assert_eq!(ov_search.grid.as_ref().unwrap().text, "zebra");
    assert_eq!(ov_search.grid.as_ref().unwrap().slots.len(), 1);
    // Enter records history & unfocuses, then Ctrl+O hides and re-shows overlay!
    let _ = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.enter", repeat: false, modifiers: 0, cancelled: false,
    });
    let res_o = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.o", repeat: false, modifiers: 2, cancelled: false,
    });
    assert!(matches!(res_o, Flow::Cancel));
    let ov_hidden = overlay_frame(120.0, 296.0, 420.0, 260.0, &[], [0.0, 0.0], 0);
    assert!(ov_hidden.hidden);
    assert!(ov_hidden.grid.is_none());
    let _ = hooks.screen_key_pressed_pre(&host, &mut ScreenKeyPressedPreEvent {
        screen: &screen_on_stick, key: "key.keyboard.o", repeat: false, modifiers: 2, cancelled: false,
    });

    // Verify collecting guard on item_tooltip!
    let stick_key = mod_api::__private::parts_installation::item_key(1);
    let stick_stack = ItemStack::new(stick_key, 1).unwrap();
    let display = TooltipDisplay::for_stack(&stick_stack);
    let mut lines = Vec::new();
    set_collecting(true);
    hooks.item_tooltip(&host, &mut ItemTooltipEvent {
        player: 1, player_entity_id: 1, stack: &stick_stack, display: &display,
        advanced: false, creative: false, lines: &mut lines,
    });
    set_collecting(false);
    assert!(lines.is_empty(), "collecting guard must suppress JEI hints");

    hooks.item_tooltip(&host, &mut ItemTooltipEvent {
        player: 1, player_entity_id: 1, stack: &stick_stack, display: &display,
        advanced: false, creative: false, lines: &mut lines,
    });
    assert_eq!(lines.len(), 2, "expected Recipes(1) + Bookmarked hint lines");

    // Cleanup state cleanly.
    hooks.client_player_logging_out(&mut host, &mut ClientPlayerLoggingOutEvent { player_id: Some(1), uuid: Some(1) });
}
