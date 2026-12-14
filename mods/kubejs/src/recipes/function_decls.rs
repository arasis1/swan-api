//! Index the declaration prefix only. The consuming parser validates each body.
use super::{Cursor, Error};

#[derive(Debug)]
pub(super) struct Decl<'a> {
    pub(super) name: &'a str,
    pub(super) function: std::sync::Arc<super::listeners::Function>,
    pub(super) start: usize,
    pub(super) end: usize,
}

pub(super) fn collect(source: &str) -> Result<Vec<Decl<'_>>, Error> {
    let mut c = Cursor::new(source);
    let mut declarations = Vec::new();
    loop {
        if c.eat(";")? {
            continue;
        }
        let start = c.pos;
        let keyword = c.remaining().split(|ch: char| !word(ch)).next().unwrap_or("");
        match keyword {
            "const" | "let" => {
                c.pos += keyword.len();
                scan(&mut c, None)?;
            }
            "for" => {
                c.pos += keyword.len();
                c.expect("(")?;
                scan(&mut c, Some(')'))?;
                c.expect("{")?;
                scan(&mut c, Some('}'))?;
            }
            "function" => {
                c.pos += keyword.len();
                let name = identifier(&mut c)?;
                let function = std::sync::Arc::new(c.function_expression()?);
                declarations.push(Decl { name, function, start, end: c.pos });
            }
            _ => break,
        }
    }
    Ok(declarations)
}

fn identifier<'a>(c: &mut Cursor<'a>) -> Result<&'a str, Error> {
    c.skip()?;
    let start = c.pos;
    c.ident()?;
    Ok(&c.source[start..c.pos])
}

fn word(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$')
}

const NEWLINES: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

fn take(c: &mut Cursor<'_>) -> Result<char, Error> {
    let ch = c.remaining().chars().next().ok_or_else(|| c.error("unterminated declaration"))?;
    c.pos += ch.len_utf8();
    Ok(ch)
}

// None scans a declaration, stopping at a semicolon or a possible ASI boundary.
pub(super) fn scan(c: &mut Cursor<'_>, close: Option<char>) -> Result<(), Error> {
    let mut stack: Vec<char> = close.into_iter().collect();
    let mut operand = true;
    loop {
        let before = c.pos;
        c.skip()?;
        if stack.is_empty() && (c.remaining().is_empty() || c.remaining().starts_with(';')
            || (!operand && c.source[before..c.pos].contains(NEWLINES)
                && !c.remaining().starts_with(['.', '(', '[', ',', '?', '+', '-', '/', '*'])))
        {
            return Ok(());
        }
        let start = c.pos;
        let ch = take(c)?;
        operand = match ch {
            '(' | '[' | '{' => {
                stack.push(match ch { '(' => ')', '[' => ']', _ => '}' });
                true
            }
            ')' | ']' | '}' => {
                if stack.pop() != Some(ch) {
                    return Err(c.error("mismatched declaration delimiter"));
                }
                if stack.last() == Some(&'`') {
                    stack.pop();
                    if quoted(c, '`')? {
                        stack.extend(['`', '}']);
                        operand = true;
                        continue;
                    }
                }
                if stack.is_empty() && close.is_some() {
                    return Ok(());
                }
                false
            }
            '"' | '\'' | '`' | '/' if ch != '/' || operand => {
                let interpolation = quoted(c, ch)?;
                if interpolation {
                    stack.extend(['`', '}']);
                }
                interpolation
            }
            ch if word(ch) => {
                let rest = c.remaining();
                c.pos += rest.find(|v| !word(v)).unwrap_or(rest.len());
                matches!(&c.source[start..c.pos], "return" | "throw" | "case" | "typeof"
                    | "void" | "delete" | "in" | "instanceof" | "new")
            }
            '+' | '-' if c.remaining().starts_with(ch) => {
                c.pos += 1;
                operand
            }
            _ => true,
        };
    }
}

// Return true at a template interpolation, resuming the literal after its closing brace.
fn quoted(c: &mut Cursor<'_>, quote: char) -> Result<bool, Error> {
    let mut class = false;
    loop {
        let ch = take(c)?;
        if ch == '\\' {
            if take(c)? == '\r' && c.remaining().starts_with('\n') {
                c.pos += 1;
            }
        } else if ch == quote && !class {
            return Ok(false);
        } else if quote == '`' && ch == '$' && c.remaining().starts_with('{') {
            c.pos += 1;
            return Ok(true);
        } else if quote == '/' && matches!(ch, '[' | ']') {
            class = ch == '[';
        } else if quote != '`' && NEWLINES.contains(&ch) {
            return Err(c.error("unterminated declaration literal"));
        }
    }
}
