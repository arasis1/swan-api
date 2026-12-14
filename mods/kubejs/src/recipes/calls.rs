//! Preserve call order and receiver names for the listener's provider.
use super::{Cursor, Error, Globals, event, listeners::Function};
use mod_api::serde_json::{self, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Chain {
    pub receiver: String,
    pub steps: Vec<Step>,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub method: String,
    pub args: Vec<Arg>,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Literal(Value),
    Chain(Chain),
}

pub fn compile(callback: &Function, globals: &Globals) -> Result<Vec<Chain>, Error> {
    let [receiver] = callback.parameters.as_slice() else {
        return Err(Error {
            line: callback.first_line,
            message: "expected one event parameter".into(),
        });
    };
    let mut c = Cursor::new(&callback.body);
    c.globals = globals.0.clone();
    let offset = callback.first_line.saturating_sub(1);
    c.event_chains(receiver, offset).map_err(|mut error| {
        error.line += offset;
        error
    })
}

impl Cursor<'_> {
    fn event_chains(&mut self, receiver: &str, offset: usize) -> Result<Vec<Chain>, Error> {
        let mut chains = Vec::new();
        loop {
            self.skip()?;
            if self.remaining().is_empty() {
                return Ok(chains);
            }
            let name = self.ident()?;
            if name != receiver || event::reserved(&name) {
                return Err(self.error(format!("expected event receiver {receiver}, found {name}")));
            }
            chains.push(self.method_chain(name, offset, 0)?);
            self.statement_end()?;
        }
    }

    fn method_chain(&mut self, receiver: String, offset: usize, depth: usize) -> Result<Chain, Error> {
        if depth >= 64 {
            return Err(self.error("call nesting limit exceeded"));
        }
        let line = offset + self.line();
        let mut steps = Vec::new();
        self.expect(".")?;
        loop {
            let method = self.ident()?;
            let line = offset + self.line();
            self.expect("(")?;
            let mut args = Vec::new();
            while !self.eat(")")? {
                args.push(self.chain_argument(offset, depth + 1)?);
                if !self.eat(",")? {
                    self.expect(")")?;
                    break;
                }
            }
            steps.push(Step { method, args, line });
            // A failed dot probe must leave newlines for statement_end.
            let end = self.pos;
            if !self.eat(".")? {
                self.pos = end;
                break;
            }
        }
        Ok(Chain { receiver, steps, line })
    }

    fn chain_argument(&mut self, offset: usize, depth: usize) -> Result<Arg, Error> {
        // The closing-parenthesis probe already skipped leading trivia.
        let start = self.pos;
        if let Ok(name) = self.ident() {
            let after_name = self.pos;
            if !event::reserved(&name) && self.eat(".")? {
                self.ident()?;
                if self.eat("(")? {
                    self.pos = after_name;
                    return self.method_chain(name, offset, depth).map(Arg::Chain);
                }
            }
            // A global member without parentheses can be a static value.
            self.pos = start;
        }
        let value = self.static_element(false, 0)?;
        let mut json = String::new();
        value.write(&mut json, false).map_err(|e| self.error(e))?;
        serde_json::from_str(&json).map(Arg::Literal).map_err(|e| self.error(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn callback(body: &str) -> Function {
        Function { parameters: vec!["e".into()], body: body.into(), first_line: 12 }
    }

    #[test]
    fn preserves_other_receivers_and_static_values() {
        let mut globals = Globals::default();
        globals.load_startup("global.limit = 7;").unwrap();
        let rows = compile(&callback(
            "e.add(Other.of('x', Inner.get()).scale(-1.25), global.limit)\r\n\
             .set({flags: [true, false, null]}); e.done() // end\n e.reset()"
        ), &globals).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].receiver, "e");
        assert_eq!(rows[0].steps[1].line, 13);
        assert_eq!(rows[2].line, 14);
        let args = &rows[0].steps[0].args;
        let Arg::Chain(other) = &args[0] else { panic!() };
        assert_eq!(other.receiver, "Other");
        assert_eq!(other.steps[0].args[0], Arg::Literal("x".into()));
        assert!(matches!(&other.steps[0].args[1], Arg::Chain(c) if c.receiver == "Inner"));
        assert_eq!(other.steps[1].args, [Arg::Literal((-1.25).into())]);
        assert_eq!(args[1], Arg::Literal(7.into()));
        let Arg::Literal(obj) = &rows[0].steps[1].args[0] else { panic!() };
        assert_eq!(obj["flags"], Value::from(vec![true.into(), false.into(), Value::Null]));
    }

    #[test]
    fn rejects_the_whole_callback_at_the_unsupported_statement() {
        for tail in ["event.run()", "e.add(x + 1)", "e.run() e.next()", "e.run(A.bad(,) )"] {
            let body = format!("e.ok()\n/* comment */ {tail}");
            assert_eq!(compile(&callback(&body), &Globals::default()).unwrap_err().line, 13);
        }
    }
}
