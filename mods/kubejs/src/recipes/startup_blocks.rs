//! Compile selected startup files in script order. Ownership and publication
//! belong to the content loader, including collisions with static block data.
use super::{Cursor, Error, arrays::{Bindings, Element}, event::resource_id, function_decls::scan};
use std::collections::HashMap;

mod builder;
mod listener;
pub use builder::{BlockKind, StartupBlock};
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct Registry {
    blocks: Vec<StartupBlock>,
    seen: HashMap<String, usize>,
}

impl Registry {
    pub(crate) fn into_blocks(self) -> Vec<StartupBlock> { self.blocks }

    pub(crate) fn collect(&mut self, location: &str, source: &str, report: &mut impl FnMut(String)) {
        if !source.contains("StartupEvents") || !source.contains("registry") || !source.contains("block") {
            return;
        }
        let first = self.blocks.len();
        if let Err(e) = self.compile(location, source, report) {
            for block in self.blocks.drain(first..) { self.seen.remove(&block.id); }
            report(format!("{location}:{}: {}", e.line, e.message));
        }
    }

    fn compile(&mut self, location: &str, source: &str, report: &mut impl FnMut(String)) -> Result<(), Error> {
        let mut c = Cursor::new(source);
        let mut events = Vec::new();
        let mut statements = Vec::new();
        loop {
            if c.eat(";")? { continue; }
            if c.remaining().is_empty() { break; }
            let start = c.pos;
            if c.eat("StartupEvents")? && c.eat(".")? && c.eat("registry")? && c.eat("(")? {
                c.skip()?;
                if c.remaining().starts_with(['"', '\'', '`']) && matches!(c.string()?.as_str(), "block" | "minecraft:block") {
                    c.expect(",")?;
                    events.push(c.pos);
                }
            } else {
                statements.push(start);
            }
            c.pos = start;
            scan(&mut c, None)?;
        }
        if events.is_empty() { return Ok(()); }

        // Registry callbacks run after top-level initializers and pushes.
        c.binding = Some(Bindings::new());
        for pos in statements {
            c.pos = pos;
            let token = c.ident()?;
            match token.as_str() {
                "const" | "let" | "var" => {
                    let key = c.ident()?;
                    if !c.eat("=")? { continue; }
                    c.skip()?;
                    // Class references can be declared without running Java. A use of
                    // the binding must still be rejected by the value parser.
                    if c.eat("Java.loadClass")? {
                        c.expect("(")?;
                        c.string()?;
                        c.expect(")")?;
                        c.statement_end()?;
                        continue;
                    }
                    let value = c.static_element(false, 0)?;
                    c.statement_end()?;
                    if c.binding.as_mut().unwrap().insert(key.clone(), value).is_some() {
                        return Err(c.error(format!("duplicate startup declaration {key}")));
                    }
                }
                "for" => expand_loop(&mut c)?,
                _ if c.binding.as_ref().unwrap().contains_key(&token) => push(&mut c, &token)?,
                _ => return Err(c.error(format!("unsupported block script statement {token}"))),
            }
        }
        for pos in events {
            c.pos = pos;
            let event = c.callback_receiver()?;
            let mut listener = listener::Listener::new(self, location, event);
            if let Err(e) = listener.body(&mut c, 0) {
                if !listener.duplicate { return Err(e); }
                // Duplicate create aborts only this listener, as in startup_items.
                report(format!("{location}:{}: {}", e.line, e.message));
                continue;
            }
            c.expect(")")?;
            c.statement_end()?;
        }
        Ok(())
    }
}

fn push(c: &mut Cursor<'_>, name: &str) -> Result<(), Error> {
    c.parts(&[".", "push", "("])?;
    let row = c.static_element(false, 0)?;
    c.expect(")")?;
    c.statement_end()?;
    match c.binding.as_mut().unwrap().get_mut(name) {
        Some(Element::Array(rows)) if rows.len() < 4096 => rows.push(row),
        _ => return Err(c.error(format!("invalid or oversized startup array {name}"))),
    }
    Ok(())
}

fn bound(c: &mut Cursor<'_>) -> Result<i64, Error> {
    match c.static_element(false, 0)? {
        Element::Integer(n) => Ok(n),
        _ => Err(c.error("expected integer startup loop bound")),
    }
}

// Accept only a bounded, increasing loop whose entire effect is an array push.
fn expand_loop(c: &mut Cursor<'_>) -> Result<(), Error> {
    c.parts(&["(", "let"])?;
    let index = c.ident()?;
    if c.binding.as_ref().unwrap().contains_key(&index) {
        return Err(c.error("shadowed startup index"));
    }
    c.expect("=")?;
    let start = bound(c)?;
    c.expect(";")?;
    if c.ident()? != index { return Err(c.error("mismatched loop test")); }
    let inclusive = c.eat("<=")?;
    if !inclusive { c.expect("<")?; }
    let end = bound(c)? + i64::from(inclusive);
    if end - start > 4096 { return Err(c.error("startup loop limit exceeded")); }
    c.expect(";")?;
    if c.ident()? != index { return Err(c.error("mismatched loop increment")); }
    c.parts(&["++", ")", "{"])?;
    if start >= end { return scan(c, Some('}')); }
    let body = c.pos;
    for i in start..end {
        c.pos = body;
        c.binding.as_mut().unwrap().insert(index.clone(), Element::Integer(i));
        let target = c.ident()?;
        push(c, &target)?;
        c.expect("}")?;
    }
    c.binding.as_mut().unwrap().remove(&index);
    Ok(())
}
