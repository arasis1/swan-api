//! Restricted level callbacks. Bindings are immutable, with no shadowing.
//! Coordinates and field values use decimal i32 terms and checked +/-.
//! Loops require for (let i = start; i <= end; i++) { ... } (or <).
//! Entity field lookup, presence test, set and optional setChanged are adjacent.
//! No general JS evaluation, coercion, string escapes or arbitrary method calls.
use crate::level_calls::Op;

type Pos = [i32; 3];
type Result<T, E = String> = std::result::Result<T, E>;

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    line: usize,
}

fn tokens(mut s: &str, mut line: usize) -> Result<Vec<Token<'_>>> {
    let mut out = Vec::new();
    while !s.is_empty() {
        let c = s.as_bytes()[0];
        if c.is_ascii_whitespace() {
            if c == b'\n' || (c == b'\r' && !s.starts_with("\r\n")) {
                line = line.saturating_add(1);
            }
            s = &s[1..];
            continue;
        }
        if s.starts_with("//") {
            s = &s[s.find(['\r', '\n', '\u{2028}', '\u{2029}']).unwrap_or(s.len())..];
            continue;
        }
        let n = match c {
            b'\'' | b'"' => {
                let end = s[1..].find([c as char, '\\', '\r', '\n', '\u{2028}', '\u{2029}'])
                    .ok_or_else(|| format!("line {line}: unclosed string"))? + 1;
                if s.as_bytes()[end] != c {
                    return Err(format!("line {line}: unsupported string escape or newline"));
                }
                end + 1
            }
            _ if c.is_ascii_alphanumeric() || b"_$".contains(&c) => s.bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || b"_$".contains(b)).count(),
            _ if s.starts_with("++") || s.starts_with("--") || s.starts_with("<=") => 2,
            _ if b"(){}[].,;=!+-<".contains(&c) => 1,
            _ => return Err(format!("line {line}: unsupported token {}", s.chars().next().unwrap())),
        };
        out.push(Token { text: &s[..n], line });
        s = &s[n..];
    }
    out.push(Token { text: "", line });
    Ok(out)
}

#[derive(Clone, Copy)]
enum Value<'a> {
    Int(i32),
    Text(&'a str),
    Block(Pos),
    Entity(Pos),
    ConsumedField,
}

struct Compiler<'a> {
    level: &'a str,
    input: Vec<Token<'a>>,
    at: usize,
    vars: Vec<(&'a str, Value<'a>)>,
    ops: Vec<Op>,
    budget: usize,
}

fn identifier(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_$".contains(&c))
        && !matches!(s, "let" | "const" | "if" | "for" | "true" | "false" | "null"
            | "return" | "new" | "this" | "var" | "function" | "delete" | "typeof"
            | "in" | "instanceof" | "void" | "class" | "break" | "continue" | "else"
            | "switch" | "case" | "throw" | "try" | "catch" | "finally" | "while"
            | "do" | "with" | "debugger" | "default" | "import" | "export" | "extends"
            | "super" | "enum" | "yield" | "await")
}

pub fn compile(parameter: &str, body: &str, first_line: usize) -> Result<Vec<Op>, String> {
    if !identifier(parameter) {
        return Err(format!("line {first_line}: expected one level parameter"));
    }
    let mut c = Compiler {
        level: parameter,
        input: tokens(body, first_line)?,
        at: 0,
        vars: Vec::new(),
        ops: Vec::new(),
        budget: 65_536,
    };
    c.statements(0)?;
    c.expect("")?;
    Ok(c.ops)
}

impl<'a> Compiler<'a> {
    fn token(&self) -> Token<'a> {
        self.input[self.at]
    }

    fn error(&self, expected: &str) -> String {
        let Token { text, line } = self.token();
        format!("line {line}: expected {expected}, found {text:?}")
    }

    fn eat(&mut self, s: &str) -> bool {
        if self.token().text != s {
            return false;
        }
        self.at += 1;
        true
    }

    fn expect(&mut self, s: &str) -> Result<()> {
        if self.eat(s) { Ok(()) } else { Err(self.error(s)) }
    }

    fn sequence(&mut self, parts: &[&str]) -> Result<()> {
        for part in parts {
            self.expect(part)?;
        }
        Ok(())
    }

    fn end(&mut self) -> Result<()> {
        if self.eat(";") || matches!(self.token().text, "" | "}")
            || self.input[self.at - 1].line < self.token().line
        {
            Ok(())
        } else {
            Err(self.error("statement end"))
        }
    }

    fn lookup(&self) -> Option<Value<'a>> {
        self.vars.iter().find(|(name, _)| *name == self.token().text).map(|v| v.1)
    }

    fn name(&mut self) -> Result<&'a str> {
        let name = self.token().text;
        if !identifier(name) || name == self.level || self.lookup().is_some() {
            return Err(self.error("fresh local name"));
        }
        self.at += 1;
        Ok(name)
    }

    fn string(&mut self) -> Result<&'a str> {
        let s = self.token().text;
        let value = if s.starts_with(['"', '\'']) {
            &s[1..s.len() - 1]
        } else if let Some(Value::Text(v)) = self.lookup() {
            v
        } else {
            return Err(self.error("string constant"));
        };
        self.at += 1;
        Ok(value)
    }

    fn number(&mut self) -> Result<i32> {
        let mut sum = 0i32;
        let mut subtract = false;
        loop {
            let negative = self.eat("-");
            let s = self.token().text;
            let term = if let Some(Value::Int(n)) = self.lookup() {
                i64::from(n)
            } else {
                if s.len() > 1 && s.starts_with('0') {
                    return Err(self.error("decimal integer without leading zero"));
                }
                s.parse::<i64>().map_err(|_| self.error("integer constant"))?
            };
            let term = i32::try_from(if negative { -term } else { term })
                .map_err(|_| self.error("i32 term"))?;
            sum = if subtract { sum.checked_sub(term) } else { sum.checked_add(term) }
                .ok_or_else(|| self.error("i32 sum"))?;
            self.at += 1;
            subtract = self.eat("-");
            if !subtract && !self.eat("+") {
                return Ok(sum);
            }
        }
    }

    fn block(&mut self) -> Result<Pos> {
        if let Some(Value::Block(pos)) = self.lookup() {
            self.at += 1;
            return Ok(pos);
        }
        self.sequence(&[self.level, ".", "getBlock", "("])?;
        let x = self.number()?;
        self.expect(",")?;
        let y = self.number()?;
        self.expect(",")?;
        let z = self.number()?;
        self.expect(")")?;
        Ok([x, y, z])
    }

    fn binding(&mut self) -> Result<()> {
        let name = self.name()?;
        self.expect("=")?;
        let value = if let Some(Value::Entity(pos)) = self.lookup() {
            let entity = self.token().text;
            self.at += 1;
            self.expect("[")?;
            let field = self.string()?.to_owned();
            self.expect("]")?;
            self.end()?;
            self.sequence(&["if", "(", name, ")", "{", name, ".", "set", "("])?;
            let value = self.number()?;
            self.expect(")")?;
            self.end()?;
            let mark_changed = self.eat(entity);
            if mark_changed {
                self.sequence(&[".", "setChanged", "(", ")"])?;
                self.end()?;
            }
            self.expect("}")?;
            self.ops.push(Op::SetIfPresent { pos, field, value, mark_changed });
            // Keep the name reserved, without allowing later unguarded access.
            self.vars.push((name, Value::ConsumedField));
            return Ok(());
        } else if self.token().text == self.level || matches!(self.lookup(), Some(Value::Block(_))) {
            let pos = self.block()?;
            if self.eat(".") {
                self.expect("entity")?;
                Value::Entity(pos)
            } else {
                Value::Block(pos)
            }
        } else if self.token().text.starts_with(['"', '\'']) || matches!(self.lookup(), Some(Value::Text(_))) {
            Value::Text(self.string()?)
        } else {
            Value::Int(self.number()?)
        };
        self.end()?;
        self.vars.push((name, value));
        Ok(())
    }

    fn toggle(&mut self) -> Result<()> {
        self.expect("(")?;
        let active = !self.eat("!");
        let Some(Value::Block(pos)) = self.lookup() else {
            return Err(self.error("block binding"));
        };
        let block = self.token().text;
        self.at += 1;
        self.sequence(&[".", "entity", ".", "active", ".", "get", "(", ")", ")"])?;
        let braces = self.eat("{");
        self.sequence(&[block, ".", "entity", ".", "toggleActivation", "(", ")"])?;
        self.end()?;
        if braces {
            self.expect("}")?;
        }
        self.ops.push(Op::ToggleIf { pos, active });
        Ok(())
    }

    fn call(&mut self) -> Result<()> {
        let pos = self.block()?;
        self.expect(".")?;
        if self.eat("set") {
            self.expect("(")?;
            let block = self.string()?.to_owned();
            self.expect(")")?;
            self.ops.push(Op::Set { pos, block });
        } else {
            self.sequence(&["entity", ".", "onPlaced", "(", ")"])?;
            self.ops.push(Op::OnPlaced { pos });
        }
        self.end()
    }

    fn expand(&mut self, depth: usize) -> Result<()> {
        self.sequence(&["(", "let"])?;
        let name = self.name()?;
        self.expect("=")?;
        let start = self.number()?;
        self.sequence(&[";", name])?;
        let inclusive = self.eat("<=");
        if !inclusive {
            self.expect("<")?;
        }
        let end = self.number()?;
        self.sequence(&[";", name])?;
        if self.token().line != self.input[self.at - 1].line {
            return Err(self.error("same-line increment"));
        }
        self.sequence(&["++", ")", "{"])?;
        let body = self.at;
        let count = i64::from(end) - i64::from(start) + i64::from(inclusive);
        let before = self.ops.len();
        // Parse even an unreachable body so unsupported actions cannot disappear.
        for i in 0..count.max(1) {
            self.at = body;
            self.spend()?;
            let scope = self.vars.len();
            self.vars.push((name, Value::Int((i64::from(start) + i) as i32)));
            self.statements(depth + 1)?;
            self.expect("}")?;
            self.vars.truncate(scope);
        }
        if count <= 0 {
            self.ops.truncate(before);
        }
        Ok(())
    }

    fn spend(&mut self) -> Result<()> {
        self.budget = self.budget.checked_sub(1)
            .ok_or_else(|| self.error("at most 65536 statements and iterations"))?;
        Ok(())
    }

    fn statements(&mut self, depth: usize) -> Result<()> {
        if depth > 32 {
            return Err(self.error("at most 32 nested loops"));
        }
        while !matches!(self.token().text, "" | "}") {
            self.spend()?;
            if self.eat("let") || self.eat("const") {
                self.binding()?;
            } else if self.eat("for") {
                self.expand(depth)?;
            } else if self.eat("if") {
                self.toggle()?;
            } else {
                self.call()?;
            }
        }
        Ok(())
    }
}
