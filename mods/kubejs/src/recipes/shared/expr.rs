use super::{Cursor, Element, Error};
use super::super::function_decls;
use Element::*;

#[cfg(test)]
#[path = "expr/tests.rs"]
mod tests;

fn kind(value: &Element) -> &'static str {
    match value {
        Undefined => "undefined",
        Bool(_) => "boolean",
        Integer(_) | Decimal(_) => "number",
        Text(_) => "string",
        Function(_) | Expression(_) => "function",
        _ => "object",
    }
}

fn inherited(key: &str) -> bool {
    key.starts_with("__") || matches!(key, "constructor" | "toString" | "toLocaleString"
        | "hasOwnProperty" | "valueOf" | "isPrototypeOf" | "propertyIsEnumerable")
}

// Same expansion accounting as copy_member, for a value selected by a
// computed key (which need not be a valid identifier).
fn charge(value: &Element, depth: usize, bytes: &mut usize) -> bool {
    *bytes += size_of::<Element>();
    if depth >= 64 || *bytes > 16 * 1024 * 1024 { return false; }
    match value {
        Object(fields) => fields.iter().all(|(k, v)| {
            *bytes += k.len();
            charge(v, depth + 1, bytes)
        }),
        Array(items) => items.iter().all(|v| charge(v, depth + 1, bytes)),
        Text(s) | Decimal(s) | Regex(s) | ItemStack(s) => {
            *bytes += s.len();
            *bytes <= 16 * 1024 * 1024
        }
        _ => true,
    }
}

fn own_keys(fields: &[(String, Element)], depth: usize, bytes: &mut usize) -> Option<Element> {
    *bytes += size_of::<Element>();
    if depth >= 64 || fields.len() > 256 || *bytes > 16 * 1024 * 1024 { return None; }
    let mut keys = Vec::with_capacity(fields.len());
    for (key, _) in fields {
        *bytes += size_of::<Element>() + key.len();
        if depth + 1 >= 64 || *bytes > 16 * 1024 * 1024 { return None; }
        keys.push(key);
    }
    // Only canonical indices below 2^32-1 precede insertion-ordered names.
    keys.sort_by_key(|key| {
        if key.len() > 1 && key.starts_with('0') || key.starts_with('+') { return u32::MAX; }
        key.parse::<u32>().unwrap_or(u32::MAX)
    });
    Some(Array(keys.into_iter().map(|k| Text(k.clone())).collect()))
}

fn number(value: &Element) -> Option<f64> {
    match value {
        Integer(n) => Some(*n as f64),
        Decimal(n) => n.parse().ok(),
        _ => None,
    }
}

fn add(left: Element, right: Element) -> Option<Element> {
    fn render(value: Element) -> Option<String> {
        match value {
            Text(s) => Some(s),
            Integer(i) => Some(i.to_string()),
            Decimal(_) => {
                let n = number(&value)?;
                if !n.is_finite() { return None; }
                Some(if n == 0.0 { "0".into() }
                    else if n.abs() >= 1e21 { format!("{n:e}").replace('e', "e+") }
                    else if n.abs() < 1e-6 { format!("{n:e}") }
                    else { n.to_string() })
            }
            _ => None,
        }
    }
    if matches!(left, Text(_)) || matches!(right, Text(_)) {
        let mut text = render(left)?;
        text.push_str(&render(right)?);
        return (text.len() <= 1024).then_some(Text(text));
    }
    let sum = number(&left)? + number(&right)?;
    if !sum.is_finite() { return None; }
    if sum.fract() == 0.0 && sum.abs() < (1_u64 << 53) as f64 {
        Some(Integer(sum as i64))
    } else {
        Some(Decimal(sum.to_string()))
    }
}

// Recipe ID filters don't support /i or captures. Match only the anchored
// digit-prefix forms, retaining both the whole match and the original digits.
const CAPTURE: &str = r"/^\s*(\d+)\s*x\s+/i";
const PREFIX: &str = r"/^\s*\d+\s*x\s+/i";

fn digit_prefix(input: &str) -> Option<(&str, &str)> {
    let space = |c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}');
    let start = input.trim_start_matches(space);
    let n = start.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 { return None; }
    let after = start[n..].trim_start_matches(space).strip_prefix(['x', 'X'])?;
    let rest = after.trim_start_matches(space);
    if rest.len() == after.len() { return None; }
    Some((&input[..input.len() - rest.len()], &start[..n]))
}

fn equal(a: &Element, b: &Element, loose: bool) -> Option<bool> {
    Some(match (a, b) {
        (Null | Undefined, Null | Undefined) => loose || kind(a) == kind(b),
        (Null | Undefined, _) | (_, Null | Undefined) => false,
        (Bool(x), Bool(y)) => x == y,
        (Text(x), Text(y)) => x == y,
        (Integer(_) | Decimal(_), Integer(_) | Decimal(_)) => number(a)? == number(b)?,
        _ if !loose && kind(a) != kind(b) => false,
        _ => return None, // No implicit conversion or object identity in Element.
    })
}

impl Cursor<'_> {
    pub(in crate::recipes::event) fn helper_expr(&mut self) -> Result<Element, Error> {
        self.helper_value(0, true, 0)
    }

    // Inactive operands follow the same grammar without resolving names or invoking helpers.
    pub(super) fn helper_value(&mut self, min: u8, active: bool, depth: usize) -> Result<Element, Error> {
        if depth >= 64 { return Err(self.error("helper expression nesting limit exceeded")); }
        let mut left = if active && min <= 4 && let Some(value) = self.helper_text_comparison(depth)? {
            value
        } else {
            self.helper_atom(active, depth + 1)?
        };
        loop {
            let end = self.pos;
            self.skip()?;
            let op = ["===", "!==", "==", "!=", ">=", "<=", ">", "<", "&&", "||", "?", "+", "*"]
                .into_iter().find(|op| self.remaining().starts_with(op));
            let prec = match op {
                Some("?") => 1,
                Some("||") => 2,
                Some("&&") => 3,
                Some("===" | "!==" | "==" | "!=") => 4,
                Some("+") if self.remaining().starts_with("++") || self.remaining().starts_with("+=") => 0,
                Some("+") => 6,
                Some("*") if self.remaining().starts_with("**") || self.remaining().starts_with("*=") => 0,
                Some("*") => 7,
                Some(_) => 5,
                None => 0,
            };
            if prec == 0 || prec < min {
                self.pos = end;
                return Ok(left);
            }
            let op = op.unwrap();
            self.pos += op.len();
            if op == "?" {
                let yes = active && left.truthy();
                let first = self.helper_value(0, yes, depth + 1)?;
                self.expect(":")?;
                let second = self.helper_value(0, active && !yes, depth + 1)?;
                return Ok(if yes { first } else { second });
            }
            let take = active && match op {
                "&&" => left.truthy(),
                "||" => !left.truthy(),
                _ => true,
            };
            let right = self.helper_value(prec + 1, take, depth + 1)?;
            if !take { continue; }
            left = match op {
                "&&" | "||" => right,
                "+" => add(left, right).ok_or_else(|| self.error("unsupported helper addition"))?,
                "*" => {
                    let (Integer(a), Integer(b)) = (left, right) else {
                        return Err(self.error("expected integer helper operands"));
                    };
                    Integer(a.checked_mul(b).filter(|v| v.unsigned_abs() < (1_u64 << 53))
                        .ok_or_else(|| self.error("unsafe helper product"))?)
                }
                ">" | "<" | ">=" | "<=" => {
                    let (Some(a), Some(b)) = (number(&left), number(&right)) else {
                        return Err(self.error("expected numeric helper comparison"));
                    };
                    Bool(match op { ">" => a > b, "<" => a < b, ">=" => a >= b, _ => a <= b })
                }
                _ => Bool(equal(&left, &right, op.len() == 2)
                    .ok_or_else(|| self.error("unsupported helper equality"))? != op.starts_with('!')),
            };
        }
    }

    // A character returned by charAt is often tested more than once. Pure
    // calls cannot rebind the caller's name while evaluating the right side.
    fn helper_text_comparison(&mut self, depth: usize) -> Result<Option<Element>, Error> {
        let start = self.pos;
        if let Some(name) = self.helper_bare_name()? && matches!(self.helper_ref(&name), Some(Text(_))) {
            let negate = self.eat("!==")?;
            if negate || self.eat("===")? {
                let right = self.helper_value(5, true, depth + 1)?;
                let same = matches!((self.helper_ref(&name), right), (Some(Text(a)), Text(b)) if a == &b);
                return Ok(Some(Bool(same != negate)));
            }
        }
        self.pos = start;
        Ok(None)
    }

    fn helper_atom(&mut self, active: bool, depth: usize) -> Result<Element, Error> {
        self.skip()?;
        let mut value = if self.eat("!")? {
            let operand = self.helper_value(8, active, depth)?;
            return Ok(Bool(!operand.truthy()));
        } else if self.eat("(")? {
            let inner = self.helper_value(0, active, depth)?;
            self.expect(")")?;
            inner
        } else if self.eat("[")? {
            Array(self.helper_args("]", active, depth, 256)?)
        } else if self.eat("{")? {
            self.helper_object(active, depth)?
        } else if self.remaining().starts_with('/') {
            let pattern = [CAPTURE, PREFIX].into_iter().find(|p| self.remaining().starts_with(p))
                .ok_or_else(|| self.error("unsupported helper regex"))?;
            self.pos += pattern.len();
            if self.remaining().starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')) {
                return Err(self.error("unsupported helper regex flags"));
            }
            Regex(pattern.into())
        } else if self.remaining().starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '$')) {
            let name = self.ident()?;
            if name == "typeof" {
                if active {
                    let start = self.pos;
                    if let Some(id) = self.helper_bare_name()? {
                        if let Some(value) = self.helper_ref(&id) {
                            return Ok(Text(kind(value).into()));
                        }
                        match id.as_str() {
                            "true" | "false" | "null" | "typeof" => {}
                            "Object" | "Array" | "String" | "parseInt" => return Ok(Text("function".into())),
                            _ => return Ok(Text("undefined".into())),
                        }
                    }
                    self.pos = start;
                }
                let operand = self.helper_value(8, active, depth)?;
                return Ok(Text(kind(&operand).into()));
            }
            let local = active && self.binding.as_ref().is_some_and(|b| b.contains_key(&name));
            let bound = active && (local || self.globals.contains_key(&name));
            match name.as_str() {
                "true" => Bool(true),
                "false" => Bool(false),
                "null" => Null,
                "undefined" if !bound => Undefined,
                "Object" if active && !bound => {
                    self.parts(&[".", "keys", "("])?;
                    self.helper_keys(depth)?
                }
                "String" if active && !bound => {
                    self.expect("(")?;
                    let mut args = self.helper_args(")", true, depth, 1)?;
                    match args.pop() {
                        Some(text @ Text(_)) => text,
                        Some(Integer(i)) => Text(i.to_string()),
                        _ => return Err(self.error("expected text or integer in String")),
                    }
                }
                "parseInt" if active && !bound => {
                    self.expect("(")?;
                    let args = self.helper_args(")", true, depth, 1)?;
                    let [Text(digits)] = args.as_slice() else {
                        return Err(self.error("expected decimal digits in parseInt"));
                    };
                    let n = digits.parse::<i64>().ok()
                        .filter(|n| *n < (1_i64 << 53) && digits.bytes().all(|b| b.is_ascii_digit()))
                        .ok_or_else(|| self.error("expected safe decimal digits in parseInt"))?;
                    Integer(n)
                }
                "Fluid" if active && !bound => {
                    self.used_global_fluid = true;
                    self.parts(&[".", "of", "("])?;
                    let args = self.helper_args(")", true, depth, 2)?;
                    let Ok([id, amount]) = <[Element; 2]>::try_from(args) else {
                        return Err(self.error("expected Fluid.of(id, amount)"));
                    };
                    // Match fluid_stack's concrete stack schema without treating it as an item.
                    if !matches!(&id, Text(s) if super::super::resource_id(s)) {
                        return Err(self.error("expected a plain fluid resource id"));
                    }
                    if !matches!(amount, Integer(n) if n > 0 && i32::try_from(n).is_ok()) {
                        return Err(self.error("invalid Fluid.of amount"));
                    }
                    Object(vec![("id".into(), id), ("amount".into(), amount)])
                }
                "Array" | "Item" if active && !bound => {
                    let array = name == "Array";
                    self.parts(&[".", if array { "isArray" } else { "of" }, "("])?;
                    let start = self.pos;
                    if array && depth < 64 && let Some(id) = self.helper_bare_name()?
                        && self.eat(")")? && let Some(arg) = self.helper_ref(&id) {
                        Bool(matches!(arg, Array(_)))
                    } else {
                        self.pos = start;
                        let args = self.helper_args(")", active, depth, 3)?;
                        if !array { self.helper_item(args)? }
                        else if let [arg] = args.as_slice() { Bool(matches!(arg, Array(_))) }
                        else { return Err(self.error("expected one Array.isArray argument")); }
                    }
                }
                _ if !active => Undefined,
                _ if !local && self.shared_function(&name).is_some() => {
                    let end = self.pos;
                    if self.eat("(")? {
                        let args = self.helper_args(")", true, depth, 256)?;
                        self.pure_call(&name, args, depth)?
                    } else {
                        self.pos = end;
                        self.helper_binding(&name, depth)?
                    }
                }
                _ => self.helper_binding(&name, depth)?,
            }
        } else if !active && self.remaining().starts_with('`') {
            self.skip_helper_template()?;
            Undefined
        } else if self.remaining().starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            // The literal reader only accepts data delimiters. Retry at the
            // operator boundary it found, keeping its numeric validation.
            let start = self.pos;
            match self.static_element(false, depth) {
                Err(_) if self.pos > start && self.remaining().starts_with(['+', '*', ':', '?', '<', '>', '=', '!', '&', '|']) => {
                    let source = self.source;
                    self.source = &source[..self.pos];
                    self.pos = start;
                    let result = self.static_element(false, depth);
                    self.source = source;
                    result?
                }
                result => result?,
            }
        } else {
            self.static_element(false, depth)?
        };
        loop {
            let end = self.pos;
            if self.eat("[")? {
                let index = self.helper_value(0, active, depth)?;
                self.expect("]")?;
                if active {
                    value = match (value, index) {
                        (Array(items), Integer(i)) => items.into_iter().nth(i as usize).unwrap_or(Undefined),
                        (Object(fields), Text(key)) => self.helper_field(fields, &key)?,
                        _ => return Err(self.error("expected array index or object string key")),
                    };
                }
            } else if self.eat(".")? {
                let key = self.ident()?;
                // A skipped method uses the same call scanner as a bare function.
                if !active { continue; }
                let after_key = self.pos;
                if self.eat("(")? {
                    let args = self.helper_args(")", active, depth, 256)?;
                    value = match (value, key.as_str(), args.as_slice()) {
                        (Object(fields), "hasOwnProperty", [Text(k)]) => self.helper_has(&fields, k)?,
                        (Regex(pattern), "exec", [Text(input)]) if pattern == CAPTURE => {
                            match digit_prefix(input) {
                                Some((whole, digits)) => Array(vec![Text(whole.into()), Text(digits.into())]),
                                None => Null,
                            }
                        }
                        (Regex(pattern), "test", [Text(input)]) if pattern == PREFIX =>
                            Bool(digit_prefix(input).is_some()),
                        (Text(s), "indexOf", [Text(needle)]) => Integer(s.find(needle)
                            .map_or(-1, |i| s[..i].encode_utf16().count() as i64)),
                        (Text(s), "includes", [Text(needle)]) => Bool(s.contains(needle)),
                        (Text(s), "toLowerCase", []) => Text(s.to_lowercase()),
                        (Text(s), "charAt", [Integer(i)]) => self.helper_char_at(&s, *i)?,
                        (Array(mut items), "slice", bounds) if bounds.len() <= 2 => {
                            let len = items.len() as i64;
                            let bound = |arg: Option<&Element>, default| match arg {
                                None | Some(Undefined) => Ok(default),
                                Some(Integer(i)) => Ok(if *i < 0 { (len + i).max(0) } else { (*i).min(len) }),
                                _ => Err(self.error("expected integer slice bound")),
                            };
                            let start = bound(bounds.first(), 0)? as usize;
                            let end = bound(bounds.get(1), len)? as usize;
                            items.truncate(end);
                            items.drain(..start.min(items.len()));
                            Array(items)
                        }
                        (Array(mut items), "concat", _) => {
                            // Operands are already owned and charged. Flatten only one level.
                            for arg in args {
                                match arg {
                                    Array(values) => items.extend(values),
                                    value => items.push(value),
                                }
                                if items.len() > 4096 { return Err(self.error("recipe array limit exceeded")); }
                            }
                            Array(items)
                        }
                        (Array(items), "indexOf", [needle]) => {
                            let mut found = -1;
                            for (i, item) in items.iter().enumerate() {
                                if equal(item, needle, false).ok_or_else(|| self.error("unsupported indexOf identity"))? {
                                    found = i as i64;
                                    break;
                                }
                            }
                            Integer(found)
                        }
                        _ => return Err(self.error(format!("unsupported helper method {key}"))),
                    };
                    continue;
                }
                self.pos = after_key;
                value = match value {
                    Object(fields) => self.helper_field(fields, &key)?,
                    Array(items) if key == "length" => Integer(items.len() as i64),
                    Text(s) if key == "length" => Integer(s.encode_utf16().count() as i64),
                    Text(_) if matches!(key.as_str(), "slot" | "amount" | "count") => Undefined,
                    _ => return Err(self.error(format!("unsupported helper field {key}"))),
                };
            } else if self.eat("(")? {
                if active { return Err(self.error("unsupported helper call")); }
                function_decls::scan(self, Some(')'))?;
            } else {
                self.pos = end;
                return Ok(value);
            }
        }
    }

    fn helper_ref(&self, name: &str) -> Option<&Element> {
        self.binding.as_ref().and_then(|b| b.get(name)).or_else(|| self.globals.get(name))
    }

    fn helper_bare_name(&mut self) -> Result<Option<String>, Error> {
        let start = self.pos;
        self.skip()?;
        if self.remaining().starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '$')) {
            let id = self.ident()?;
            let end = self.pos;
            self.skip()?;
            if !self.remaining().starts_with(['.', '[', '(']) {
                self.pos = end;
                return Ok(Some(id));
            }
        }
        self.pos = start;
        Ok(None)
    }

    fn helper_keys(&mut self, depth: usize) -> Result<Element, Error> {
        let start = self.pos;
        let mut bytes = self.copied_bytes;
        let keys = if let Some(name) = self.helper_bare_name()? && self.eat(")")? {
            let Some(Object(fields)) = self.helper_ref(&name) else {
                return Err(self.error("expected object in Object.keys"));
            };
            own_keys(fields, depth, &mut bytes)
        } else {
            self.pos = start;
            let Object(fields) = self.helper_value(0, true, depth)? else {
                return Err(self.error("expected object in Object.keys"));
            };
            self.expect(")")?;
            bytes = self.copied_bytes;
            own_keys(&fields, depth, &mut bytes)
        };
        let keys = keys.ok_or_else(|| self.error("helper key expansion limit exceeded"))?;
        self.copied_bytes = bytes;
        Ok(keys)
    }

    fn helper_field(&self, fields: Vec<(String, Element)>, key: &str) -> Result<Element, Error> {
        match fields.into_iter().find(|(k, _)| k == key) {
            Some((_, value)) => Ok(value),
            None if inherited(key) => Err(self.error("unsupported inherited property")),
            None => Ok(Undefined),
        }
    }

    fn helper_has(&self, fields: &[(String, Element)], key: &str) -> Result<Element, Error> {
        if fields.iter().any(|(k, _)| k == "hasOwnProperty") {
            return Err(self.error("shadowed hasOwnProperty"));
        }
        Ok(Bool(fields.iter().any(|(k, _)| k == key)))
    }

    fn helper_char_at(&self, text: &str, index: i64) -> Result<Element, Error> {
        // JS returns a single UTF-16 unit. Rust strings cannot store a lone surrogate.
        match usize::try_from(index).ok().and_then(|i| text.encode_utf16().nth(i)) {
            None => Ok(Text(String::new())),
            Some(unit) => char::from_u32(unit as u32).map(|c| Text(c.to_string()))
                .ok_or_else(|| self.error("unsupported charAt surrogate")),
        }
    }

    fn helper_index(&mut self, depth: usize, close: &str) -> Result<i64, Error> {
        if depth >= 64 { return Err(self.error("helper expression nesting limit exceeded")); }
        // A loop counter can be read in place without materializing an Element.
        let start = self.pos;
        if let Some(id) = self.helper_bare_name()? && self.eat(close)?
            && let Some(Integer(i)) = self.helper_ref(&id) {
            return Ok(*i);
        }
        self.pos = start;
        let Integer(i) = self.helper_value(0, true, depth)? else {
            return Err(self.error("expected integer helper index"));
        };
        if close == ")" { self.eat(",")?; }
        self.expect(close)?;
        Ok(i)
    }

    fn helper_selected(&self, name: &str, indices: &[i64]) -> Option<&Element> {
        let mut value = self.helper_ref(name)?;
        for &i in indices {
            let Array(items) = value else { return None };
            value = items.get(usize::try_from(i).ok()?)?;
        }
        Some(value)
    }

    fn helper_sequence(&mut self, name: &str, depth: usize) -> Result<Element, Error> {
        // Evaluate subscripts once, borrowing the path again after each mutable
        // cursor operation. Only an escaping result needs a charged clone.
        let mut indices = Vec::new();
        loop {
            let end = self.pos;
            if matches!(self.helper_selected(name, &indices), Some(Array(_))) && self.eat("[")? {
                if indices.len() >= 64 { return Err(self.error("helper index nesting limit exceeded")); }
                indices.push(self.helper_index(depth, "]")?);
                continue;
            }
            if self.eat(".")? {
                let key = self.ident()?;
                match (self.helper_selected(name, &indices), key.as_str()) {
                    (Some(Array(items)), "length") => return Ok(Integer(items.len() as i64)),
                    (Some(Text(s)), "length") => return Ok(Integer(s.encode_utf16().count() as i64)),
                    (Some(Text(_)), "charAt") => {
                        self.expect("(")?;
                        let i = self.helper_index(depth, ")")?;
                        let Some(Text(s)) = self.helper_selected(name, &indices) else { unreachable!() };
                        return self.helper_char_at(s, i);
                    }
                    _ => {}
                }
            }
            self.pos = end;
            let Some(value) = self.helper_selected(name, &indices) else { return Ok(Undefined) };
            let mut bytes = self.copied_bytes;
            if !charge(value, depth, &mut bytes) {
                return Err(self.error("global literal expansion limit exceeded"));
            }
            let result = value.clone();
            self.copied_bytes = bytes;
            return Ok(result);
        }
    }

    fn helper_binding(&mut self, name: &str, depth: usize) -> Result<Element, Error> {
        let start = self.pos;
        if matches!(self.helper_ref(name), Some(Array(_) | Text(_))) {
            return self.helper_sequence(name, depth);
        }
        if matches!(self.helper_ref(name), Some(Object(_))) {
            let key = if self.eat("[")? {
                let Text(key) = self.helper_value(0, true, depth)? else {
                    return Err(self.error("expected object string key"));
                };
                self.expect("]")?;
                Some(key)
            } else if self.eat(".")? {
                let key = self.ident()?;
                let end = self.pos;
                if key == "hasOwnProperty" && self.eat("(")? {
                    let args = self.helper_args(")", true, depth, 1)?;
                    let [Text(k)] = args.as_slice() else {
                        return Err(self.error("expected string in hasOwnProperty"));
                    };
                    let Some(Object(fields)) = self.helper_ref(name) else { unreachable!() };
                    return self.helper_has(fields, k);
                }
                self.pos = end;
                Some(key)
            } else { None };
            if let Some(key) = key {
                let Some(Object(fields)) = self.helper_ref(name) else { unreachable!() };
                let Some((_, value)) = fields.iter().find(|(k, _)| k == &key) else {
                    if inherited(&key) { return Err(self.error("unsupported inherited property")); }
                    return Ok(Undefined);
                };
                let mut bytes = self.copied_bytes;
                if !charge(value, depth, &mut bytes) {
                    return Err(self.error("global literal expansion limit exceeded"));
                }
                let result = value.clone();
                self.copied_bytes = bytes;
                return Ok(result);
            }
            self.pos = start;
        }
        let source = self.source;
        self.source = &source[..start];
        let result = self.copy_member(name, depth);
        self.source = source;
        result
    }

    fn helper_args(&mut self, close: &str, active: bool, depth: usize, limit: usize) -> Result<Vec<Element>, Error> {
        let mut values = Vec::new();
        while !self.eat(close)? {
            if values.len() >= limit { return Err(self.error("helper argument limit exceeded")); }
            values.push(self.helper_value(0, active, depth)?);
            if !self.eat(",")? {
                self.expect(close)?;
                break;
            }
        }
        Ok(values)
    }

    fn helper_object(&mut self, active: bool, depth: usize) -> Result<Element, Error> {
        let mut fields = Vec::new();
        while !self.eat("}")? {
            let key = if self.remaining().starts_with(['"', '\'']) { self.string()? } else { self.ident()? };
            if active && (fields.len() >= 256 || key == "__proto__" || fields.iter().any(|(k, _)| k == &key)) {
                return Err(self.error("unsupported or duplicate object field"));
            }
            self.expect(":")?;
            let value = self.helper_value(0, active, depth)?;
            if active { fields.push((key, value)); }
            if !self.eat(",")? { self.expect("}")?; break; }
        }
        Ok(Object(fields))
    }

    fn skip_helper_template(&mut self) -> Result<(), Error> {
        self.expect("`")?;
        while let Some(c) = self.remaining().chars().next() {
            self.pos += c.len_utf8();
            if c == '`' { return Ok(()); }
            if c == '\\' {
                self.pos += self.remaining().chars().next().ok_or_else(|| self.error("expected escape"))?.len_utf8();
            }
        }
        Err(self.error("unterminated helper template"))
    }

    fn helper_item(&self, args: Vec<Element>) -> Result<Element, Error> {
        // Reuse Item.of overload checks. Keep bound stacks as references so
        // component changes on borrowed stacks remain unsupported.
        let mut call = String::from("Item.of(");
        let mut bindings = std::collections::HashMap::new();
        for (i, arg) in args.into_iter().enumerate() {
            if i != 0 { call.push(','); }
            if matches!(arg, Object(_)) {
                arg.write(&mut call, false).map_err(|msg| self.error(msg))?;
            } else {
                let name = format!("arg{i}");
                call.push_str(&name);
                bindings.insert(name, arg);
            }
        }
        call.push(')');
        let mut item = Cursor::new(&call);
        item.binding = Some(bindings);
        item.result_stack().map(ItemStack).map_err(|err| self.error(err.message))
    }
}
