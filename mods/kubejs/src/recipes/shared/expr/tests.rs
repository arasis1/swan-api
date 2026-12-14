use super::*;

fn eval(source: &str, row: &str) -> Result<Element, Error> {
    let mut c = Cursor::new(source);
    let r = Cursor::new(row).static_element(false, 0)?;
    c.binding = Some([("r".into(), r)].into());
    let result = c.helper_expr()?;
    assert_eq!(c.remaining(), "");
    Ok(result)
}

#[test]
fn selection_and_delimiters() {
    for tail in [";", ")", ",", ":", "\nnext"] {
        let source = format!("false ? missing.x : true ? 0 : Item.of(no.such, 0){tail}");
        let mut c = Cursor::new(&source);
        assert!(matches!(c.helper_expr().unwrap(), Integer(0)));
        assert_eq!(c.remaining(), tail);
    }
    assert!(matches!(eval("r.a && r.a.b || 'fallback'", "{}").unwrap(), Text(s) if s == "fallback"));
    assert!(matches!(eval("true || missing.call({x: bad.y}, `${bad}`)", "{}").unwrap(), Bool(true)));
    assert!(eval("true && missing.x", "{}").is_err());
    assert!(eval("r.a.b", "{}").is_err());
}

#[test]
fn skipped_calls_consume_only_their_own_parentheses() {
    let guard = r#"r.source!=null && hasFn(builder,"requireSource")"#;
    for call in [guard, "false && other.method(nested(missing + 1), /* ) */ ')', [x => x])"] {
        for tail in [")", ";", ", next", ": other"] {
            let source = format!("{call}{tail}");
            let mut c = Cursor::new(&source);
            c.binding = Some([("r".into(), Object(vec![]))].into());
            assert!(matches!(c.helper_expr().unwrap(), Bool(false)));
            assert_eq!(c.remaining(), tail);
            assert_eq!(c.copied_bytes, 0);
        }
    }
    assert!(eval(guard, "{source:0}").is_err());
    assert!(eval("false && hasFn(builder", "{}").is_err());
    assert!(eval("false && hasFn([builder)", "{}").is_err());
}

#[test]
fn nullish_and_numeric_fields() {
    let source = "r.a.b != null ? r.a.b : r.a.c != null ? r.a.c : null";
    for row in ["{a:{b:0,c:2}}", "{a:{b:null,c:0}}", "{a:{c:0}}"] {
        assert!(matches!(eval(source, row).unwrap(), Integer(0)));
    }
    assert!(matches!(eval("r.a !== null && typeof r.a === 'undefined'", "{}").unwrap(), Bool(true)));
    assert!(matches!(eval("typeof r.a === 'number' && !r.b", "{a:2.5}").unwrap(), Bool(true)));
    assert!(matches!(eval("typeof null === 'object'", "{}").unwrap(), Bool(true)));
}

#[test]
fn arrays_and_precedence() {
    let test = "Array.isArray(r.a) && r.a.length > 1 ? r.a[1] : r.b";
    assert!(matches!(eval(test, "{a:[2,3]}").unwrap(), Integer(3)));
    assert!(matches!(eval(test, "{b:4}").unwrap(), Integer(4)));
    assert!(matches!(eval("r.a[0] == null", "{a:[]}").unwrap(), Bool(true)));
    assert!(matches!(eval("(Array.isArray(r.a) ? r.a.slice() : [r.a]).indexOf('a') !== -1",
        "{a:['b','a']}").unwrap(), Bool(true)));
    assert!(matches!(eval("[r.a].indexOf('a') !== -1", "{a:'b'}").unwrap(), Bool(false)));
}

#[test]
fn item_text_operations() {
    let row = "'#T:😀[x]'";
    for expr in [
        "String(r).toLowerCase() === '#t:😀[x]'",
        "r.charAt(0) === '#' && r.charAt(5) === '['",
        "r.charAt(-1) === '' && r.charAt(100) === ''",
        "r.indexOf('[') === 5 && r.includes('[')",
        "r.indexOf('!') === -1 && !r.includes('!')",
        "r.slot === undefined && r.amount === undefined && r.count === undefined",
    ] {
        assert!(matches!(eval(expr, row).unwrap(), Bool(true)), "{expr}");
    }
    for expr in ["String(null)", "r.charAt('0')", "r.charAt(3)", "r.indexOf(0)", "r.includes(null)",
        "r.constructor", "r.__proto__", "r.toString()", "{__proto__:r}", "{a:r,a:2}"] {
        assert!(eval(expr, row).is_err(), "{expr}");
    }
}

#[test]
fn addition_precedence_and_short_circuit() {
    for expr in [
        "1 + 2 + 'x ' + r === '3x t:x'",
        "1+2===3&&1e+2+3===103",
        "'a' + 2 + 3 === 'a23'",
        "1 + 0.5 > 1 && 2 + 3 === 5",
        "typeof 1 + String(0) === 'number0'",
        "String(-1) === '-1' && 0.5 + 'x' === '0.5x'",
        "true || missing + parseInt('bad')",
        "false ? String(null) + missing : 1 + 1 === 2",
    ] {
        assert!(matches!(eval(expr, "'t:x'").unwrap(), Bool(true)), "{expr}");
    }
    assert!(eval("1 + {}", "{}").is_err());
    for tail in ["+= 1", "++", ")", ",", ":", ";"] {
        let source = format!("1 + 2{tail}");
        let mut c = Cursor::new(&source);
        assert!(matches!(c.helper_expr().unwrap(), Integer(3)));
        assert_eq!(c.remaining(), tail);
    }
}

#[test]
fn count_prefix_matches_and_captures() {
    let pattern = r"/^\s*(\d+)\s*x\s+/i.exec(r)";
    let test = r"/^\s*\d+\s*x\s+/i.test(r)";
    let row = "'  003 X  #t:tag'";
    let Array(m) = eval(pattern, row).unwrap() else { panic!() };
    assert!(matches!(&m[..], [Text(a), Text(b)] if a == "  003 X  " && b == "003"));
    assert!(matches!(eval(test, row).unwrap(), Bool(true)));
    assert!(matches!(eval(&format!("parseInt({pattern}[1])"), row).unwrap(), Integer(3)));
    for row in ["'3xt:x'", "'a 3x t:x'", "'３x t:x'", "'x '"] {
        assert!(matches!(eval(pattern, row).unwrap(), Null));
        assert!(matches!(eval(test, row).unwrap(), Bool(false)));
    }
    assert!(matches!(eval(r"false && /^\s*\d+\s*x\s+/i.test(missing)", "{}").unwrap(), Bool(false)));
    assert!(matches!(eval(r"true ? 2 : /^\s*(\d+)\s*x\s+/i.exec(missing)[1]", "{}").unwrap(), Integer(2)));
    for bad in ["parseInt('')", "parseInt('2a')", "parseInt('9007199254740992')", "/foo/i.test(r)"] {
        assert!(eval(bad, row).is_err());
    }
}

#[test]
fn calls_only_selected_global_helpers_at_current_depth() {
    let mut c = Cursor::new("wrap(1 + 2, 'x') + '!';");
    let function = super::super::Function {
        parameters: vec!["n".into(), "s".into()],
        body: "return n + s;".into(),
        first_line: 1,
    };
    c.globals = std::sync::Arc::new([("wrap".into(), Expression(function.into()))].into());
    assert!(matches!(c.helper_expr().unwrap(), Text(s) if s == "3x!"));
    assert_eq!(c.remaining(), ";");
    c.source = "false && wrap(missing)";
    c.pos = 0;
    let before = c.copied_bytes;
    assert!(matches!(c.helper_expr().unwrap(), Bool(false)));
    assert_eq!(before, c.copied_bytes);
    c.source = "wrap()";
    c.pos = 0;
    assert!(c.helper_value(0, true, 63).is_err());
    c.pos = 0;
    c.binding = Some([("wrap".into(), Null)].into());
    assert!(c.helper_expr().is_err());
}

#[test]
fn dynamic_lookup_and_typeof_do_not_copy_the_registry() {
    let source = "typeof table$1 !== 'undefined' ? table$1[key] : null;";
    let mut c = Cursor::new(source);
    assert!(matches!(c.helper_expr().unwrap(), Null));
    let f = super::super::Function { parameters: vec![], body: "return 1;".into(), first_line: 1 };
    let table = Object(vec![
        ("unused".into(), Text("x".repeat(1024))),
        ("cb".into(), Expression(f.into())),
        ("a-b".into(), Object(vec![("v".into(), Integer(3))])),
    ]);
    c.globals = std::sync::Arc::new([("table$1".into(), table)].into());
    c.binding = Some([("key".into(), Text("a-b".into()))].into());
    c.pos = 0;
    c.copied_bytes = 16 * 1024 * 1024 - 512;
    assert!(matches!(c.helper_expr().unwrap(), Object(fields) if fields.len() == 1));
    assert_eq!(c.remaining(), ";");
    c.source = "typeof table$1['cb'] === 'function' && !table$1['absent']";
    c.pos = 0;
    assert!(matches!(c.helper_expr().unwrap(), Bool(true)));
    c.source = "table$1['unused']";
    c.pos = 0;
    assert!(c.helper_expr().is_err());
    assert!(eval("typeof missing.x", "{}").is_err());
    assert!(eval("missing", "{}").is_err());
    assert!(matches!(eval("typeof r === 'object' && typeof r.missing === 'undefined'", "{}").unwrap(), Bool(true)));
}

#[test]
fn own_properties_and_key_order() {
    let row = "{z:null,'10':1,'01':2,'4294967295':3,'2':4,'0':5,'4294967294':6,'+3':7,a:0}";
    let mut json = String::new();
    eval("Object.keys(r)", row).unwrap().write(&mut json, false).unwrap();
    assert_eq!(json, r#"["0","2","10","4294967294","z","01","4294967295","+3","a"]"#);
    for expr in [
        "r.hasOwnProperty('z') && r['z'] === null",
        "!r.hasOwnProperty('toString') && !r.hasOwnProperty('other')",
        "r['0' + '1'] === 2 && r['missing'] === undefined",
        "Object.keys(r || {})[2] === '10'",
        "({a:undefined}).hasOwnProperty('a')",
        "true || Object.keys(missing)[bad]",
    ] {
        assert!(matches!(eval(expr, row).unwrap(), Bool(true)), "{expr}");
    }
    assert!(eval("r.hasOwnProperty('a')", "{hasOwnProperty:false,a:1}").is_err());
    assert!(eval("r['constructor']", row).is_err());
    assert!(eval("r[missing]", row).is_err());
}

#[test]
fn sequence_reads_charge_only_the_selected_copy() {
    let mut c = Cursor::new("");
    let row = Text("a😀b".into());
    let rows = Array(vec![row.clone(), Text("x".repeat(1024))]);
    c.binding = Some([("rows".into(), rows), ("s".into(), row), ("i".into(), Integer(0))].into());
    let limit = 16 * 1024 * 1024;
    c.copied_bytes = limit;
    for source in [
        "Array.isArray(rows) && rows.length === 2",
        "rows[i].length === 4 && s.length === 4",
        "rows[i].charAt(3) === 'b' && s.charAt(i) === 'a'",
        "s !== ' ' && s === 'a' + '😀b'",
        "rows[-1] === undefined && rows[9] === undefined",
    ] {
        c.pos = 0;
        c.source = source;
        assert!(matches!(c.helper_expr().unwrap(), Bool(true)), "{source}");
        assert_eq!(c.copied_bytes, limit);
    }
    c.copied_bytes = limit - size_of::<Element>() - "a😀b".len();
    c.source = "rows[i], next";
    c.pos = 0;
    assert!(matches!(c.helper_expr().unwrap(), Text(v) if v == "a😀b"));
    assert_eq!(c.remaining(), ", next");
    assert_eq!(c.copied_bytes, limit);
    c.pos = 0;
    assert!(c.helper_expr().is_err());
    assert!(matches!(eval("r[0][1+1].charAt(0)", "[['a','b','c']]").unwrap(), Text(v) if v == "c"));
    assert!(eval("r[0].length", "[]").is_err());
    assert!(eval("r.charAt(0,1)", "'x'").is_err());
}

#[test]
fn item_argument_preserves_field_values_and_call_boundary() {
    let mut c = Cursor::new(
        "{isTag:false, tagOrStack:String(r.item), amount:r.amount != null ? r.amount : 1, \
         slotId:r.slot != null ? normSlot(r.slot) : null,}), next");
    let row = Cursor::new("{item:'t:x',amount:0}").static_element(false, 0).unwrap();
    c.binding = Some([("r".into(), row)].into());
    let mut json = String::new();
    c.helper_expr().unwrap().write(&mut json, false).unwrap();
    assert_eq!(json, r#"{"isTag":false,"tagOrStack":"t:x","amount":0,"slotId":null}"#);
    assert_eq!(c.remaining(), "), next");
}

#[test]
fn stack_arguments_use_selected_values() {
    let source = "typeof r === 'string' ? Item.of(r, 1) : r.nbt ? Item.of(r.item || r.id, r.count || 1, r.nbt) : Item.of(r.item || r.id, r.count || 1)";
    for row in ["'t:x'", "{id:'t:x',count:0}"] {
        assert!(matches!(eval(source, row).unwrap(), ItemStack(s) if s == r#"{"id":"t:x"}"#));
    }
    let row = "{item:'t:x',count:3,nbt:{'t:key':true}}";
    assert!(matches!(eval(source, row).unwrap(), ItemStack(s) if s == r#"{"id":"t:x","count":3,"components":{"t:key":true}}"#));
    assert!(eval(source, "{item:'t:x',count:100}").is_err());
}
