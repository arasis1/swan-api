// Support module in game::lan::sync. Both peers start with the stock report.
use horizon_protocol::registry::Builtin;

pub fn append(builtin: &mut Builtin) -> Result<(), String> {
    let holders = swan_api::potions::holders();
    if holders.is_empty() {
        return Ok(());
    }
    let ids = builtin
        .registries
        .get_mut("minecraft:potion")
        .ok_or("Missing minecraft:potion wire registry")?;
    for holder in holders {
        if ids.ids.contains_key(holder) {
            continue;
        }
        let index = i32::try_from(ids.names.len()).map_err(|_| "Potion wire registry overflow")?;
        ids.names.push(holder.to_owned());
        ids.ids.insert(holder.to_owned(), index);
    }
    Ok(())
}

// Extend only fresh, owned loads, before another thread can share the Arc.
pub fn mapped(mut sync: super::SyncData) -> Result<super::SyncData, String> {
    append(&mut sync.builtin)?;
    Ok(sync)
}
