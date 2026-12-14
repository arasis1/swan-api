use super::*;
use crate::recipes::compile;

#[test]
fn consecutive_input_output_loops_resume_after_early_row_exit() {
    let mut c = Cursor::new("for(var i=0;i<ins.length;i++){var e=ins[i]; if(!e) continue; take(e);}
        for(var j=0;j<outs.length;j++){var o=outs[j]; if(!o) continue; give(o);} done");
    c.binding = Some([
        ("ins".into(), Element::Array(vec![Element::Null, Element::Integer(7)])),
        ("outs".into(), Element::Array(vec![Element::Integer(9), Element::Integer(2)])),
    ].into());
    let mut out = Output::default();
    let mut seen = Vec::new();
    for (counter, row, action) in [("i", "e", "take"), ("j", "o", "give")] {
        c.expect("for").unwrap();
        c.shared_indexed_loop("event", &mut out, |c, out| {
            assert_eq!(out.index_depth, 1);
            c.parts(&["if", "(", "!", row, ")", "continue", ";"])?;
            let scope = c.binding.as_mut().unwrap();
            assert!(scope.insert("local".into(), Element::Null).is_none());
            let Element::Integer(index) = scope[counter] else { panic!() };
            if !scope[row].truthy() { return Ok(()); }
            let Element::Integer(value) = scope[row] else { panic!() };
            c.parts(&[action, "(", row, ")", ";"])?;
            assert!(c.remaining().is_empty());
            seen.push((action, index, value));
            Ok(())
        }).unwrap();
        assert_eq!(c.binding.as_ref().unwrap().len(), 2);
        assert_eq!(out.index_depth, 0);
    }
    assert_eq!(seen, [("take", 1, 7), ("give", 0, 9), ("give", 1, 2)]);
    assert_eq!(out.nested_rows, 4);
    assert_eq!(c.remaining(), " done");
}

const SCRIPT: &str = "const emit = function(e, entries) {
    if (!entries || !Array.isArray(entries)) {
        report('}'); return;
    }
    for (var k = 0; k < entries.length; k++) {
        var entry = entries[k];
        const add = e.stonecutting;
        e.custom({type:'a:b', n:k}).id(entry.id);
    }
    e.custom({type:'a:b'}).id('a:last');
};
ServerEvents.recipes(e => { emit(e, [{id:'a:b'}, {id:'a:a'}]); });";

#[test]
fn rows_preserve_order_counter_and_outer_continuation() {
    let recipes = compile(SCRIPT).unwrap();
    assert_eq!(recipes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a:b", "a:a", "a:last"]);
    assert!(recipes[0].json.contains("\"n\":0"));
    assert!(recipes[1].json.contains("\"n\":1"));
    let empty = SCRIPT.replace("[{id:'a:b'}, {id:'a:a'}]", "[]");
    let repeated = compile(&SCRIPT.replace("'a:a'", "'a:b'")).unwrap();
    assert_eq!(repeated.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a:b", "a:b", "a:last"]);
    assert_eq!(compile(&empty).unwrap()[0].id, "a:last");
}

#[test]
fn active_guard_and_later_row_errors_retain_source_lines() {
    for arg in ["null", "'text'", "false", "{}"] {
        let error = compile(&SCRIPT.replace("[{id:'a:b'}, {id:'a:a'}]", arg)).unwrap_err();
        assert_eq!(error.line, 12);
        assert!(error.message.contains("emit:3:") && error.message.contains("report"), "{error:?}");
    }
    let error = compile(&SCRIPT.replace("{id:'a:a'}", "{}")).unwrap_err();
    assert_eq!(error.line, 12);
    assert!(error.message.contains("emit:8: k=1:"), "{error:?}");
}

#[test]
fn mismatches_shadowing_and_scope_leaks_fail_closed() {
    for (from, to) in [
        ("isArray(entries)", "isArray(other)"),
        ("k++", "j++"),
        ("entries[k]", "entries[j]"),
        ("entries[k]", "entries[k[0]]"),
        ("var entry =", "var k ="),
        ("'a:last'", "entry.id"),
    ] {
        assert!(compile(&SCRIPT.replace(from, to)).is_err(), "{to}");
    }
}

#[test]
fn indexed_rows_share_existing_limits() {
    for (depth, rows, bytes) in [(8, 0, 0), (0, 4096, 0), (0, 0, 16 * 1024 * 1024)] {
        let mut c = Cursor::new("for(var i=0;i<xs.length;i++){var x=xs[i]; e.custom({type:'a:b'}).id('a:x');}");
        c.binding = Some([("xs".into(), Element::Array(vec![Element::Null]))].into());
        c.copied_bytes = bytes;
        let mut out = Output { index_depth: depth, nested_rows: rows, ..Output::default() };
        assert!(c.indexed_statements("e", &mut out).is_err());
        assert!(out.calls.is_empty());
        assert_eq!(out.index_depth, depth);
    }
}

#[test]
fn unrelated_predicate_and_failed_iteration_restore_cursor_state() {
    let mut c = Cursor::new("if (!flag) {}");
    let mut out = Output::default();
    assert!(!c.indexed_statements("e", &mut out).unwrap());
    assert_eq!(c.pos, 0);
    let mut c = Cursor::new("for(var i=0;i<xs.length;i++){var x=xs[i]; bad();} tail");
    c.binding = Some([("xs".into(), Element::Array(vec![Element::Null]))].into());
    assert!(c.indexed_statements("e", &mut out).is_err());
    assert_eq!(out.index_depth, 0);
    assert_eq!(c.remaining(), " tail");
    assert_eq!(c.binding.unwrap().len(), 1);
}
