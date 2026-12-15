//! Registration-time parser for native event bodies. No source or dynamic
//! member lookup outside the supplied schema survives compilation.
use super::*;
use crate::recipes::Cursor;
use mod_api::serde_json::Value as Json;

pub(super) fn compile(callback: &Function, globals: &Globals, schema: &Schema<'_>)
    -> Result<Program, Error>
{
    let [event] = callback.parameters.as_slice() else {
        return Err(Error { line: callback.first_line, message: "expected one event parameter".into() });
    };
    let mut p = Parser {
        c: Cursor::new(&callback.body), globals, schema,
        offset: callback.first_line.saturating_sub(1),
        locals: Vec::new(), base: 0, slots: 0, switches: 0,
        static_reads: Default::default(),
    };
    p.program(event).map_err(|mut e| { e.line += p.offset; e })
}

struct Parser<'a> {
    c: Cursor<'a>,
    globals: &'a Globals,
    schema: &'a Schema<'a>,
    offset: usize,
    locals: Vec<(String, Slot)>,
    base: usize,
    slots: usize,
    switches: usize,
    // A later lexical declaration must not let an earlier use fall through
    // to a native provider, including uses inside its own initializer.
    static_reads: std::collections::HashSet<String>,
}

fn literal(value: Json) -> Option<Value> {
    Some(match value {
        Json::Null => Value::Null,
        Json::Bool(b) => Value::Bool(b),
        Json::Number(n) => Value::Number(n.as_f64()?),
        Json::String(s) => Value::String(s),
        Json::Array(a) => Value::Array(a.into_iter().map(literal).collect::<Option<_>>()?),
        Json::Object(_) => return None,
    })
}

impl Parser<'_> {
    fn program(&mut self, event: &str) -> Result<Program, Error> {
        self.declare(event.to_owned())?;
        let mut body = Vec::new();
        loop {
            self.c.skip()?;
            if self.c.remaining().is_empty() { break; }
            body.push(self.statement(0)?);
        }
        Ok(Program { slots: self.slots, body })
    }

    fn line(&self) -> usize { self.offset + self.c.line() }

    // A failed lookahead must leave newlines for statement_end().
    fn take(&mut self, token: &str) -> Result<bool, Error> {
        let start = self.c.pos;
        if self.c.eat(token)? && !(token.starts_with(|x: char| x.is_ascii_alphabetic())
            && self.c.remaining().starts_with(|x: char| x.is_ascii_alphanumeric() || matches!(x, '_' | '$')))
        { return Ok(true); }
        self.c.pos = start;
        Ok(false)
    }

    fn limit(&self, depth: usize) -> Result<(), Error> {
        if depth > 48 { return Err(self.c.error("callback nesting limit")); }
        Ok(())
    }

    fn alloc(&mut self) -> Slot {
        let slot = self.slots;
        self.slots += 1;
        slot
    }

    fn declare(&mut self, name: String) -> Result<Slot, Error> {
        if self.static_reads.contains(&name) {
            return Err(self.c.error(format!("cannot access {name} before initialization")));
        }
        if matches!(name.as_str(), "true" | "false" | "null" | "let" | "if" | "else" | "switch"
            | "case" | "default" | "try" | "catch" | "break" | "Text" | "console")
            || self.locals[self.base..].iter().any(|(n, _)| n == &name)
        { return Err(self.c.error(format!("invalid or duplicate callback binding {name}"))); }
        let slot = self.alloc();
        self.locals.push((name, slot));
        Ok(slot)
    }

    fn local(&self, name: &str) -> Option<Slot> {
        self.locals.iter().rev().find(|(n, _)| n == name).map(|(_, slot)| *slot)
    }

    fn scope<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        let old = self.base;
        let parent = std::mem::take(&mut self.static_reads);
        self.base = self.locals.len();
        let result = f(self);
        self.static_reads.extend(parent);
        self.locals.truncate(self.base);
        self.base = old;
        result
    }

    fn block(&mut self, depth: usize) -> Result<Vec<Stmt>, Error> {
        self.c.expect("{")?;
        let mut body = Vec::new();
        while !self.take("}")? { body.push(self.statement(depth + 1)?); }
        Ok(body)
    }

    fn branch(&mut self, depth: usize) -> Result<Vec<Stmt>, Error> {
        self.c.skip()?;
        self.scope(|p| {
            if p.c.remaining().starts_with('{') { p.block(depth) }
            else { Ok(vec![p.statement(depth + 1)?]) }
        })
    }

    fn statement(&mut self, depth: usize) -> Result<Stmt, Error> {
        self.limit(depth)?;
        self.c.skip()?;
        let line = self.line();
        let kind = if self.take(";")? {
            Statement::Block(vec![])
        } else if self.c.remaining().starts_with('{') {
            Statement::Block(self.scope(|p| p.block(depth))?)
        } else if self.take("if")? {
            self.c.expect("(")?;
            let condition = self.expr(depth + 1)?;
            self.c.expect(")")?;
            let yes = self.branch(depth)?;
            let no = if self.take("else")? { self.branch(depth)? } else { vec![] };
            Statement::If(condition, yes, no)
        } else if self.take("switch")? {
            self.scope(|p| p.switch(depth))?
        } else if self.take("try")? {
            let body = self.scope(|p| p.block(depth))?;
            self.c.parts(&["catch", "("])?;
            let name = self.c.ident()?;
            self.c.expect(")")?;
            self.scope(|p| {
                let slot = p.declare(name)?;
                Ok(Statement::Try(body, slot, p.block(depth)?))
            })?
        } else {
            let simple = if self.take("let")? {
                self.binding(depth, line)?
            } else if self.take("break")? {
                if self.switches == 0 { return Err(self.c.error("break outside switch")); }
                Statement::Break
            } else {
                let start = self.c.pos;
                let name = self.c.ident()?;
                if self.take("=")? {
                    let slot = self.local(&name).ok_or_else(|| self.c.error(format!("unknown local {name}")))?;
                    Statement::Set(slot, self.expr(depth + 1)?)
                } else {
                    self.c.pos = start;
                    Statement::Eval(self.expr(depth + 1)?)
                }
            };
            self.c.statement_end()?;
            simple
        };
        Ok(Stmt { line, kind })
    }

    fn binding(&mut self, depth: usize, line: usize) -> Result<Statement, Error> {
        if !self.take("{")? {
            let name = self.c.ident()?;
            let rhs = if self.take("=")? { self.expr(depth + 1)? } else {
                Expr { line, kind: Expression::Literal(Value::Undefined) }
            };
            return Ok(Statement::Set(self.declare(name)?, rhs));
        }
        let mut names = Vec::new();
        loop {
            let name = self.c.ident()?;
            self.property(&name)?;
            names.push(name);
            if !self.take(",")? { break; }
        }
        self.c.parts(&["}", "="])?;
        // Evaluate the source only once, even when it is a host method call.
        let temp = self.alloc();
        let mut sets = vec![Stmt { line, kind: Statement::Set(temp, self.expr(depth + 1)?) }];
        for name in names {
            let slot = self.declare(name.clone())?;
            let object = Expr { line, kind: Expression::Local(temp) };
            let get = Expr { line, kind: Expression::Get(Box::new(object), name) };
            sets.push(Stmt { line, kind: Statement::Set(slot, get) });
        }
        Ok(Statement::Block(sets))
    }

    fn switch(&mut self, depth: usize) -> Result<Statement, Error> {
        self.c.expect("(")?;
        let value = self.expr(depth + 1)?;
        self.c.parts(&[")", "{"])?;
        self.switches += 1;
        let mut arms: Vec<(Option<Expr>, Vec<Stmt>)> = vec![];
        let mut default = false;
        while !self.take("}")? {
            if self.take("case")? {
                let label = self.expr(depth + 1)?;
                self.c.expect(":")?;
                arms.push((Some(label), vec![]));
            } else if self.take("default")? {
                if default { return Err(self.c.error("duplicate default")); }
                default = true;
                self.c.expect(":")?;
                arms.push((None, vec![]));
            } else {
                let (_, body) = arms.last_mut().ok_or_else(|| self.c.error("expected switch label"))?;
                body.push(self.statement(depth + 1)?);
            }
        }
        self.switches -= 1;
        Ok(Statement::Switch(value, arms))
    }

    fn expr(&mut self, depth: usize) -> Result<Expr, Error> {
        self.limit(depth)?;
        let mut left = self.comparison(depth)?;
        let line = left.line;
        let mut count = 0;
        while self.take("&&")? {
            count += 1;
            self.limit(depth + count)?;
            let right = self.comparison(depth)?;
            left = Expr { line, kind: Expression::And(Box::new(left), Box::new(right)) };
        }
        if self.take("?")? {
            let yes = self.expr(depth + 1)?;
            self.c.expect(":")?;
            let no = self.expr(depth + 1)?;
            left = Expr { line, kind: Expression::Conditional(Box::new(left), Box::new(yes), Box::new(no)) };
        }
        Ok(left)
    }

    fn comparison(&mut self, depth: usize) -> Result<Expr, Error> {
        let left = self.member(depth)?;
        if !self.take(">")? { return Ok(left); }
        let right = self.member(depth)?;
        Ok(Expr { line: left.line, kind: Expression::Greater(Box::new(left), Box::new(right)) })
    }

    fn member(&mut self, depth: usize) -> Result<Expr, Error> {
        self.c.skip()?;
        let line = self.line();
        let kind = match self.c.remaining().chars().next() {
            Some('(') => {
                self.c.pos += 1;
                let inner = self.expr(depth + 1)?;
                self.c.expect(")")?;
                inner.kind
            }
            Some('"' | '\'') => Expression::Literal(Value::String(self.c.string()?)),
            Some('`') => self.template(depth)?,
            Some('-' | '0'..='9') => {
                let n = self.c.number()?.parse().map_err(|_| self.c.error("invalid number"))?;
                Expression::Literal(Value::Number(n))
            }
            _ => {
                let name = self.c.ident()?;
                use crate::recipes::arrays::Element;
                match (name.as_str(), self.local(&name), self.globals.0.get(&name)) {
                    ("true" | "false", _, _) => Expression::Literal(Value::Bool(name == "true")),
                    ("null", _, _) => Expression::Literal(Value::Null),
                    (_, Some(slot), _) => Expression::Local(slot),
                    (_, _, Some(Element::Native(class, None))) => {
                        self.static_reads.insert(name.clone());
                        self.c.expect(".")?;
                        let member = self.c.ident()?;
                        self.c.expect("(")?;
                        let args = self.arguments(depth)?;
                        let method = class.method(&member, args.len()).ok_or_else(||
                            self.c.error(format!("unsupported static method {name}.{member}/{}", args.len())))?;
                        Expression::Static(method, args)
                    }
                    ("Text" | "console", _, _) => {
                        self.c.expect(".")?;
                        let method = self.c.ident()?;
                        let op = match (name.as_str(), method.as_str()) {
                            ("Text", "translate") => Builtin::Translate,
                            ("console", "log") => Builtin::Log,
                            _ => return Err(self.c.error(format!("unsupported {name}.{method}"))),
                        };
                        self.c.expect("(")?;
                        let arg = self.expr(depth + 1)?;
                        self.c.expect(")")?;
                        Expression::Builtin(op, vec![arg])
                    }
                    _ => {
                        let json = self.globals.literal(&[&name]).map_err(|e| self.c.error(e))?;
                        Expression::Literal(literal(json).ok_or_else(|| self.c.error(format!("unsupported global {name}")))?)
                    }
                }
            }
        };
        let mut object = Expr { line, kind };
        let mut count = 0;
        while self.take(".")? {
            count += 1;
            self.limit(depth + count)?;
            let name = self.c.ident()?;
            let line = self.line();
            let kind = if !self.take("(")? {
                if name == "length" { Expression::Builtin(Builtin::Length, vec![object]) }
                else {
                    self.property(&name)?;
                    Expression::Get(Box::new(object), name)
                }
            } else if name == "forEach" || name == "filter" {
                self.iteration(object, name == "filter", depth)?
            } else {
                let mut args = self.arguments(depth)?;
                match (name.as_str(), args.len()) {
                    ("red", 0) => Expression::Builtin(Builtin::Red, vec![object]),
                    ("includes", 1) => {
                        args.insert(0, object);
                        Expression::Builtin(Builtin::Includes, args)
                    }
                    _ if self.schema.methods.contains(&(name.as_str(), args.len())) =>
                        Expression::Call(Box::new(object), name, args),
                    _ => return Err(self.c.error(format!("unsupported method {name}/{}", args.len()))),
                }
            };
            object = Expr { line, kind };
        }
        Ok(object)
    }

    fn arguments(&mut self, depth: usize) -> Result<Vec<Expr>, Error> {
        let mut args = vec![];
        if !self.take(")")? {
            loop {
                args.push(self.expr(depth + 1)?);
                if self.take(")")? { break; }
                self.c.expect(",")?;
            }
        }
        Ok(args)
    }

    fn property(&self, name: &str) -> Result<(), Error> {
        if self.schema.properties.contains(&name) { Ok(()) }
        else { Err(self.c.error(format!("unsupported property {name}"))) }
    }

    fn iteration(&mut self, object: Expr, filter: bool, depth: usize) -> Result<Expression, Error> {
        let parens = self.take("(")?;
        let name = self.c.ident()?;
        if parens { self.c.expect(")")?; }
        if self.c.skip_has_newline()? { return Err(self.c.error("newline before arrow")); }
        self.c.expect("=>")?;
        let enclosing = self.switches;
        self.switches = 0;
        let kind = self.scope(|p| {
            let slot = p.declare(name)?;
            if filter {
                let predicate = p.expr(depth + 1)?;
                Ok(Expression::Filter(Box::new(object), slot, Box::new(predicate)))
            } else {
                Ok(Expression::ForEach(Box::new(object), slot, p.block(depth)?))
            }
        })?;
        self.switches = enclosing;
        self.c.expect(")")?;
        Ok(kind)
    }

    fn template(&mut self, depth: usize) -> Result<Expression, Error> {
        self.c.expect("`")?;
        let mut parts = Vec::new();
        loop {
            let line = self.line();
            let start = self.c.pos;
            loop {
                let rest = self.c.remaining();
                if rest.starts_with('`') || rest.starts_with("${") { break; }
                let ch = rest.chars().next().ok_or_else(|| self.c.error("unterminated template"))?;
                self.c.pos += ch.len_utf8();
                if ch == '\\' {
                    let escaped = self.c.remaining().chars().next().ok_or_else(|| self.c.error("unfinished escape"))?;
                    self.c.pos += escaped.len_utf8();
                }
            }
            // Reuse the ordinary lexer for escapes without evaluating interpolations.
            let raw = &self.c.source[start..self.c.pos];
            let quoted = format!("`{raw}`");
            let text = Cursor::new(&quoted).string().map_err(|e| self.c.error(e.message))?;
            parts.push(Expr { line, kind: Expression::Literal(Value::String(text)) });
            if self.c.eat("`")? { break; }
            self.c.expect("${")?;
            parts.push(self.expr(depth + 1)?);
            self.c.expect("}")?;
        }
        Ok(Expression::Builtin(Builtin::Template, parts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(body: &str) -> Result<Program, Error> {
        let callback = Function { parameters: vec!["e".into()], body: body.into(), first_line: 21 };
        compile(&callback, &Globals::default(), &Schema {
            properties: &["values", "ready"], methods: &[("emit", 1), ("current", 0)],
        })
    }

    #[test]
    fn rejects_unknown_members_and_arity_before_any_dispatch() {
        for (input, line) in [
            ("e.emit(true);\nif(false) { e.other() }", 22),
            ("e.emit(true);\ne.emit()", 22),
            ("let { unknown } = e", 21),
            ("e.emit(e.current(false))", 21),
            ("e.emit(e.unknown)", 21),
            ("e.emit(other.current())", 21),
            ("try { e.unknown() } catch (err) {}", 21),
            ("e.values.filter(x=>x.other())", 21),
            ("console.log(`x=${bad}`)", 21),
            ("e.emit(true);\nlet missing =", 22),
        ] {
            assert_eq!(parse(input).unwrap_err().line, line, "{input}");
        }
    }

    #[test]
    fn block_and_callback_scopes_do_not_leak() {
        for input in [
            "if (true) { let x = true } e.emit(x)",
            "e.values.forEach(x=>{}); e.emit(x)",
            "try {} catch (err) {} e.emit(err)",
            "let x; let x", "let { values, values } = e", "missing = true",
            "switch(e.current()) { default: e.values.forEach(x=>{break}) }",
            "switch(e.current()) { default: break; default: break }",
        ] {
            assert!(parse(input).is_err(), "{input}");
        }
    }

    #[derive(Default)]
    struct Trace(Vec<Value>);
    impl Host for Trace {
        fn get(&mut self, _: u32, name: &str) -> Result<Value, String> {
            match name {
                "values" => Ok(Value::Array(vec![Value::String("a".into()), Value::String("b".into())])),
                "ready" => Ok(Value::Bool(true)),
                _ => Err(name.into()),
            }
        }
        fn call(&mut self, _: u32, name: &str, args: &[Value]) -> Result<Value, String> {
            match (name, args) {
                ("current", []) => Err("offline".into()),
                ("emit", [v]) => { self.0.push(v.clone()); Ok(Value::Undefined) }
                _ => Err(name.into()),
            }
        }
        fn log(&mut self, text: &str) { self.0.push(Value::String(text.into())); }
    }

    #[test]
    fn native_body_compiles_once_and_restarts_locals_on_each_dispatch() {
        let program = parse(r#"let {values, ready} = e
            let found
            e.emit(found)
            values.forEach(x => {
                try { e.current() } catch (error) { console.log(`${x}: ${error}`) }
                switch (x) {
                    case "a": found = true; break
                    default: e.emit(found)
                }
            })
            let hits = values.filter(x => values.includes(x)).length > 0
            if (hits && found) e.emit(ready ? Text.translate("demo.ok").red() : null)"#).unwrap();
        for _ in 0..2 {
            let mut host = Trace::default();
            program.run(&mut host).unwrap();
            assert_eq!(host.0, [Value::Undefined, Value::String("a: offline".into()),
                Value::String("b: offline".into()), Value::Bool(true),
                Value::Text { key: "demo.ok".into(), red: true }]);
        }
    }
}
