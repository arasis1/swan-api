use super::*;
use mod_api::serde_json::json;
use Return::*;

fn parse(kind: &'static str, body: &Value) -> Recipe<String, Value> {
    let serializer = Serializer(kind);
    let decoded = serializer.decode(&body.to_string()).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&serializer.write(&decoded).unwrap()).unwrap(), *body);
    Recipe::parse(kind, body, |key| Ok(match key {
        "#t:both" | "*" => vec!["t:a".into(), "t:b".into()],
        _ => vec![key.to_owned()],
    }), |stack| Ok(stack.clone())).unwrap()
}

fn cells(text: &str) -> Vec<Option<String>> {
    text.chars().map(|c| (c != ' ').then(|| format!("t:{c}"))).collect()
}

#[test]
fn pattern_offset_mirror_and_original_slot_filter() {
    let mut body = json!({
        "pattern":["   "," A "," BA"], "key":{"A":{"item":"t:a"},"B":{"tag":"t:both"}},
        "result":{"id":"t:result","count":4},
        "kubejs:ingredient_actions":[
            {"filter":{"index":2,"item":{"item":"t:b"}},"action":{"type":"kubejs:keep"}},
            {"filter":{"index":2},"action":{"type":"kubejs:consume"}},
            {"filter":{"index":3},"action":{"type":"kubejs:replace","item":{"id":"t:x","count":2}}}
        ]
    });
    let r = parse(SHAPED,&body);
    let grid = cells("    a  ba");
    assert!(r.matches(&grid,3));
    assert_eq!(r.result["count"],4);
    assert_eq!(r.returns(&grid,3,|_|unreachable!()).unwrap(),
        [Empty,Empty,Empty,Empty,Default,Empty,Empty,KeepOne,Replace(&json!({"id":"t:x","count":2}))]);
    assert!(r.matches(&cells(" aab"),2));
    assert!(!r.matches(&cells("aaba"),2));
    body["kubejs:mirror"] = false.into();
    assert!(!parse(SHAPED,&body).matches(&cells(" aab"),2));
}

#[test]
fn shapeless_assigns_distinct_cells_and_first_matching_action() {
    let r = parse(SHAPELESS,&json!({
        "ingredients":[{"tag":"t:both"},{"item":"t:a"},{"item":"t:a"}],
        "result":{"id":"t:result"},
        "kubejs:ingredient_actions":[
            {"filter":{"item":{"item":"t:b"}},"action":{"type":"kubejs:damage","damage":1}},
            {"filter":{"index":0},"action":{"type":"kubejs:keep"}},
            {"action":{"type":"kubejs:consume"}}
        ]
    }));
    let grid = cells("a ab");
    assert!(r.matches(&grid,2));
    assert!(!r.matches(&cells("a b "),2));
    assert!(!r.matches(&cells("ab b"),2));
    assert!(!r.matches(&cells("aaab"),2));
    assert_eq!(r.returns(&grid,2,|slot| {assert_eq!(slot,3); (8,10)}).unwrap(),
        [KeepOne, Empty, Empty, Damaged(9)]);
    assert_eq!(r.returns(&grid,2,|_|(9,10)).unwrap(),[KeepOne,Empty,Empty,Empty]);
    assert_eq!(r.returns(&grid,2,|_|(0,0)).unwrap(),[KeepOne,Empty,Empty,Empty]);
}

#[test]
fn alternatives_negative_damage_and_unmatched_defaults() {
    let mut body = json!({"ingredients":[[{"item":"t:a"},{"item":"t:b"}]],
        "result":{"id":"t:out"},"kubejs:ingredient_actions":[
            {"filter":{"item":{"type":"kubejs:wildcard"},"index":-1},
             "action":{"type":"kubejs:damage","damage":-3}}]});
    let grid = cells(" b  ");
    let r = parse(SHAPELESS,&body);
    assert!(r.matches(&grid,2));
    assert_eq!(r.returns(&grid,2,|_|(2,8)).unwrap(),[Empty,Damaged(0),Empty,Empty]);
    body["kubejs:ingredient_actions"][0]["filter"]["index"] = 1.into();
    assert!(parse(SHAPELESS,&body).returns(&grid,2,|_|unreachable!()).is_none());
}

#[test]
fn replacements_retain_their_own_count_and_component_patch() {
    let replacement = json!({"id":"t:container","count":3,"components":{"t:mode":"t:full"}});
    let body = json!({
        "ingredients":[{"item":"t:a"},{"item":"t:b"}],
        "result":{"id":"t:out","count":2},
        "kubejs:ingredient_actions":[
            {"filter":{"item":{"item":"t:a"}},"action":{"type":"kubejs:replace","item":replacement}},
            {"filter":{"item":{"item":"t:a"}},"action":{"type":"kubejs:consume"}}
        ]
    });
    let r = parse(SHAPELESS,&body);
    let grid = cells("  ba");
    assert_eq!(r.returns(&grid,2,|_|unreachable!()).unwrap(),
        [Empty,Empty,Default,Replace(&replacement)]);
}

#[test]
fn reject_invalid_actions_and_no_server_never_assembles() {
    let s = Serializer(SHAPELESS);
    let mut body = json!({"ingredients":["t:tool"],"result":{"id":"t:out"}});
    let value = s.decode(&body.to_string()).unwrap();
    assert!(s.codec().is_some());
    *SERVER.write().unwrap() = Some(Tables::new());
    clear();
    assert!(SERVER.read().unwrap().is_none());
    let grid = CraftingGrid::new(1,1,vec![None]).unwrap();
    assert!(!s.matches(&value,grid.clone()));
    assert!(s.assemble(&value,grid).is_none());
    for action in [
        json!({"type":"kubejs:custom","id":"t:handler"}),
        json!({"type":"kubejs:damage"}),
        json!({"type":"kubejs:replace","item":{"id":"t:a","count":100}}),
        json!({"type":"t:unknown"}),
    ] {
        body["kubejs:ingredient_actions"] = json!([{"action":action}]);
        assert!(s.decode(&body.to_string()).is_err());
    }
    body["kubejs:ingredient_actions"] = json!([]);
    body["kubejs:modify_result"] = "t:handler".into();
    assert!(s.decode(&body.to_string()).is_err());
    body["kubejs:modify_result"] = "".into();
    body["kubejs:ingredient_actions"] = json!([{
        "filter":{"type":"t:unknown"}, "action":{"type":"kubejs:keep"}
    }]);
    assert!(s.decode(&body.to_string()).is_err());
}

type TestTables = RwLock<Option<Tables<Recipe<String, Value>>>>;

fn bind_test_recipe(kind: &'static str, body: &Value) -> Result<Recipe<String, Value>, String> {
    Recipe::parse(kind, body, |key| match key {
        "#t:missing" | "t:missing" => Err(format!("unresolved {key}")),
        _ => Ok(vec![key.to_owned()]),
    }, |stack| {
        if stack["id"] == "t:bad_result" { Err("unresolved recipe stack".into()) }
        else { Ok(stack.clone()) }
    })
}

fn published(id: &str, kind: &'static str, body: &Value) -> (String, String, String) {
    let serializer = Serializer(kind);
    let value = serializer.decode(&body.to_string()).unwrap();
    (id.into(), kind.into(), serializer.write(&value).unwrap())
}

#[test]
fn published_rows_isolate_failures_and_foreign_serializers() {
    let store = TestTables::new(None);
    let good = json!({"ingredients":["t:a"],"result":{"id":"t:out"}});
    let shaped = json!({"pattern":["B"],"key":{"B":"t:b"},"result":{"id":"t:second"}});
    let first = published("t:first", SHAPELESS, &good);
    let last = published("t:last", SHAPED, &shaped);
    let rows = [
        first.clone(),
        ("t:foreign".into(), "other:shapeless".into(), good.to_string()),
        ("t:broken".into(), SHAPED.into(), "{".into()),
        published("t:item", SHAPELESS, &json!({"ingredients":["t:missing"],"result":{"id":"t:out"}})),
        published("t:tag", SHAPELESS, &json!({"ingredients":["#t:missing"],"result":{"id":"t:out"}})),
        published("t:result", SHAPELESS, &json!({"ingredients":["t:a"],"result":{"id":"t:bad_result"}})),
        last.clone(),
    ];
    replace_tables(&store, rows, bind_test_recipe);
    let guard = store.read().unwrap();
    let tables = guard.as_ref().unwrap();
    assert_eq!(tables.values().map(HashMap::len).sum::<usize>(), 2);
    assert!(tables[SHAPELESS][&first.2].matches(&cells("a"), 1));
    assert!(tables[SHAPED][&last.2].matches(&cells("b"), 1));
}

#[test]
fn published_generation_replaces_same_id_and_drops_missing_or_invalid_rows() {
    let store = TestTables::new(None);
    let body = json!({
        "pattern":["A ", " B"], "key":{"A":"t:a","B":"t:b"},
        "ingredients":["t:a","t:b"], "result":{"id":"t:out"}
    });
    let old = published("t:same", SHAPED, &body);
    let other = published("t:same", SHAPELESS, &body);
    assert_eq!(old.2, other.2);
    replace_tables(&store, [old.clone()], bind_test_recipe);
    assert!(!store.read().unwrap().as_ref().unwrap()[SHAPED][&old.2].matches(&cells("ab  "), 2));
    replace_tables(&store, [other.clone()], bind_test_recipe);
    {
        let guard = store.read().unwrap();
        let tables = guard.as_ref().unwrap();
        assert!(!tables.contains_key(SHAPED));
        assert!(tables[SHAPELESS][&other.2].matches(&cells("ab  "), 2));
    }
    let changed = published("t:same", SHAPELESS, &json!({"ingredients":["t:b"],"result":{"id":"t:new"}}));
    replace_tables(&store, [changed.clone()], bind_test_recipe);
    {
        let guard = store.read().unwrap();
        let rows = &guard.as_ref().unwrap()[SHAPELESS];
        assert!(!rows.contains_key(&other.2));
        assert_eq!(rows[&changed.2].result["id"], "t:new");
    }
    replace_tables(&store, [("t:same".into(), "other:crafting".into(), changed.2)], bind_test_recipe);
    assert!(store.read().unwrap().as_ref().unwrap().is_empty());
    replace_tables(&store, [old.clone()], bind_test_recipe);
    replace_tables(&store, [published("t:same", SHAPELESS,
        &json!({"ingredients":["t:missing"],"result":{"id":"t:out"}}))], bind_test_recipe);
    assert!(store.read().unwrap().as_ref().unwrap().is_empty());
    replace_tables(&store, [old], bind_test_recipe);
    replace_tables(&store, [], bind_test_recipe);
    assert!(store.read().unwrap().as_ref().unwrap().is_empty());
}

#[test]
fn published_recipe_preserves_first_action_breakage_and_container_defaults() {
    let store = TestTables::new(None);
    let replacement = json!({"id":"t:jar","count":2,"components":{"t:filled":true}});
    let body = json!({
        "ingredients":["t:a","t:b","t:c","t:d"], "result":{"id":"t:out","count":3},
        "kubejs:ingredient_actions":[
            {"filter":{"item":{"item":"t:a"}},"action":{"type":"kubejs:damage","damage":2}},
            {"filter":{"item":{"item":"t:a"}},"action":{"type":"kubejs:keep"}},
            {"filter":{"item":{"item":"t:b"}},"action":{"type":"kubejs:replace","item":replacement}},
            {"filter":{"item":{"item":"t:c"}},"action":{"type":"kubejs:keep"}}
        ]
    });
    let row = published("t:actions", SHAPELESS, &body);
    replace_tables(&store, [row.clone()], bind_test_recipe);
    let guard = store.read().unwrap();
    let bound = &guard.as_ref().unwrap()[SHAPELESS][&row.2];
    let grid = cells("abcd");
    assert!(bound.matches(&grid, 2));
    assert_eq!(bound.result["count"], 3);
    assert_eq!(bound.returns(&grid, 2, |_| (3, 10)).unwrap(),
        [Damaged(5), Replace(&replacement), KeepOne, Default]);
    assert_eq!(bound.returns(&grid, 2, |_| (8, 10)).unwrap(),
        [Empty, Replace(&replacement), KeepOne, Default]);
}
