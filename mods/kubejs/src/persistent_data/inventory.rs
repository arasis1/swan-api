use mod_api::{HostTransaction, ItemStack, PlayerRef, ServerHost};
use super::{Compound, Tag, WORLD};

pub(super) const KEY: &str = "__restore_inventories";

/// Inventory.items only, in hotbar-first order. The menu receives its own copy.
pub type CapturedInventory = [Option<ItemStack>; 36];

pub enum RestoreEvent {
    PostTick { alive: bool, disconnected: bool, custom_chest: bool },
    LoggedOut,
}

fn key(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

// Keep the original lists until the player-side registry accepts every stack.
// In particular an offline player's components must never be filtered on save.
pub(super) fn load(root: &mut Compound) -> Option<Compound> {
    let mut pending = Compound::new();
    match root.get(&KEY.into()) {
        None => return Some(pending),
        Some(Tag::Compound(map)) if map.is_empty() => return Some(pending),
        Some(Tag::Compound(_)) => {}
        _ => return None,
    }
    let Tag::Compound(map) = root.remove(&KEY.into())? else { unreachable!() };
    for (name, rows) in map {
        let name = name.to_string().ok()?;
        let uuid = u128::from_str_radix(&name.replace('-', ""), 16).ok()?;
        let canonical = key(uuid);
        if !canonical.eq_ignore_ascii_case(&name)
            || pending.insert(canonical.as_str().into(), rows).is_some()
        {
            return None;
        }
    }
    Some(pending)
}

pub(crate) fn has_pending(uuid: Option<u128>) -> bool {
    WORLD.with(|cell| {
        let Ok(state) = cell.try_borrow() else { return false };
        let Some(world) = state.as_ref() else { return false };
        match uuid {
            None => !world.inventories.is_empty(),
            Some(id) => world.inventories.contains_key(&key(id).as_str().into()),
        }
    })
}

fn decode(host: &dyn ServerHost, rows: &Tag) -> Result<CapturedInventory, &'static str> {
    let Tag::List(rows) = rows else { return Err("invalid captured inventory list") };
    let mut items = std::array::from_fn(|_| None);
    for row in rows {
        let Tag::Compound(stack) = row else { return Err("invalid captured inventory row") };
        let Some(Tag::Short(slot)) = stack.get(&"Slot".into()) else {
            return Err("invalid captured inventory slot");
        };
        let target = items.get_mut(*slot as usize).ok_or("captured slot out of bounds")?;
        if target.is_some() {
            return Err("duplicate captured inventory slot");
        }
        let item = ItemStack::from_nbt(host, stack).ok_or("unresolved captured ItemStack")?;
        if item.count() > 99 || item.item().id(host) == "minecraft:air" {
            return Err("invalid captured ItemStack");
        }
        *target = Some(item);
    }
    Ok(items)
}

// The pending map is outside the host journal. Only consume it after
// committing the outermost transaction, never after a nested slot write.
fn replace(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    items: CapturedInventory,
) -> Result<(), &'static str> {
    if host.transaction_current().is_some() {
        return Err("inventory change inside another transaction");
    }
    host.transaction(|host, _| {
        for (slot, item) in items.into_iter().enumerate() {
            player.set_inventory_slot(host, slot as u32, item)
                .map_err(|_| "captured inventory slot write refused")?;
        }
        Ok(())
    })
}

/// ServerPlayerKJS.captureInventory. openChestGUI reuses the existing
/// CustomChestMenu's captured container when switching between such menus.
pub fn capture_inventory(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    auto_restore: bool,
) -> Result<CapturedInventory, &'static str> {
    let mut items: CapturedInventory = std::array::from_fn(|_| None);
    let mut rows = Vec::new();
    for (slot, stack) in player.inventory_slots(host).ok_or("inventory unavailable")? {
        let Some(target) = items.get_mut(slot as usize) else { continue };
        if auto_restore {
            let mut row = stack.to_nbt(host).ok_or("missing captured item id")?;
            row.insert("Slot".into(), Tag::Short(slot as i16));
            rows.push(Tag::Compound(row));
        }
        *target = Some(stack);
    }
    if items.iter().all(Option::is_none) {
        return Ok(items);
    }
    let empty = std::array::from_fn(|_| None);
    if !auto_restore {
        replace(host, player, empty)?;
        return Ok(items);
    }
    // A new snapshot must be restorable before it can displace a valid one.
    let snapshot = Tag::List(rows);
    decode(host, &snapshot)?;
    WORLD.with(|cell| {
        let mut state = cell.try_borrow_mut().map_err(|_| "persistent data already borrowed")?;
        let world = state.as_mut().ok_or("persistent data unavailable")?;
        let name = key(player.uuid()).as_str().into();
        // A normal nonempty recapture replaces the UUID's map. Preserve
        // malformed or unresolved data until it can be decoded.
        if let Some(previous) = world.inventories.get(&name) {
            decode(host, previous)?;
        }
        replace(host, player, empty)?;
        world.inventories.insert(name, snapshot);
        Ok(items)
    })
}

/// Resolve the entire snapshot before writing any slot. Missing slots are
/// explicitly emptied, including temporary items placed by a chest GUI.
pub fn restore_captured_inventory(
    host: &mut dyn ServerHost,
    uuid: u128,
    event: RestoreEvent,
) -> Result<bool, &'static str> {
    if let RestoreEvent::PostTick { alive, disconnected, custom_chest } = event
        && (!alive || disconnected || custom_chest)
    {
        return Ok(false);
    }
    WORLD.with(|cell| {
        let mut state = cell.try_borrow_mut().map_err(|_| "persistent data already borrowed")?;
        let Some(world) = state.as_mut() else { return Ok(false) };
        if world.inventories.is_empty() {
            return Ok(false);
        }
        let player = key(uuid).as_str().into();
        let Some(rows) = world.inventories.get(&player) else { return Ok(false) };
        let live = host.player(uuid).ok_or("captured inventory player unavailable")?;
        let items = decode(host, rows)?;
        replace(host, live, items)?;
        world.inventories.remove(&player);
        Ok(true)
    })
}
