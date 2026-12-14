use crate::recipes::compile;

#[test]
fn local_counter_keeps_alternative_order_and_resumes() {
    use mod_api::serde_json::{self, Value, json};
    let rows = compile(r#"ServerEvents.recipes(e => {
        const emit = e.stonecutting;
        function convert(xs) {
            var n = 0;
            while (n < xs.length) {
                var rest = xs.slice(0, n).concat(xs.slice(n + 1));
                emit(xs[n], rest).id(xs[n]);
                n++;
            }
        }
        convert([]);
        convert(['t:a','t:b','t:c']);
        emit('t:d','t:a').id('t:d');
    })"#).unwrap();
    assert_eq!(rows.len(), 4);
    for (row, (id, input)) in rows.iter().zip([
        ("t:a", json!(["t:b","t:c"])), ("t:b", json!(["t:a","t:c"])),
        ("t:c", json!(["t:a","t:b"])), ("t:d", json!("t:a")),
    ]) {
        let body: Value = serde_json::from_str(&row.json).unwrap();
        assert_eq!(row.id, id);
        assert_eq!(body["result"]["id"], id);
        assert_eq!(body["ingredient"], input);
    }
}

#[test]
fn while_requires_progress_and_shares_the_row_budget() {
    use super::super::{Cursor, Output, Arrays};
    use crate::recipes::arrays::Element;
    for tail in ["", "j++;", "i--;", "i++; i++;", "i\n++;", "i++;"] {
        let src = format!("(i < xs.length) {{ {tail} }}");
        let mut c = Cursor::new(&src);
        c.binding = Some([("i".into(), Element::Integer(0)),
            ("xs".into(), Element::Array(vec![Element::Null, Element::Null]))].into());
        let mut out = Output { nested_rows: 4095, ..Default::default() };
        let error = c.local_while("e", &Arrays::new(), &mut out, &["i".into()].into()).unwrap_err();
        assert_eq!(error.message.contains("row limit"), tail == "i++;");
    }
}

#[test]
fn parameters_are_local_and_use_js_truthiness() {
    let source = r#"ServerEvents.recipes(e => {
        function add(id, count) {
            count = count || 7;
            e.custom({type:'a:test', amount:count}).id(id);
        }
        const rows = [{id:'a:a',n:4}, {id:'a:b',n:0}, {id:'a:c',n:null},
                      {id:'a:d',n:false}, {id:'a:e',n:''}, {id:'a:f'}, {id:'a:g',n:2}];
        rows.forEach(row => { add(row.id, row.n); });
    })"#;
    let recipes = compile(source).unwrap();
    let amounts = recipes.iter().map(|r| {
        mod_api::serde_json::from_str::<mod_api::serde_json::Value>(&r.json).unwrap()["amount"].as_i64().unwrap()
    }).collect::<Vec<_>>();
    assert_eq!(amounts, [4,7,7,7,7,7,2]);
    assert!(compile(&source.replace("row.n", "row.constructor")).is_err());
}

#[test]
fn only_resolve_the_selected_operand() {
    let source = r#"ServerEvents.recipes(e => {
        function add(id, value) {
            value = value || absent
            e.custom({type:'a:test', value:value}).id(id);
        }
        add('a:x','kept');
    })"#;
    assert!(compile(source).unwrap()[0].json.contains("kept"));
    assert!(compile(&source.replace("'kept'", "0")).is_err());
    for bad in ["other = other || 1", "value = id || 1", "value = value || bad()",
                "value = value || 1 + 2", "value ||= 1", "value = value ||"] {
        assert!(compile(&source.replace("value = value || absent",bad)).is_err(), "{bad}");
    }
}

#[test]
fn sequential_defaults_do_not_modify_the_caller() {
    let src = r#"ServerEvents.recipes(e => {
        function add(id, n, fallback) {
            fallback = fallback || 9;
            n = n || fallback;
            e.custom({type:'a:test', amount:n}).id(id);
        }
        const rows=[{id:'a:x', n:0}];
        rows.forEach(row=>{
            add(row.id,row.n,0);
            e.custom({type:'a:test',amount:row.n}).id('a:copy');
        });
    })"#;
    let recipes = compile(src).unwrap();
    assert!(recipes[0].json.contains("\"amount\":9"));
    assert!(recipes[1].json.contains("\"amount\":0"));
}
