//! Local recipe helpers are source ranges, never generated JS.
use super::{Arrays, Cursor, Error, Output, arrays::Element};
use std::collections::{BTreeMap, HashSet};

#[cfg(test)]
#[path = "helpers/tests.rs"]
mod tests;

pub(super) type Functions = BTreeMap<String, Helper>;

pub(super) struct Helper {
    params: Vec<String>,
    start: usize,
    end: usize,
    pub(super) used: bool,
}

impl Cursor<'_> {
    pub(super) fn helper_definition(&mut self, receiver: &str, arrays: &Arrays, name: &str)
        -> Result<Helper, Error>
    {
        self.expect("(")?;
        let mut params = Vec::new();
        while !self.eat(")")? {
            let param = self.local_name(receiver, arrays)?;
            if param == name || params.contains(&param) || params.len() >= 64 {
                return Err(self.error("invalid recipe helper parameters"));
            }
            params.push(param);
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        self.expect("{")?;
        let start = self.pos;
        // Find the range only. Every body must then parse
        // with actual values and end at exactly this closing brace.
        let mut depth = 1;
        while depth != 0 {
            self.skip()?;
            match self.helper_char()? {
                '{' => depth += 1,
                '}' => depth -= 1,
                quote @ ('"' | '\'' | '`') => loop {
                    let c = self.helper_char()?;
                    if c == quote { break; }
                    if c == '\\' { self.helper_char()?; }
                },
                _ => {}
            }
        }
        Ok(Helper { params, start, end: self.pos, used: false })
    }

    // A local declaration can be a pure "substring before delimiter" helper.
    // Accept only the complete indexOf / -1 / substring contract.
    pub(super) fn prefix_function(&self, helper: &Helper) -> Option<String> {
        let [arg] = helper.params.as_slice() else { return None; };
        let mut c = Cursor::new(&self.source[helper.start..helper.end]);
        if !matches!(c.ident().ok()?.as_str(), "var" | "let" | "const") { return None; }
        let index = c.ident().ok()?;
        if &index == arg { return None; }
        c.parts(&["=", arg, ".", "indexOf", "("]).ok()?;
        let delimiter = c.string().ok()?;
        c.expect(")").ok()?;
        c.statement_end().ok()?;
        c.parts(&["if", "(", &index, "!==", "-1", ")", "{", "return"]).ok()?;
        if c.skip_has_newline().ok()? { return None; }
        c.parts(&[arg, ".", "substring", "(", "0", ",", &index, ")"]).ok()?;
        c.statement_end().ok()?;
        c.parts(&["}", "return"]).ok()?;
        if c.skip_has_newline().ok()? || c.ident().ok()? != *arg { return None; }
        c.statement_end().ok()?;
        c.expect("}").ok()?;
        c.remaining().is_empty().then_some(delimiter)
    }

    pub(super) fn text_operand(&mut self) -> Result<String, Error> {
        let start = self.pos;
        if let Ok(name) = self.ident() {
            if self.prefixes.contains_key(&name) && self.eat("(")? {
                if self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
                    return Err(self.error("shadowed text function"));
                }
                let mut text = self.string_value()?;
                self.expect(")")?;
                let (delimiter, used) = self.prefixes.get_mut(&name).unwrap();
                *used = true;
                if let Some(at) = text.find(delimiter.as_str()) { text.truncate(at); }
                return Ok(text);
            }
        }
        self.pos = start;
        self.string_value()
    }

    pub(super) fn var_binding(&mut self, receiver: &str, arrays: &Arrays) -> Result<String, Error> {
        let name = self.local_name(receiver, arrays)?;
        if self.binding.as_ref().unwrap().contains_key(&name) || self.prefixes.contains_key(&name) {
            return Err(self.error("conflicting local var"));
        }
        self.expect("=")?;
        let mut value = self.static_element(false, 0)?;
        let end = self.pos;
        if self.eat(".")? {
            let Element::Text(text) = value else { return Err(self.error("expected text before split")); };
            self.parts(&["split", "("])?;
            let sep = self.string()?;
            if sep.is_empty() { return Err(self.error("empty split separator")); }
            self.expect(")")?;
            value = Element::Array(text.split(&sep).map(|s| Element::Text(s.to_owned())).collect());
        } else { self.pos = end; }
        self.statement_end()?;
        self.binding.as_mut().unwrap().insert(name.clone(), value);
        Ok(name)
    }

    // Only accept a local counter, a fixed array bound and an unconditional
    // final increment. No statement in this body can mutate the input array.
    pub(super) fn local_while(&mut self, receiver: &str, arrays: &Arrays, out: &mut Output,
        vars: &HashSet<String>) -> Result<(), Error>
    {
        self.expect("(")?;
        let counter = self.ident()?;
        self.expect("<")?;
        let list = self.ident()?;
        self.parts(&[".", "length", ")", "{"])?;
        let scope = self.binding.as_ref().unwrap();
        let (Some(Element::Integer(i)), Some(Element::Array(values))) =
            (scope.get(&counter), scope.get(&list)) else {
            return Err(self.error("expected integer counter and array bound"));
        };
        if !vars.contains(&counter) || *i < 0 || out.index_depth >= 8 {
            return Err(self.error("invalid local while counter or nesting"));
        }
        let range = *i..values.len() as i64;
        if range.is_empty() { return super::function_decls::scan(self, Some('}')); }
        let start = self.pos;
        let mut declared = Vec::new();
        for index in range {
            self.pos = start;
            out.indexed_row(self)?;
            for name in declared.drain(..) { self.binding.as_mut().unwrap().remove(&name); }
            loop {
                self.skip()?;
                let line = self.line();
                let word = self.ident()?;
                if word == counter {
                    if self.skip_has_newline()? { return Err(self.error("newline before increment")); }
                    self.expect("++")?;
                    self.statement_end()?;
                    self.expect("}")?;
                    self.binding.as_mut().unwrap().insert(counter.clone(), Element::Integer(index + 1));
                    break;
                } else if word == "var" {
                    let name = self.local_name(receiver, arrays)?;
                    if self.binding.as_ref().unwrap().contains_key(&name) {
                        return Err(self.error("conflicting while local"));
                    }
                    self.expect("=")?;
                    let value = self.helper_expr()?;
                    self.statement_end()?;
                    self.binding.as_mut().unwrap().insert(name.clone(), value);
                    declared.push(name);
                } else if word == receiver || self.aliases.contains_key(&word) {
                    self.recipe_call(line, &word, arrays, out)?;
                } else {
                    return Err(self.error("expected local declaration, recipe call or counter increment"));
                }
            }
        }
        Ok(())
    }

    fn helper_char(&mut self) -> Result<char, Error> {
        let c = self.remaining().chars().next()
            .ok_or_else(|| self.error("unterminated recipe helper"))?;
        self.pos += c.len_utf8();
        Ok(c)
    }

    pub(super) fn helper_arguments(&mut self) -> Result<Vec<Element>, Error> {
        self.expect("(")?;
        let mut args = Vec::new();
        while !self.eat(")")? {
            if args.len() >= 64 { return Err(self.error("too many recipe helper arguments")); }
            args.push(self.helper_argument()?);
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        Ok(args)
    }

    fn helper_argument(&mut self) -> Result<Element, Error> {
        // Resolve fixed row fields in the caller, before invoke replaces its scope.
        if self.binding.is_some() {
            let start = self.pos;
            if let Ok(name) = self.ident() {
                if self.object_binding(&name) {
                    self.expect(".")?;
                    let key = self.ident()?;
                    return match self.field(&name, &key)? {
                        None => Ok(Element::Undefined),
                        Some(v @ (Element::Text(_) | Element::Integer(_) | Element::Decimal(_)
                            | Element::Bool(_) | Element::Null)) => Ok(v.clone()),
                        _ => Err(self.error("expected a fixed scalar helper argument")),
                    };
                }
            }
            self.pos = start;
        }
        self.static_element(false, 0)
    }

    // p = p || fallback. Only the helper's fresh parameter binding is writable.
    // Parse the skipped operand, but never look up a short-circuited reference.
    fn parameter_default(&mut self, name: &str) -> Result<(), Error> {
        self.expect("=")?;
        if self.ident()? != name {
            return Err(self.error("expected the same parameter before ||"));
        }
        self.expect("||")?;
        let keep = self.binding.as_ref().and_then(|b| b.get(name))
            .ok_or_else(|| self.error("missing helper parameter"))?.truthy();
        self.skip()?;
        let start = self.pos;
        let value = if let Ok(id) = self.ident() {
            match id.as_str() {
                "true" | "false" => Element::Bool(id == "true"),
                "null" => Element::Null,
                _ if super::reserved(&id) => return Err(self.error("invalid default reference")),
                _ if keep => {
                    self.statement_end()?;
                    return Ok(());
                }
                _ => self.copy_member(&id, 0)?,
            }
        } else {
            self.pos = start;
            if !self.remaining().starts_with(['\'', '"', '-'])
                && !self.remaining().starts_with(|c: char| c.is_ascii_digit()) {
                return Err(self.error("expected a scalar parameter default"));
            }
            self.static_element(false, 0)?
        };
        self.statement_end()?;
        if !keep {
            self.binding.as_mut().unwrap().insert(name.to_owned(), value);
        }
        Ok(())
    }
}

impl Helper {
    pub(super) fn invoke(&mut self, cursor: &mut Cursor<'_>, receiver: &str, arrays: &Arrays,
                         args: Vec<Element>, out: &mut Output) -> Result<(), Error> {
        if args.len() != self.params.len() {
            return Err(cursor.error("recipe helper argument count mismatch"));
        }
        let line = cursor.line();
        let resume = cursor.pos;
        let scope = self.params.iter().cloned().zip(args).collect();
        let previous = cursor.binding.replace(scope);
        cursor.pos = self.start;
        let result = (|| {
            let before = out.calls.len();
            let mut vars = HashSet::new();
            let mut conditional = false;
            while !cursor.eat("}")? {
                let statement = cursor.line();
                let name = cursor.ident()?;
                if name == receiver {
                    cursor.recipe_call(statement, receiver, arrays, out)?;
                } else if name == "var" {
                    vars.insert(cursor.var_binding(receiver, arrays)?);
                } else if name == "while" {
                    cursor.local_while(receiver, arrays, out, &vars)?;
                    conditional = true;
                } else if name == "for" {
                    // No local function calls from this loop: avoid recursive
                    // helper expansion while retaining the caller's parameters.
                    cursor.for_of(receiver, arrays, &mut Functions::new(), out)?;
                } else if name == "console" {
                    cursor.console_log(statement, out)?;
                } else if self.params.contains(&name) {
                    cursor.parameter_default(&name)?;
                } else {
                    return Err(cursor.error("expected direct recipe call in helper"));
                }
            }
            if cursor.pos != self.end || (!conditional && out.calls.len() == before) {
                return Err(cursor.error("invalid or empty recipe helper body"));
            }
            Ok(())
        })();
        cursor.binding = previous;
        cursor.pos = resume;
        self.used = true;
        result.map_err(|mut err| {
            err.message = format!("helper called at line {line}: {}", err.message);
            err
        })
    }
}
