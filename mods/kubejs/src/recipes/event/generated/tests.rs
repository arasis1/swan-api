use super::*;
use crate::recipes::compile;

const SOURCE: &str = "const emit = function(ev, data) {
    for (var j = 0; j < data.length; j++) {
        var row = data[j];
        ev.custom({type:'x:test', cost:row.cost, from:row.src, to:row.dest}).id(row.id);
    }
};
ServerEvents.recipes(e => {
    const stages = ['x:a','x:b','x:c'];
    const keys = ['x:k','x:l'];
    const batch = [];
    for (var n = 0; n < keys.length; n++) {
        var rank = n + 1;
        var id = keys[n] + '_' + rank;
        var units = 32 * rank;
        batch.push({id:id, cost:units, src:stages[n], dest:stages[n + 1]});
    }
    emit(e, batch);
    e.custom({type:'x:end', n:n, last:units}).id('x:last');
});";

#[test]
fn generated_rows_preserve_order_values_and_final_vars() {
    let rows = compile(SOURCE).unwrap();
    assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["x:k_1", "x:l_2", "x:last"]);
    let actual: Vec<mod_api::serde_json::Value> = rows.iter().map(|r|
        mod_api::serde_json::from_str(&r.json).unwrap()).collect();
    assert_eq!(actual, mod_api::serde_json::json!([
        {"type":"x:test","cost":32,"from":"x:a","to":"x:b"},
        {"type":"x:test","cost":64,"from":"x:b","to":"x:c"},
        {"type":"x:end","n":2,"last":64}
    ]).as_array().unwrap().as_slice());
}

#[test]
fn rejects_wrong_target_bounds_and_extra_effects() {
    for (old, new) in [
        ("batch.push", "keys.push"),
        ("n++", "rank++"),
        ("var rank", "var keys"),
        ("n + 1]", "n + 2]"),
        ("});\n    }\n    emit", "}); bad();\n    }\n    emit"),
    ] {
        assert!(compile(&SOURCE.replace(old, new)).is_err(), "{new}");
    }
    let err = compile(&SOURCE.replace("n + 1]", "n + 2]")).unwrap_err();
    assert_eq!(err.line, 15);
    assert!(err.message.contains("keys[1]"));
}

#[test]
fn callback_array_shadows_global_only_during_call_even_on_failure() {
    let mut c = Cursor::new("const xs = ['global']; const send = function(e, data) { bad(); }; (e, xs);");
    c.declarations(false).unwrap();
    let mut arrays = Arrays::from([("xs".into(), vec![Element::Text("local".into())])]);
    let mut out = Output::default();
    out.captures.names.insert("xs".into());
    let result = c.with_event_arrays(&mut arrays, &mut out, |c, out| {
        assert!(matches!(&c.binding.as_ref().unwrap()["xs"], Element::Array(v)
            if matches!(&v[0], Element::Text(s) if s == "local")));
        c.shared_call("send", "e", out)
    });
    assert!(result.unwrap_err().message.contains("send:"));
    assert!(c.binding.is_none());
    assert!(matches!(&arrays["xs"][0], Element::Text(s) if s == "local"));
    assert!(matches!(&c.globals["xs"], Element::Array(v) if matches!(&v[0], Element::Text(s) if s == "global")));
}
