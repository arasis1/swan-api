use super::{Cursor, Element, Error, Registry, StartupBlock, scan};

pub(super) struct Listener<'a> {
    registry: &'a mut Registry,
    location: &'a str,
    event: String,
    locals: Vec<(String, usize)>,
    steps: usize,
    pub(super) duplicate: bool,
}

impl<'a> Listener<'a> {
    pub(super) fn new(registry: &'a mut Registry, location: &'a str, event: String) -> Self {
        Self { registry, location, event, locals: Vec::new(), steps: 0, duplicate: false }
    }

    fn local(&self, name: &str) -> Option<usize> {
        self.locals.iter().find(|(key, _)| key == name).map(|(_, i)| *i)
    }

    fn check_binding(&self, c: &Cursor<'_>, name: &str) -> Result<(), Error> {
        if name == self.event || self.local(name).is_some() || c.binding.as_ref().unwrap().contains_key(name) {
            return Err(c.error(format!("shadowed block binding {name}")));
        }
        Ok(())
    }

    pub(super) fn body(&mut self, c: &mut Cursor<'_>, depth: usize) -> Result<(), Error> {
        if depth > 32 { return Err(c.error("block callback nesting limit exceeded")); }
        let scope = self.locals.len();
        let braces = c.eat("{")?;
        loop {
            if braces && c.eat("}")? { break; }
            self.steps += 1;
            if self.steps > 65536 { return Err(c.error("block callback expansion limit exceeded")); }
            let line = c.line();
            let mut name = c.ident()?;
            if name == "if" {
                c.expect("(")?;
                let active = self.condition(c)?;
                c.expect(")")?;
                if c.eat("{")? {
                    if active {
                        c.pos -= 1;
                        self.body(c, depth + 1)?;
                    } else {
                        scan(c, Some('}'))?;
                    }
                    if !braces { break; }
                    continue;
                }
                if !active {
                    skip_call(c)?;
                    if !braces { break; }
                    c.statement_end()?;
                    continue;
                }
                name = c.ident()?;
            }
            let mut bind = None;
            if matches!(name.as_str(), "let" | "var" | "const") {
                let key = c.ident()?;
                self.check_binding(c, &key)?;
                bind = Some(key);
                c.expect("=")?;
                name = c.ident()?;
            }
            if name == self.event {
                c.parts(&[".", "create", "("])?;
                let Element::Text(id) = argument(c)? else { return Err(c.error("expected block ID")); };
                let ty = if c.eat(",")? {
                    let Element::Text(ty) = argument(c)? else { return Err(c.error("expected block type")); };
                    Some(ty)
                } else { None };
                c.expect(")")?;
                let mut block = StartupBlock::new(c, self.location, line, &id, ty.as_deref())?;
                if let Some(&i) = self.registry.seen.get(&block.id) {
                    self.duplicate = true;
                    let first = &self.registry.blocks[i];
                    return Err(c.error(format!("duplicate {} (first at {}:{}), block registry listener aborted",
                        block.id, first.location, first.line)));
                }
                chain(c, &mut block)?;
                let i = self.registry.blocks.len();
                if let Some(key) = bind { self.locals.push((key, i)); }
                self.registry.seen.insert(block.id.clone(), i);
                self.registry.blocks.push(block);
            } else if bind.is_some() {
                return Err(c.error("expected block registration initializer"));
            } else if let Some(i) = self.local(&name) {
                if c.eat("=")? && c.ident()? != name { return Err(c.error("expected same builder")); }
                c.skip()?;
                if !c.remaining().starts_with('.') { return Err(c.error("expected block builder method")); }
                chain(c, &mut self.registry.blocks[i])?;
            } else {
                self.for_each(c, &name, depth)?;
            }
            if !braces { break; }
            c.statement_end()?;
        }
        self.locals.truncate(scope);
        Ok(())
    }

    fn for_each(&mut self, c: &mut Cursor<'_>, name: &str, depth: usize) -> Result<(), Error> {
        let Element::Array(rows) = c.copy_member(name, 0)? else {
            return Err(c.error(format!("expected array for {name}.forEach")));
        };
        c.parts(&[".", "forEach", "("])?;
        let param = c.callback_receiver()?;
        self.check_binding(c, &param)?;
        let start = c.pos;
        if rows.is_empty() { return scan(c, Some(')')); }
        for row in rows {
            c.pos = start;
            c.binding.as_mut().unwrap().insert(param.clone(), row);
            let result = self.body(c, depth + 1);
            c.binding.as_mut().unwrap().remove(&param);
            result?;
        }
        c.expect(")")
    }

    fn condition(&self, c: &mut Cursor<'_>) -> Result<bool, Error> {
        loop {
            let negate = c.eat("!")?;
            let name = c.ident()?;
            let lhs = if let Some(i) = self.local(&name) {
                c.expect(".")?;
                match c.ident()?.as_str() {
                    "id" => Element::Text(self.registry.blocks[i].id.clone()),
                    // These three spellings aren't methods on BlockBuilder.
                    "noOcclusion" | "suffocates" | "blocksVision" => Element::Undefined,
                    "opaque" | "notSolid" | "suffocating" | "viewBlocking" => Element::Bool(true),
                    other => return Err(c.error(format!("unsupported BlockBuilder guard {other}"))),
                }
            } else {
                match name.as_str() {
                    "true" => Element::Bool(true),
                    "false" => Element::Bool(false),
                    _ => member(c, &name)?,
                }
            };
            let unequal = c.eat("!==")? || c.eat("!=")?;
            let test = if unequal || c.eat("===")? || c.eat("==")? {
                let rhs = if c.eat("undefined")? { Element::Undefined } else { c.static_element(false, 0)? };
                let equal = match (&lhs, &rhs) {
                    (Element::Undefined, Element::Undefined) | (Element::Null, Element::Null) => true,
                    (Element::Bool(a), Element::Bool(b)) => a == b,
                    (Element::Text(a), Element::Text(b)) => a == b,
                    (Element::Integer(a), Element::Integer(b)) => a == b,
                    (Element::Undefined, _) | (_, Element::Undefined) => false,
                    _ => return Err(c.error("unsupported block comparison")),
                };
                equal != unequal
            } else { lhs.truthy() };
            if !c.eat("&&")? { return Ok(test != negate); }
            if test == negate {
                // Do not resolve properties or methods behind a false guard.
                scan(c, Some(')'))?;
                c.pos -= 1;
                return Ok(false);
            }
        }
    }
}

// An absent final property is undefined in a guard, unlike a required argument.
fn member(c: &mut Cursor<'_>, name: &str) -> Result<Element, Error> {
    let mut path = Vec::new();
    while c.eat(".")? { path.push(c.ident()?); }
    let mut keys = path.into_iter();
    let Some(first) = keys.next() else { return c.copy_member(name, 0); };
    let Some(mut value) = c.field(name, &first)? else { return Ok(Element::Undefined); };
    for key in keys {
        let Element::Object(fields) = value else { return Err(c.error("expected object in block condition")); };
        let Some((_, field)) = fields.iter().find(|(k, _)| k == &key) else {
            return Ok(Element::Undefined);
        };
        value = field;
    }
    Ok(value.clone())
}

fn argument(c: &mut Cursor<'_>) -> Result<Element, Error> {
    c.skip()?;
    let start = c.pos;
    if let Ok(name) = c.ident() {
        if c.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
            let value = member(c, &name)?;
            if c.eat("!==")? {
                c.parts(&["undefined", "?"])?;
                let repeated = c.ident()?;
                if repeated != name { return Err(c.error("expected guarded block variable")); }
                let selected = member(c, &name)?;
                c.expect(":")?;
                let fallback = c.static_element(false, 0)?;
                return Ok(if matches!(value, Element::Undefined) { fallback } else { selected });
            }
            return Ok(value);
        }
    }
    c.pos = start;
    c.static_element(false, 0)
}

fn chain(c: &mut Cursor<'_>, block: &mut StartupBlock) -> Result<(), Error> {
    loop {
        let end = c.pos;
        if !c.eat(".")? { c.pos = end; return Ok(()); }
        let method = c.ident()?;
        c.expect("(")?;
        let mut args = Vec::new();
        if !c.eat(")")? {
            args.push(argument(c)?);
            if c.eat(",")? { args.push(argument(c)?); }
            c.expect(")")?;
        }
        block.apply(c, &method, &args)?;
    }
}

fn skip_call(c: &mut Cursor<'_>) -> Result<(), Error> {
    c.ident()?;
    loop {
        let end = c.pos;
        if !c.eat(".")? { c.pos = end; return Ok(()); }
        c.ident()?;
        if c.eat("(")? { scan(c, Some(')'))?; }
    }
}
