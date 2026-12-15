//! Decode CuriosConfig.COMMON.slots after the configuration loader reads the list.
use crate::slots::{ConfigSlot, DropRule, Size, SlotFields};
use std::collections::BTreeMap;
use mod_api::Identifier;

pub fn entry(text: &str) -> Result<ConfigSlot, String> {
    let mut pairs = BTreeMap::new();
    for field in text.split(';').filter(|s| !s.is_empty()) {
        let mut parts = field.trim_end_matches('=').split('=');
        pairs.insert(parts.next().unwrap(), parts.next().ok_or(text)?);
    }
    let id = pairs.get("id").ok_or("missing id")?.to_string();
    let number = |key: &str| pairs.get(key).map(|s| s.parse::<i32>().map_err(|_| text)).transpose();
    let flag = |key: &str| pairs.get(key).map(|s| s.eq_ignore_ascii_case("true"));
    let op = match pairs.get("operation").copied().unwrap_or("SET") {
        "SET" => Size::Set, "ADD" => Size::Add, "REMOVE" => Size::Remove,
        _ => return Err(text.into()),
    };
    let size = number("size")?;
    if size.is_some_and(|n| n < 0) { return Err(text.into()); }
    let drop_rule = match pairs.get("drop_rule").copied().unwrap_or("") {
        "" => None, "DEFAULT" => Some(DropRule::Default),
        "ALWAYS_DROP" => Some(DropRule::AlwaysDrop),
        "ALWAYS_KEEP" => Some(DropRule::AlwaysKeep),
        "DESTROY" => Some(DropRule::Destroy),
        _ => return Err(text.into()),
    };
    let icon = pairs.get("icon").filter(|s| !s.is_empty()).map(|s|
        Identifier::parse(s).map(|id| id.to_string()).map_err(|_| text)
    ).transpose()?;
    Ok(ConfigSlot { id, fields: SlotFields {
        size: size.map(op), order: number("order")?, icon, drop_rule,
        render_toggle: flag("render_toggle"), add_cosmetic: flag("add_cosmetic"),
        use_native_gui: flag("use_native_gui"),
    }})
}
