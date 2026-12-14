//! One lasting effect per named potion, registered by feature mods at startup.
use std::{collections::BTreeMap, sync::RwLock};

/// Effect id, duration in ticks, zero-based amplifier.
pub type Effect = (&'static str, i32, i32);

// Registration order can differ between the server and client. Both must
// append the same sorted names to the vanilla holder table.
static POTIONS: RwLock<BTreeMap<&'static str, Effect>> = RwLock::new(BTreeMap::new());

pub fn register(holder: &'static str, effect: Effect) -> Result<(), &'static str> {
    if !holder.contains(':') || holder.starts_with("minecraft:") {
        return Err("a potion holder must use the feature mod namespace");
    }
    let mut table = POTIONS.write().map_err(|_| "potion registry poisoned")?;
    if table.get(holder).is_some_and(|old| *old != effect) {
        return Err("conflicting potion holder definitions");
    }
    table.insert(holder, effect);
    Ok(())
}

pub fn holders() -> Vec<&'static str> {
    POTIONS.read().expect("potion registry poisoned").keys().copied().collect()
}

pub fn effect(holder: &str) -> Option<Effect> {
    POTIONS.read().expect("potion registry poisoned").get(holder).copied()
}
