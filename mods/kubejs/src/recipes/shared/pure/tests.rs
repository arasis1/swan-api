use super::{Cursor, Element, Error, function_decls};
use Element::*;

fn cursor<'a>(source: &str, call: &'a str) -> Cursor<'a> {
    let mut c = Cursor::new(call);
    std::sync::Arc::make_mut(&mut c.globals).extend(function_decls::collect(source).unwrap()
        .into_iter().map(|d| (d.name.to_owned(), Expression(d.function))));
    c
}

fn eval(source: &str, call: &str) -> Result<Element, Error> {
    let mut c = cursor(source, call);
    let value = c.helper_expr()?;
    assert!(c.remaining().is_empty());
    Ok(value)
}

#[test]
fn lexical_calls_and_return_paths() {
    let source = r#"
        function read() { return shared; }
        function pick(shared, flag) {
            if (flag) { let shared = 7; return shared; }
            else if (shared) {
                const temp = read();
                return temp;
            } else bad.call();
            throw unreachable;
        }"#;
    let mut c = cursor(source, "pick(2), pick(1, true)");
    std::sync::Arc::make_mut(&mut c.globals).insert("shared".into(), Integer(9));
    c.binding = Some([("shared".into(), Integer(4))].into());
    assert!(matches!(c.helper_expr().unwrap(), Integer(9)));
    c.expect(",").unwrap();
    assert!(matches!(c.helper_expr().unwrap(), Integer(7)));
    assert!(matches!(c.binding.unwrap().get("shared"), Some(Integer(4))));
}

#[test]
fn block_scope_var_and_automatic_semicolons() {
    let source = "function f(x) { if (x) { let x = 2; var y = x; if (false) bad() } var y; return [x, y] }";
    assert!(matches!(eval(source, "f(1)").unwrap(), Array(a) if matches!(a.as_slice(), [Integer(1), Integer(2)])));
    for body in ["return;", "return /*\n*/ bad();", "if (false) bad();", "return x"] {
        assert!(matches!(eval(&format!("function f(x) {{ {body} }}"), "f()").unwrap(), Undefined));
    }
}

#[test]
fn inactive_code_is_skipped_and_active_errors_keep_nested_locations() {
    let source = "function inner(x) {\n if (!x) { throw bad; }\n return x; }\nfunction outer(x) {\n return inner(x); }";
    assert!(matches!(eval(source, "outer(3)").unwrap(), Integer(3)));
    let err = eval(source, "\nouter(0)").err().unwrap();
    assert_eq!(err.line, 2);
    assert!(err.message.contains("outer:5: inner:2:"), "{}", err.message);
}

#[test]
fn call_limits_cover_recursion_and_constant_results() {
    let err = eval("function f() { return f(); }", "f()").err().unwrap();
    assert!(err.message.contains("limit"), "{}", err.message);
    let mut c = cursor("function f() { return 1; }", "f()");
    c.copied_bytes = 16 * 1024 * 1024;
    assert!(c.helper_expr().err().unwrap().message.contains("expansion"));
}

#[test]
fn nested_loops_restore_bindings_on_continue_and_return() {
    let source = r#"function visit(rows) {
        var count = 0;
        var seen = {};
        for (var a = 0; a < rows.length; a++) {
            var line = rows[a];
            for (var b = 0; b < line.length; b++) {
                let countBefore = count;
                var key = line.charAt(b);
                if (key === '-') continue;
                if (key === '!') return [countBefore, Object.keys(seen)];
                count++;
                seen[key] = true;
            }
        }
        return a;
    }"#;
    let result = eval(source, "visit(['-xx', 'y!z'])").unwrap();
    let mut json = String::new();
    result.write(&mut json, false).unwrap();
    assert_eq!(json, r#"[3,["x","y"]]"#);
    assert!(matches!(eval(source, "visit([])").unwrap(), Integer(0)));
}

#[test]
fn skips_unselected_loop_bodies_and_rejects_external_writes() {
    let source = "function f(xs) { for (var i=0;i<xs.length;i++) if (xs[i]) bad(); return i; }";
    assert!(matches!(eval(source, "f([false,false])").unwrap(), Integer(2)));
    assert!(eval(source, "f([true])").is_err());
    assert!(eval("function f(o){ o['x'] = true; }", "f({})").is_err());
    assert!(eval("function f(a){ for(var i=0;i<a.length;i++) i++; }", "f([1])").is_err());
}

#[test]
fn validation_error_preserves_throw_line_and_message() {
    let source = "function check(k) {\n if (k) throw new Error(\n 'invalid ' + k);\n return 1; }";
    assert!(matches!(eval(source, "check('')").unwrap(), Integer(1)));
    let err = eval(source, "check('q')").err().unwrap();
    assert_eq!(err.message, "check:2: throw Error: invalid q");
}

#[test]
fn cache_keys_preserve_type_boundaries_and_order() {
    use super::cache::key;
    let cases = vec![
        vec![], vec![Undefined], vec![Null], vec![Bool(false)], vec![Integer(1)],
        vec![Decimal("1".into())], vec![Text("1".into())], vec![Text("a1:b".into())],
        vec![Text("a".into()), Text("b".into())],
        vec![Array(vec![Text("a".into()), Text("b".into())])],
        vec![Array(vec![Array(vec![])]), Null], vec![Array(vec![Array(vec![]), Null])],
        vec![Object(vec![("a".into(), Null), ("b".into(), Null)])],
        vec![Object(vec![("b".into(), Null), ("a".into(), Null)])],
    ];
    let mut seen = std::collections::HashSet::new();
    for args in cases { assert!(seen.insert(key("f", &args, 1).unwrap())); }
    assert!(seen.insert(key("g", &[], 1).unwrap()));
    assert!(seen.insert(key("f", &[], 2).unwrap()));
    assert!(key("f", &[Array(vec![Regex("x".into())])], 1).is_none());
    assert!(key("f", &[Text("a".repeat(65536))], 1).is_none());
}

#[test]
fn nested_loop_cache_is_local_and_hits_still_pay_for_copies() {
    let source = "function inner(a) { for(var i=0;i<a.length;i++) return a[i]; }
                  function outer(a) { return inner(a); }";
    let mut c = cursor(source, "");
    let args = vec![Array(vec![Text("abc".into())])];
    let mut first = c.pure_call("outer", args.clone(), 0).unwrap();
    assert_eq!(c.pure_cache.borrow().len(), 1);
    let Text(s) = &mut first else { panic!() };
    s.clear();
    let before = c.copied_bytes;
    assert!(matches!(c.pure_call("outer", args.clone(), 0).unwrap(), Text(s) if s == "abc"));
    assert!((1..before).contains(&(c.copied_bytes - before)));
    assert!(cursor(source, "").pure_cache.borrow().is_empty());
    assert!(c.pure_call("inner", args.clone(), 64).is_err());
    c.copied_bytes = 16 * 1024 * 1024;
    assert!(c.pure_call("inner", args, 2).is_err());
    assert!(c.thrown.is_none());
}

#[test]
fn only_explicit_exceptions_propagate_and_failures_are_never_cached() {
    let source = "function inner(a) {
        for(var i=0;i<a.length;i++) {
            if (a[i]) throw new Error('bad value');
            unsupported();
        }
    }
    function outer(a) { return inner(a); }";
    let mut c = cursor(source, "");
    for flag in [true, false, true] {
        let args = vec![Array(vec![Bool(flag)])];
        let err = c.pure_call("outer", args, 0).err().unwrap();
        if flag {
            assert!(err.message.contains("inner:3: throw Error: bad value"));
            assert!(matches!(c.thrown.take(), Some(Text(s)) if s == "Error: bad value"));
        } else {
            assert!(err.message.contains("unsupported"));
            assert!(c.thrown.is_none());
        }
        assert!(c.pure_cache.borrow().is_empty());
    }
}

#[test]
fn own_keys_keep_numeric_order_and_restore_the_outer_binding() {
    let source = r#"function render(obj, k) {
        const result = [];
        for (const k in obj) {
            if (!Object.prototype.hasOwnProperty.call(obj, k)) continue;
            const text = obj[k];
            result.push(`${k}=${text}`);
        }
        const joined = `[${result.join("|")}]`;
        return [k, joined];
    }"#;
    let mut c = cursor(source, "");
    for (input, expected) in [
        ("{z:'${bad}', '9':'nine','2':'two',hasOwnProperty:'own'}",
         "[2=two|9=nine|z=${bad}|hasOwnProperty=own]"),
        ("{hasOwnProperty:'own',z:'${bad}', '9':'nine','2':'two'}",
         "[2=two|9=nine|hasOwnProperty=own|z=${bad}]"),
    ] {
        let arg = Cursor::new(input).helper_expr().unwrap();
        let Array(values) = c.pure_call("render", vec![arg, Integer(3)], 0).unwrap() else { panic!() };
        assert!(matches!(values.as_slice(), [Integer(3), Text(s)] if s == expected));
    }
    assert_eq!(c.pure_cache.borrow().len(), 2);
}

#[test]
fn local_push_and_join_enforce_limits_and_reject_external_mutation() {
    let source = "function render(o) { const a = []; for (const k in o) { a.push(o[k]); }
                  return `[${a.join(',')}]`; }";
    let mut c = cursor(source, "");
    for n in [1022, 1023] {
        let result = c.pure_call("render", vec![Object(vec![("k".into(), Text("x".repeat(n)))])], 0);
        if n == 1022 { assert!(matches!(result, Ok(Text(s)) if s.len() == 1024)); }
        else { assert!(result.is_err()); }
    }
    assert_eq!(c.pure_cache.borrow().len(), 1);
    assert!(eval("function f(a){a.push('x');}", "f([])").is_err());
    assert!(eval("function f(a){const b=[]; b.push(1);}", "f()").is_err());
    assert!(eval("function f(Object){if(Object.prototype.hasOwnProperty.call(Object,'a')) return 1;}", "f({a:1})").is_err());
    let source = "function f(a){const b=[]; for(var i=0;i<a.length;i++) b.push('x'); return b.length;}";
    let mut c = cursor(source, "");
    assert!(matches!(c.pure_call("f", vec![Text("a".repeat(256))], 0), Ok(Integer(256))));
    assert!(c.pure_call("f", vec![Text("a".repeat(257))], 0).is_err());
}
