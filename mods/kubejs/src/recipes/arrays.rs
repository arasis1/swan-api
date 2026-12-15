use super::{Cursor, Error, literal::quoted};
use std::collections::HashMap;

pub(super) type Arrays = HashMap<String, Vec<Element>>;
pub(super) type Bindings = HashMap<String, Element>;

#[derive(Clone)]
pub(super) enum Element {
    Native(std::sync::Arc<crate::bindings::NativeClass>, Option<String>),
    Text(String),
    ItemStack(String),
    Undefined,
    Integer(i64),
    Decimal(String),
    Bool(bool),
    Null,
    Regex(String),
    Function(std::sync::Arc<[crate::level_calls::Op]>),
    Expression(std::sync::Arc<super::listeners::Function>),
    Array(Vec<Element>),
    Object(Vec<(String, Element)>),
}

impl Element {
    pub(super) fn truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null | Self::Bool(false) | Self::Integer(0) => false,
            Self::Decimal(n) => n.parse::<f64>().is_ok_and(|v| v != 0.0 && !v.is_nan()),
            Self::Text(s) => !s.is_empty(),
            _ => true,
        }
    }

    pub(super) fn write(&self, out: &mut String, filter: bool) -> Result<(), &'static str> {
        match self {
            Self::Text(s) => quoted(out, s),
            Self::Native(..) => return Err("native handle is not a recipe literal"),
            Self::ItemStack(json) => out.push_str(json),
            Self::Undefined => return Err("missing tuple field requires an explicit fallback"),
            Self::Integer(n) => out.push_str(&n.to_string()),
            Self::Decimal(n) => out.push_str(n),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Null => out.push_str("null"),
            Self::Function(_) => return Err("level callback is not a recipe literal"),
            Self::Expression(_) => return Err("function expression is not a recipe literal"),
            Self::Regex(s) if filter => quoted(out, s),
            Self::Regex(_) => return Err("regex is not a recipe literal"),
            Self::Object(fields) => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i != 0 { out.push(','); }
                    quoted(out, key);
                    out.push(':');
                    value.write(out, filter)?;
                }
                out.push('}');
            }
            Self::Array(row) => {
                out.push('[');
                for (i, item) in row.iter().enumerate() {
                    if i != 0 { out.push(','); }
                    item.write(out, filter)?;
                }
                out.push(']');
            }
        }
        Ok(())
    }
}

pub(super) enum Parameters {
    Single(String),
    Tuple(Vec<String>),
}

impl Parameters {
    pub(super) fn bind(&self, element: &Element) -> Result<Bindings, &'static str> {
        match self {
            Self::Single(name) => Ok(HashMap::from([(name.clone(), element.clone())])),
            Self::Tuple(names) => {
                let Element::Array(row) = element else {
                    return Err("destructuring requires a fixed array row");
                };
                if row.len() < names.len() {
                    return Err("missing destructured value would be undefined");
                }
                // JS ignores trailing elements not selected by the pattern.
                Ok(names.iter().cloned().zip(row.iter().cloned()).collect())
            }
        }
    }
}

impl Cursor<'_> {
    pub(super) fn array_elements(&mut self, filters: bool, depth: usize) -> Result<Vec<Element>, Error> {
        if depth >= 64 {
            return Err(self.error("recipe array nesting limit exceeded"));
        }
        self.expect("[")?;
        let mut values = Vec::new();
        let limit = if filters { 4096 } else { 256 };
        while !self.eat("]")? {
            if values.len() >= limit {
                return Err(self.error("recipe array limit exceeded"));
            }
            values.push(self.static_element(filters, depth)?);
            if !self.eat(",")? {
                self.expect("]")?;
                break;
            }
        }
        Ok(values)
    }

    pub(super) fn static_element(&mut self, filters: bool, depth: usize) -> Result<Element, Error> {
        self.skip()?;
        let value = match self.remaining().as_bytes().first() {
            Some(b'{') => {
                if depth >= 63 { return Err(self.error("object nesting limit exceeded")); }
                self.expect("{")?;
                let mut fields = Vec::new();
                while !self.eat("}")? {
                    let key = if self.remaining().starts_with(['"', '\'']) {
                        self.string()?
                    } else {
                        self.ident()?
                    };
                    if fields.len() >= 256 || key == "__proto__" || fields.iter().any(|(k, _)| k == &key) {
                        return Err(self.error("unsupported or duplicate object field"));
                    }
                    self.expect(":")?;
                    fields.push((key, self.static_element(false, depth + 1)?));
                    if !self.eat(",")? {
                        self.expect("}")?;
                        break;
                    }
                }
                Element::Object(fields)
            }
            Some(b'[') => Element::Array(self.array_elements(filters, depth + 1)?),
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$') => match self.ident()?.as_str() {
                "true" => Element::Bool(true),
                "false" => Element::Bool(false),
                "null" => Element::Null,
                "Math" if !self.binding.as_ref().is_some_and(|b| b.contains_key("Math"))
                    && !self.globals.contains_key("Math") => {
                    self.pos -= "Math".len();
                    Element::Integer(self.integer()?)
                }
                name if matches!(self.globals.get(name), Some(Element::Expression(_)))
                    && self.remaining().trim_start().starts_with('(') => self.lookup_call(name, depth)?,
                name if matches!(self.binding.as_ref().and_then(|b| b.get(name)), Some(Element::Array(_))) =>
                    self.indexed_default(name, depth)?,
                name if self.remaining().trim_start().starts_with("!==") => {
                    let value = self.copy_member(name, depth)?;
                    self.parts(&["!==", "undefined", "?"])?;
                    if self.ident()? != name { return Err(self.error("expected the guarded value")); }
                    self.expect(":")?;
                    if depth >= 63 { return Err(self.error("nested field default limit exceeded")); }
                    let default = self.static_element(false, depth + 1)?;
                    if matches!(value, Element::Undefined) { default } else { value }
                }
                name => self.copy_member(name, depth)?,
            },
            Some(b'0') if self.remaining().starts_with("0x") || self.remaining().starts_with("0X") => {
                self.pos += 2;
                let digits = self.remaining().bytes().take_while(u8::is_ascii_hexdigit).count();
                let n = i64::from_str_radix(&self.remaining()[..digits], 16).ok()
                    .filter(|n| *n < (1_i64 << 53)).ok_or_else(|| self.error("invalid hexadecimal integer"))?;
                self.pos += digits;
                Element::Integer(n)
            }
            Some(b'-' | b'0'..=b'9') => {
                let token = self.number()?;
                if token.contains(['.', 'e', 'E']) {
                    return Ok(Element::Decimal(token));
                }
                let n = token.parse::<i64>().ok()
                    .filter(|n| n.unsigned_abs() <= (1_u64 << 53) - 1)
                    .ok_or_else(|| self.error("expected a JavaScript safe integer"))?;
                Element::Integer(n)
            }
            Some(b'/') if filters => Element::Regex(self.filter_regex()?),
            Some(b'"' | b'\'' | b'`') => Element::Text(self.string()?),
            _ => return Err(self.error("expected a fixed recipe literal")),
        };
        if matches!(&value, Element::Text(s) | Element::Regex(s) if s.len() > 1024) {
            return Err(self.error("recipe array value limit exceeded"));
        }
        Ok(value)
    }

    pub(super) fn array_parameters(&mut self, receiver: &str, arrays: &Arrays) -> Result<Parameters, Error> {
        let start = self.pos;
        if !self.eat("(")? || !self.eat("[")? {
            self.pos = start;
            let name = self.callback_receiver()?;
            if name == receiver || arrays.contains_key(&name) || self.aliases.contains_key(&name)
                || matches!(name.as_str(), "ServerEvents" | "arguments") {
                return Err(self.error("conflicting forEach binding"));
            }
            return Ok(Parameters::Single(name));
        }
        let mut names = Vec::new();
        loop {
            let name = self.binding_name(receiver, arrays, true)?;
            if names.contains(&name) {
                return Err(self.error(format!("duplicate destructured name {name}")));
            }
            names.push(name);
            if self.eat("]")? { break; }
            self.expect(",")?;
            if self.eat("]")? { break; }
        }
        self.expect(")")?;
        if self.skip_has_newline()? {
            return Err(self.error("line break before =>"));
        }
        self.expect("=>")?;
        Ok(Parameters::Tuple(names))
    }

    pub(super) fn object_binding(&self, name: &str) -> bool {
        matches!(self.binding.as_ref().and_then(|b| b.get(name)), Some(Element::Object(_)))
    }

    pub(super) fn field(&self, name: &str, key: &str) -> Result<Option<&Element>, Error> {
        let Some(Element::Object(fields)) = self.binding.as_ref().and_then(|b| b.get(name)) else {
            return Err(self.error("expected object binding"));
        };
        let value = fields.iter().find(|(k, _)| k == key).map(|(_, v)| v);
        // An absent inherited property is not necessarily undefined.
        if value.is_none() && (key.starts_with("__") || matches!(key, "constructor"
            | "toString" | "toLocaleString" | "hasOwnProperty" | "valueOf"
            | "isPrototypeOf" | "propertyIsEnumerable")) {
            return Err(self.error("unsupported inherited property"));
        }
        Ok(value)
    }

    pub(super) fn bound(&mut self, name: &str) -> Result<Option<&Element>, Error> {
        if (name == "global" || self.globals.contains_key(name))
            && !self.binding.as_ref().is_some_and(|b| b.contains_key(name)) {
            return self.global_member(name).map(Some);
        }
        if self.object_binding(name) && self.eat(".")? {
            let key = self.ident()?;
            let mut path = Cursor::new(self.source);
            path.pos = self.pos;
            let Some(Element::Object(fields)) = self.binding.as_ref().and_then(|b| b.get(name)) else {
                return Err(self.error("expected object binding"));
            };
            let mut field = fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
                .ok_or_else(|| self.error(format!("missing field {name}.{key}")))?;
            while let Element::Object(fields) = field {
                if !path.eat(".")? { break; }
                let key = path.ident()?;
                field = fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
                    .ok_or_else(|| path.error(format!("missing nested field {key}")))?;
                self.pos = path.pos;
            }
            return Ok(Some(field));
        }
        // Only fixed numeric indexes on an actual row. Strings and computed
        // expressions must never be treated as arrays of recipe values.
        let mut indices = Vec::new();
        loop {
            let end = self.pos;
            if !self.eat("[")? {
                // Preserve a trailing newline for automatic semicolon insertion.
                self.pos = end;
                break;
            }
            self.skip()?;
            let len = self.remaining().bytes().take_while(u8::is_ascii_digit).count();
            let token = &self.remaining()[..len];
            if len == 0 {
                let key = self.ident()?;
                let Some(Element::Integer(index)) = self.binding.as_ref().and_then(|b| b.get(&key)) else {
                    return Err(self.error("expected integer array index"));
                };
                indices.push(usize::try_from(*index).map_err(|_| self.error("invalid array index"))?);
                self.expect("]")?;
                continue;
            }
            if len > 1 && token.starts_with('0') {
                return Err(self.error("expected fixed array index"));
            }
            indices.push(token.parse::<usize>().map_err(|_| self.error("array index overflow"))?);
            self.pos += len;
            self.expect("]")?;
        }
        let mut value = self.binding.as_ref().and_then(|scope| scope.get(name));
        for index in indices {
            let Some(Element::Array(row)) = value else {
                return Err(self.error(format!("{name} is not a bound array")));
            };
            value = Some(row.get(index).ok_or_else(|| self.error("array index out of range"))?);
        }
        Ok(value)
    }

    pub(super) fn string_value(&mut self) -> Result<String, Error> {
        self.skip()?;
        if self.remaining().starts_with(['"', '\'', '`']) {
            return self.string();
        }
        let name = self.ident()?;
        match self.bound(&name)? {
            Some(Element::Text(s)) => Ok(s.clone()),
            _ => Err(self.error(format!("expected string binding {name}"))),
        }
    }

    pub(super) fn count_value(&mut self) -> Result<String, Error> {
        self.skip()?;
        if self.remaining().starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return self.number();
        }
        let name = self.ident()?;
        match self.bound(&name)? {
            Some(Element::Integer(n)) => Ok(n.to_string()),
            _ => Err(self.error(format!("expected integer binding {name}"))),
        }
    }
}
