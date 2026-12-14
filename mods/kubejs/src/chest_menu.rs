//! ServerPlayerKJS.openChestGUI(Component, int, Consumer<ChestMenuData>).
//! The single-argument overload creates KubeJSMenu and does not capture items.
use crate::persistent_data::{self, CapturedInventory, RestoreEvent};
use mod_api::{ItemStack, LivingRef, MenuRef, PlayerRef, ServerHost, Text};
use std::cell::RefCell;
use std::collections::HashMap;

pub struct ChestMenuData {
    pub title: Text,
    rows: usize,
    slots: Vec<Option<ItemStack>>,
    pub player_slots: bool,
    pub mouse_item: Option<ItemStack>,
    pub closed: Option<Box<dyn FnOnce(&mut dyn ServerHost)>>,
}

impl ChestMenuData {
    pub fn new(title: Text, rows: i32) -> Self {
        let rows = rows.clamp(1, 6) as usize;
        Self {
            title,
            rows,
            slots: vec![None; 9 * (rows + 4)],
            player_slots: false,
            mouse_item: None,
            closed: None,
        }
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn slot(&mut self, x: usize, y: usize) -> Option<&mut Option<ItemStack>> {
        self.slots.get_mut(y.checked_mul(9)?.checked_add(x)?)
    }
}

pub struct CustomChestMenu {
    pub player: PlayerRef,
    pub display_title: Text,
    pub data: ChestMenuData,
    // Constructor-time slot backing survives an in-place data replacement.
    player_slots: bool,
    captured: CapturedInventory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Menu(usize),
    Captured(usize),
}

impl CustomChestMenu {
    pub fn slot(&self, index: usize) -> Option<Slot> {
        if index >= self.data.slots.len() {
            return None;
        }
        let top = self.data.rows * 9;
        if self.player_slots && index >= top {
            let lower = index - top;
            Some(Slot::Captured(if lower < 27 { lower + 9 } else { lower - 27 }))
        } else {
            Some(Slot::Menu(index))
        }
    }

    /// The UI reads these stacks, never the live player's lower inventory.
    pub fn items(&self) -> impl Iterator<Item = &Option<ItemStack>> {
        (0..self.data.slots.len()).map(|i| match self.slot(i).unwrap() {
            Slot::Menu(slot) => &self.data.slots[slot],
            Slot::Captured(slot) => &self.captured[slot],
        })
    }

    /// An inventory-click callback edits only the menu copy.
    pub fn item_mut(&mut self, index: usize) -> Option<&mut Option<ItemStack>> {
        match self.slot(index)? {
            Slot::Menu(slot) => self.data.slots.get_mut(slot),
            Slot::Captured(slot) => self.captured.get_mut(slot),
        }
    }
}

struct Open {
    menu: MenuRef,
    window: i32,
    contents: CustomChestMenu,
}

thread_local! {
    static OPEN: RefCell<HashMap<u128, Open>> = RefCell::new(HashMap::new());
}

fn current(uuid: u128) -> Option<MenuRef> {
    OPEN.with_borrow(|menus| menus.get(&uuid).map(|open| open.menu))
}

/// The configuration callback runs before capture. The presenter must supply the
/// independent lower 36 slots and cursor, and update the given MenuRef in place
/// on reuse. ServerHost::open_menu always appends the live inventory instead.
pub fn open_chest_gui(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    title: Text,
    rows: i32,
    configure: impl FnOnce(&mut ChestMenuData) -> Result<(), &'static str>,
    present: impl FnOnce(
        &mut dyn ServerHost, &mut CustomChestMenu, Option<MenuRef>,
    ) -> Result<MenuRef, &'static str>,
) -> Result<MenuRef, &'static str> {
    let uuid = player.uuid();
    let mut data = ChestMenuData::new(title.clone(), rows);
    configure(&mut data)?;
    let before = player.container_menu(host).ok_or("current menu unavailable")?;
    let previous = OPEN.with_borrow(|menus| {
        let old = menus.get(&uuid)?;
        let same = old.contents.data.rows == data.rows && old.contents.data.title == title;
        Some((old.menu, same, old.contents.player_slots, old.contents.captured.clone()))
    });
    let (captured, reuse, player_slots) = if let Some((old, same, backing, captured)) = previous {
        if before != old {
            return Err("previous custom chest close pending");
        }
        (captured, same.then_some(old), if same { backing } else { data.player_slots })
    } else {
        (persistent_data::capture_inventory(host, player, true)?, None, data.player_slots)
    };
    let mut contents = CustomChestMenu { player, display_title: title, data, captured, player_slots };
    let menu = present(host, &mut contents, reuse)?;
    let window = menu.container_id(host).ok_or("custom chest unavailable")?;
    let kind = format!("minecraft:generic_9x{}", contents.data.rows);
    if window <= 0 || player.container_menu(host) != Some(menu)
        || (before == menu) != reuse.is_some()
        || menu.kind(host).flatten().as_ref() != Some(&kind)
        || menu.slot_count(host) != Some(contents.data.slots.len())
    {
        return Err("custom chest window mismatch");
    }
    let open = Open { menu, window, contents };
    let old = OPEN.with_borrow_mut(|menus| menus.insert(uuid, open));
    if reuse.is_none() && let Some(old) = old {
        notify_closed(host, old);
    }
    Ok(menu)
}

fn notify_closed(host: &mut dyn ServerHost, old: Open) {
    if let Some(callback) = old.contents.data.closed {
        callback(host);
    }
}

pub(crate) fn removed(host: &mut dyn ServerHost, uuid: u128) {
    if let Some(old) = OPEN.with_borrow_mut(|menus| menus.remove(&uuid)) {
        notify_closed(host, old);
    }
}

pub(crate) fn closed(host: &mut dyn ServerHost, uuid: u128, window: i32) {
    if OPEN.with_borrow(|menus| menus.get(&uuid).is_some_and(|open| open.window == window)) {
        removed(host, uuid);
    }
}

pub(crate) fn reset() {
    OPEN.with_borrow_mut(HashMap::clear);
}

pub(crate) fn post_tick(host: &mut dyn ServerHost) {
    if !persistent_data::has_pending(None) {
        return;
    }
    // Horizon's server_players is the placed network list, in join order.
    for player in host.players().server_players() {
        let uuid = player.uuid();
        if !persistent_data::has_pending(Some(uuid)) {
            continue;
        }
        let custom_chest = if let Some(open) = current(uuid) {
            let Some(live) = player.container_menu(host) else { continue };
            live == open
        } else {
            false
        };
        let event = RestoreEvent::PostTick {
            alive: LivingRef::new(player.entity()).alive(host) == Some(true),
            disconnected: host.player(uuid) != Some(player),
            custom_chest,
        };
        if let Err(error) = persistent_data::restore_captured_inventory(host, uuid, event) {
            eprintln!("[kubejs] captured inventory retained on post tick: {error}");
        }
    }
}
