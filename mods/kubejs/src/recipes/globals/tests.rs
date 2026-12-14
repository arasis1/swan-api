use super::{Cursor, Globals};

#[test]
fn const_functions_preserve_source_and_members() {
    let mut cursor = Cursor::new("const pair = (a, b) => { return {a, b}; };
        const single = (x) => { return x; };
        const bare = x /* param */ => { return `}${x}`; };
        const table = { id: 1, run: function (level, player) { this.use(level, player); } };
        const alias = table.run;");
    cursor.declarations(true).unwrap();
    assert!(cursor.remaining().is_empty());
    let globals = Globals(cursor.globals);
    let pair = globals.function(&["pair"]).unwrap();
    assert_eq!(pair.parameters, ["a", "b"]);
    assert_eq!(pair.body, " return {a, b}; ");
    assert_eq!(globals.function(&["single"]).unwrap().parameters, ["x"]);
    let bare = globals.function(&["bare"]).unwrap();
    assert_eq!(bare.first_line, 3);
    assert_eq!(bare.body, " return `}${x}`; ");
    assert_eq!(globals.keys(&["table"]).unwrap(), ["id", "run"]);
    let run = globals.function(&["table", "run"]).unwrap();
    assert_eq!(run.parameters, ["level", "player"]);
    assert_eq!(run.body, " this.use(level, player); ");
    assert_eq!(globals.function(&["alias"]).unwrap().body, run.body);
}

#[test]
fn invalid_block_arrows_do_not_bind() {
    for expr in ["(x, x) => {}", "(return) => {}", "x\n=> {}", "(x) /*\n*/ => {}",
        "x => x", "(x) => {", "(x,,y) => {}"] {
        let source = format!("const f = {expr};");
        let mut cursor = Cursor::new(&source);
        assert!(cursor.declarations(true).is_err(), "{expr}");
        assert!(!cursor.globals.contains_key("f"));
    }
}
