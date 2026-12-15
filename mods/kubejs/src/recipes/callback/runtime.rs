//! Execute the lowered listener. The parser assigns slots (including temporaries
//! for destructuring), and builtins own collection traversal and value methods.
use super::{builtins, Error, Expr, Expression, Host, Program, Statement, Stmt, Value, EVENT};

pub(super) fn run(program: &Program, host: &mut dyn Host) -> Result<(), Error> {
    let mut locals = vec![Value::Undefined; program.slots];
    locals[0] = Value::Handle(EVENT);
    Frame { locals, host }.body(&program.body)
}

fn invoke_static(host: &mut dyn Host, method: super::StaticMethod, args: Vec<Value>) -> Result<Value, String> {
    use crate::bindings::{StaticArg, StaticValue};
    let args = method.args.iter().zip(args).map(|(kind, value)| match (kind, value) {
        (StaticArg::Id, Value::String(s)) => mod_api::Identifier::parse(&s)
            .map(StaticValue::Id).map_err(|_| format!("invalid resource ID: {s}")),
        (StaticArg::Id, Value::Handle(id)) => host.static_id(id).map(StaticValue::Id),
        (StaticArg::Stack, Value::Handle(id)) => host.static_stack(id).map(StaticValue::Stack),
        (StaticArg::Id, _) => Err("expected a resource ID".into()),
        (StaticArg::Stack, _) => Err("expected an item stack".into()),
    }).collect::<Result<Vec<_>, String>>()?;
    let game = host.game().ok_or("callback has no game host")?;
    match (method.call)(game, &args)? {
        StaticValue::Text(s) => Ok(Value::String(s)),
        StaticValue::Null => Ok(Value::Null),
        object => host.static_object(object).map(Value::Handle),
    }
}

struct Frame<'a> {
    locals: Vec<Value>,
    host: &'a mut dyn Host,
}

// A break crosses blocks and try/catch but stops at the nearest switch.
// Keep its source line in case it escapes a function boundary.
enum Flow {
    Next,
    Break(usize),
}

fn error(line: usize, message: impl Into<String>) -> Error {
    Error { line, message: message.into() }
}

impl Frame<'_> {
    fn body(&mut self, body: &[Stmt]) -> Result<(), Error> {
        match self.block(body)? {
            Flow::Next => Ok(()),
            Flow::Break(line) => Err(error(line, "break outside switch")),
        }
    }

    fn block(&mut self, body: &[Stmt]) -> Result<Flow, Error> {
        use Statement::*;
        for stmt in body {
            let flow = match &stmt.kind {
                Set(slot, expr) => {
                    let value = self.eval(expr)?;
                    self.locals[*slot] = value;
                    Flow::Next
                }
                Eval(expr) => {
                    self.eval(expr)?;
                    Flow::Next
                }
                Block(stmts) => self.block(stmts)?,
                If(test, yes, no) => {
                    let condition = builtins::truthy(&self.eval(test)?);
                    self.block(if condition { yes } else { no })?
                }
                Switch(expr, cases) => {
                    let value = self.eval(expr)?;
                    let start = self.switch_start(value, cases)?;
                    for (_, stmts) in &cases[start..] {
                        if let Flow::Break(_) = self.block(stmts)? {
                            break;
                        }
                    }
                    Flow::Next
                }
                Break => Flow::Break(stmt.line),
                Try(attempt, slot, catch) => match self.block(attempt) {
                    Ok(flow) => flow,
                    Err(err) => {
                        self.locals[*slot] = Value::String(err.message);
                        self.block(catch)?
                    }
                },
            };
            if let Flow::Break(_) = flow {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    // A default in the middle is only a fallback. Stop evaluating labels
    // on the first match, even if execution falls through subsequent bodies.
    fn switch_start(
        &mut self,
        value: Value,
        cases: &[(Option<Expr>, Vec<Stmt>)],
    ) -> Result<usize, Error> {
        let mut fallback = cases.len();
        for (index, (label, _)) in cases.iter().enumerate() {
            let Some(label) = label else {
                fallback = index;
                continue;
            };
            let candidate = self.eval(label)?;
            // Cloned arrays and Text lack JS reference identity.
            if matches!(
                (&value, &candidate),
                (Value::Array(_), Value::Array(_)) | (Value::Text { .. }, Value::Text { .. })
            ) {
                return Err(error(label.line, "switch requires object identity"));
            }
            if candidate == value {
                return Ok(index);
            }
        }
        Ok(fallback)
    }

    fn args(&mut self, args: &[Expr]) -> Result<Vec<Value>, Error> {
        args.iter().map(|arg| self.eval(arg)).collect()
    }

    fn receiver(&mut self, expr: &Expr, name: &str, line: usize) -> Result<u32, Error> {
        match self.eval(expr)? {
            Value::Handle(id) => Ok(id),
            _ => Err(error(line, format!("expected host object for {name}"))),
        }
    }

    fn eval(&mut self, expr: &Expr) -> Result<Value, Error> {
        use Expression::*;
        let line = expr.line;
        match &expr.kind {
            Literal(value) => Ok(value.clone()),
            Local(slot) => Ok(self.locals[*slot].clone()),
            Static(method, args) => {
                let args = self.args(args)?;
                invoke_static(self.host, *method, args).map_err(|msg| error(line, msg))
            }
            Get(object, name) => {
                let id = self.receiver(object, name, line)?;
                self.host.get(id, name).map_err(|msg| error(line, msg))
            }
            Call(object, name, args) => {
                let id = self.receiver(object, name, line)?;
                let args = self.args(args)?;
                self.host.call(id, name, &args).map_err(|msg| error(line, msg))
            }
            And(left, right) => {
                let value = self.eval(left)?;
                if builtins::truthy(&value) {
                    self.eval(right)
                } else {
                    Ok(value)
                }
            }
            Greater(left, right) => match (self.eval(left)?, self.eval(right)?) {
                (Value::Number(a), Value::Number(b)) => Ok(Value::Bool(a > b)),
                _ => Err(error(line, "expected numeric operands for >")),
            },
            Conditional(test, yes, no) => {
                let condition = builtins::truthy(&self.eval(test)?);
                self.eval(if condition { yes } else { no })
            }
            Builtin(op, args) => {
                let args = self.args(args)?;
                builtins::apply(*op, &args, self.host).map_err(|msg| error(line, msg))
            }
            ForEach(array, slot, body) => {
                let array = self.eval(array)?;
                builtins::iterate(array, false, line, &mut |item| {
                    self.locals[*slot] = item;
                    self.body(body)?;
                    Ok(Value::Undefined)
                })
            }
            Filter(array, slot, predicate) => {
                let array = self.eval(array)?;
                builtins::iterate(array, true, line, &mut |item| {
                    self.locals[*slot] = item;
                    self.eval(predicate)
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{compile, Function, Globals, Schema};
    use Expression::{And, Call, Conditional, Filter, ForEach, Get, Greater, Literal, Local};
    use Statement::{Block, Break, Eval, If, Set, Switch, Try};
    use Value::{Bool, Number, Undefined};

    #[derive(Default)]
    struct Trace {
        reads: Vec<String>,
        calls: Vec<Vec<Value>>,
    }

    impl Host for Trace {
        fn get(&mut self, object: u32, name: &str) -> Result<Value, String> {
            self.reads.push(name.into());
            match (object, name) {
                (EVENT, "record") => Ok(Value::Handle(1)),
                (1, "enabled") => Ok(Bool(true)),
                (1, "count") => Ok(Number(3.0)),
                (EVENT, "key") => Ok(Number(2.0)),
                _ => Err(format!("missing {name}")),
            }
        }

        fn call(&mut self, object: u32, name: &str, args: &[Value]) -> Result<Value, String> {
            assert_eq!((object, name), (EVENT, "emit"));
            self.calls.push(args.to_vec());
            Ok(Undefined)
        }

        fn log(&mut self, message: &str) {
            panic!("unexpected log: {message}");
        }
    }

    #[test]
    fn destructuring_reads_receiver_once_per_dispatch() {
        let listener = Function {
            parameters: vec!["event".into()],
            body: "let { enabled, count } = event.record;
                   if (enabled && count > 0) { event.emit(count); }".into(),
            first_line: 10,
        };
        let schema = Schema {
            properties: &["record", "enabled", "count"],
            methods: &[("emit", 1)],
        };
        let program = compile(&listener, &Globals::default(), &schema).unwrap();
        for _ in 0..2 {
            let mut host = Trace::default();
            program.run(&mut host).unwrap();
            assert_eq!(host.reads, ["record", "enabled", "count"]);
            assert_eq!(host.calls, [vec![Number(3.0)]]);
        }
    }

    fn expr(kind: Expression) -> Expr {
        Expr { line: 1, kind }
    }

    fn stmt(kind: Statement) -> Stmt {
        Stmt { line: 1, kind }
    }

    fn read(name: &str) -> Expr {
        Expr { line: 42, kind: Get(Box::new(expr(Local(0))), name.into()) }
    }

    fn emit(args: Vec<Expr>) -> Stmt {
        stmt(Eval(expr(Call(Box::new(expr(Local(0))), "emit".into(), args))))
    }

    #[test]
    fn switch_skips_default_and_later_labels_and_break_crosses_try() {
        let skipped = || stmt(Eval(read("skipped")));
        let cases = vec![
            (Some(expr(Literal(Value::String("2".into())))), vec![skipped()]),
            (None, vec![skipped()]),
            (Some(expr(Literal(Number(2.0)))), vec![stmt(Set(1, expr(Literal(Bool(true)))))]),
            (Some(read("later")), vec![
                emit(vec![expr(Local(1))]),
                stmt(Try(vec![stmt(Block(vec![stmt(Break)]))], 2, vec![skipped()])),
                skipped(),
            ]),
        ];
        let program = Program {
            slots: 3,
            body: vec![
                emit(vec![expr(Local(1))]),
                stmt(Switch(read("key"), cases)),
                emit(vec![expr(Local(2))]),
            ],
        };
        let mut host = Trace::default();
        for _ in 0..2 {
            program.run(&mut host).unwrap();
            assert_eq!(host.calls, [vec![Undefined], vec![Bool(true)], vec![Undefined]]);
            host.calls.clear();
        }
        assert_eq!(host.reads, ["key", "key"]);
    }

    #[test]
    fn default_waits_for_later_labels_then_falls_through() {
        let cases = vec![
            (None, vec![emit(vec![expr(Literal(Bool(false)))])]),
            (Some(read("key")), vec![emit(vec![expr(Literal(Bool(true)))])]),
        ];
        let program = Program {
            slots: 1,
            body: vec![stmt(Switch(expr(Literal(Number(1.0))), cases))],
        };
        let mut host = Trace::default();
        program.run(&mut host).unwrap();
        assert_eq!(host.reads, ["key"]);
        assert_eq!(host.calls, [vec![Bool(false)], vec![Bool(true)]]);
    }

    #[test]
    fn lazy_operands_and_failed_argument_preserve_order_and_message() {
        let and = expr(And(Box::new(expr(Literal(Number(0.0)))), Box::new(read("rhs"))));
        let choice = expr(Conditional(
            Box::new(expr(Literal(Bool(false)))),
            Box::new(read("yes")),
            Box::new(read("key")),
        ));
        let program = Program {
            slots: 2,
            body: vec![
                stmt(If(expr(Local(1)), vec![stmt(Eval(read("then")))], vec![emit(vec![and, choice])])),
                stmt(Try(
                    vec![emit(vec![read("record"), read("bad"), read("last")])],
                    1,
                    vec![emit(vec![expr(Local(1))])],
                )),
            ],
        };
        let mut host = Trace::default();
        program.run(&mut host).unwrap();
        assert_eq!(host.reads, ["key", "record", "bad"]);
        assert_eq!(host.calls, [
            vec![Number(0.0), Number(2.0)],
            vec![Value::String("missing bad".into())],
        ]);
    }

    #[test]
    fn nested_iteration_keeps_outer_assignment_and_inner_error_line() {
        let input = expr(Literal(Value::Array(vec![Number(0.0), Number(2.0)])));
        let keep = expr(Greater(Box::new(expr(Local(1))), Box::new(expr(Literal(Number(0.0))))));
        let filtered = expr(Filter(Box::new(input), 1, Box::new(keep)));
        let each = expr(ForEach(Box::new(filtered), 2, vec![
            stmt(Set(3, expr(Local(2)))),
            emit(vec![expr(Local(3))]),
            stmt(Eval(read("inner"))),
        ]));
        let program = Program { slots: 4, body: vec![stmt(Eval(each))] };
        let mut host = Trace::default();
        assert_eq!(program.run(&mut host), Err(error(42, "missing inner")));
        assert_eq!(host.calls, [vec![Number(2.0)]]);
    }
}
