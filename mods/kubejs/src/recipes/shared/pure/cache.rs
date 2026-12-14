use super::Element;
use std::fmt::Write;

pub(super) const MAX_ENTRIES: usize = 128;
const MAX_KEY: usize = 32 * 1024;

// A cache is shared only by cursors evaluating the same fixed globals.
// Include depth so a shallow hit cannot bypass a deeper call's recursion guard.
pub(super) fn key(name: &str, args: &[Element], depth: usize) -> Option<String> {
    let mut out = format!("{depth}:");
    string(&mut out, name)?;
    for arg in args { encode(&mut out, arg, depth)?; }
    (out.len() <= MAX_KEY).then_some(out)
}

fn string(out: &mut String, s: &str) -> Option<()> {
    if s.len() > MAX_KEY.saturating_sub(out.len()) { return None; }
    write!(out, "{}:{s}", s.len()).ok()
}

// Type tags, byte lengths and collection arities preserve boundaries, including
// undefined vs null, numeric spelling, and JS property enumeration order.
fn encode(out: &mut String, value: &Element, depth: usize) -> Option<()> {
    if depth >= 64 || out.len() >= MAX_KEY { return None; }
    match value {
        Element::Undefined => out.push('u'),
        Element::Null => out.push('n'),
        Element::Bool(b) => out.push(if *b { 't' } else { 'f' }),
        Element::Integer(n) => write!(out, "i{n};").ok()?,
        Element::Decimal(s) | Element::Text(s) => {
            out.push(if matches!(value, Element::Text(_)) { 's' } else { 'd' });
            string(out, s)?;
        }
        Element::Array(items) => {
            write!(out, "a{}:", items.len()).ok()?;
            for item in items { encode(out, item, depth + 1)?; }
        }
        Element::Object(fields) => {
            write!(out, "o{}:", fields.len()).ok()?;
            for (k, v) in fields {
                string(out, k)?;
                encode(out, v, depth + 1)?;
            }
        }
        _ => return None,
    }
    Some(())
}

// Cache only small, flat summaries. Charge every returned copy, including hits.
pub(super) fn cost(value: &Element) -> Option<usize> {
    fn scalar(v: &Element) -> Option<usize> {
        let extra = match v {
            Element::Text(s) | Element::Decimal(s) => s.len(),
            Element::Integer(_) | Element::Bool(_) | Element::Null | Element::Undefined => 0,
            _ => return None,
        };
        Some(size_of::<Element>() + extra)
    }
    let mut bytes = size_of::<Element>();
    match value {
        Element::Array(items) if items.len() <= 256 => {
            for item in items { bytes += scalar(item)?; }
        }
        Element::Object(fields) if fields.len() <= 256 => {
            for (k, v) in fields { bytes += k.len() + scalar(v)?; }
        }
        _ => bytes = scalar(value)?,
    }
    (bytes <= 16 * 1024).then_some(bytes)
}
