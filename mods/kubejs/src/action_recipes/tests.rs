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
