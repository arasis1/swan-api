//! Curios equip menu, keybinding (`curios:open`), click equip/unequip/swap,
//! cosmetic & render toggles, pagination, and right-click wear.
use crate::{
    access, config,
    equipment::{Inventory, Mode},
    extensions,
    lifetime::{self, InventoryEquipResult},
    sync,
};
use mod_api::{
    ClientHost, Compound, Flow, Hand, Host, Holder, IPayloadContext, IPayloadHandler, Identifier,
    InputKeyEvent, InteractionResult, ItemStack, KeyAction, KeyRegistration, MenuClickedEvent,
    MenuClosedEvent, MenuReplace, MenuSlotBacking, PayloadBytes, PayloadHandleError, PayloadId,
    PlayerRef, Registrar, RightClickItemEvent, ServerHost, SoundSource, Tag, Text,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

pub const OPEN_CHANNEL: &str = "curios:open";
pub const KEY_ID: &str = "open";
pub const DEFAULT_KEY: &str = "key.keyboard.g";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenMenuState {
    pub window: i32,
    pub page: usize,
    pub cosmetic_mode: bool,
    pub visibility_mode: bool,
    pub rows: u8,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuLayout {
    pub page: usize,
    pub total_pages: usize,
    pub start: usize,
    pub page_len: usize,
    pub total_rows: u8,
    pub ctrl_start: usize,
    pub prev_slot: usize,
    pub cosmetic_slot: usize,
    pub visibility_slot: usize,
    pub next_slot: usize,
}

impl MenuLayout {
    pub fn compute(total_slots: usize, page: usize, max_slots_per_page: usize) -> Self {
        let per_page = max_slots_per_page.clamp(1, 45);
        let total_pages = total_slots.div_ceil(per_page).max(1);
        let page = page.min(total_pages - 1);
        let start = page * per_page;
        let end = (start + per_page).min(total_slots);
        let page_len = end - start;
        let slot_rows = page_len.div_ceil(9).max(1);
        let total_rows = (slot_rows + 1).clamp(2, 6) as u8;
        let ctrl_start = (total_rows as usize - 1) * 9;
        Self {
            page,
            total_pages,
            start,
            page_len,
            total_rows,
            ctrl_start,
            prev_slot: ctrl_start,
            cosmetic_slot: ctrl_start + 3,
            visibility_slot: ctrl_start + 5,
            next_slot: ctrl_start + 8,
        }
    }
}

#[derive(Clone, Debug)]
struct VisibleCell {
    slot_id: String,
    index: usize,
    add_cosmetic: bool,
    render_toggle: bool,
    active: bool,
    render: bool,
    stack: Option<ItemStack>,
}

#[derive(Default)]
pub struct MenuState {
    opens: Arc<Mutex<Vec<u128>>>,
    menus: Mutex<HashMap<u128, OpenMenuState>>,
}

struct OpenHandler(Arc<Mutex<Vec<u128>>>);

impl IPayloadHandler for OpenHandler {
    fn handle(
        &self,
        _payload: PayloadBytes,
        context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if let Ok(p) = context.player() {
            lock(&self.0).push(p.uuid());
        }
        Ok(())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn register(registrar: &mut dyn Registrar, state: &MenuState) {
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_ID, DEFAULT_KEY)
            .label("key.curios.open.desc")
            .category("key.curios.category"),
    );
    let mut payloads = registrar.payload_handlers();
    payloads
        .registrar("1")
        .optional()
        .play_to_server(PayloadId(OPEN_CHANNEL.into()), Arc::new(OpenHandler(state.opens.clone())));
}

pub fn menu_title(cosmetic_mode: bool, page: usize, total_pages: usize) -> String {
    match (cosmetic_mode, total_pages > 1) {
        (true, true) => format!("Curios - Cosmetics (Page {}/{})", page + 1, total_pages),
        (false, true) => format!("Curios (Page {}/{})", page + 1, total_pages),
        (true, false) => "Curios - Cosmetics".to_string(),
        (false, false) => "Curios".to_string(),
    }
}

/// Maps a chest menu slot index past `size` back to the player's `ENTITY_ITEMS` slot index (0..36).
pub fn inventory_slot(size: usize, slot: i32) -> Option<u32> {
    let rel = usize::try_from(slot).ok()?.checked_sub(size)?;
    match rel {
        0..27 => Some(rel as u32 + 9),
        27..36 => Some(rel as u32 - 27),
        _ => None,
    }
}

fn by_menu(host: &dyn Host, player: PlayerRef) -> Vec<(usize, Option<ItemStack>)> {
    let mut out = Vec::new();
    let Some(menu) = player.container_menu(host) else {
        return out;
    };
    for i in 0..menu.slot_count(host).unwrap_or(0) {
        if let Some(MenuSlotBacking::Player(p)) = menu.slot_backing(host, i) {
            out.push((p, menu.slot(host, i).flatten()));
        }
    }
    out
}

fn player_inventory(host: &mut dyn ServerHost, player: PlayerRef) -> (Vec<Option<ItemStack>>, bool) {
    let mut inv = vec![None; 36];
    if let Some(slots) = player.inventory_slots(&*host) {
        for (slot, stack) in slots {
            if (slot as usize) < 36 {
                inv[slot as usize] = Some(stack);
            }
        }
        return (inv, true);
    }
    for (slot, stack) in by_menu(&*host, player) {
        if slot < 36 {
            inv[slot] = stack;
        }
    }
    (inv, false)
}

fn drop_at(host: &mut dyn ServerHost, player: PlayerRef, stack: ItemStack) {
    let Some(dim) = player.dimension(&*host).map(|d| d.to_string()) else {
        return;
    };
    let Some(level) = host.level(&dim) else {
        return;
    };
    let Some(pos) = player.entity().position(&*host) else {
        return;
    };
    let _ = level.pop_resource(
        host,
        [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32],
        stack,
    );
}

fn give(host: &mut dyn ServerHost, player: PlayerRef, stack: ItemStack) -> bool {
    match player.give_stack(host, stack) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[curios] give_stack: {e:?}");
            false
        }
    }
}

pub fn format_slot_name(id: &str) -> String {
    let mut out = String::new();
    for (idx, word) in id.split('_').filter(|w| !w.is_empty()).enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            for c in first.to_uppercase() {
                out.push(c);
            }
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() { id.to_owned() } else { out }
}

fn named_item(
    host: &dyn Host,
    item_id: &str,
    name: &str,
    color: &str,
    lore: &[(&str, &str)],
) -> Option<ItemStack> {
    let key = host.item_key(&Identifier::parse(item_id).ok()?)?;
    let mut stack = ItemStack::new(key, 1)?;
    let line = |t: &str, c: &str| {
        Tag::compound([
            ("text", Tag::String(t.into())),
            ("color", Tag::String(c.into())),
            ("italic", Tag::Byte(0)),
        ])
    };
    let mut patch = Compound::new();
    patch.insert("minecraft:custom_name".into(), line(name, color));
    if !lore.is_empty() {
        patch.insert(
            "minecraft:lore".into(),
            Tag::List(lore.iter().map(|(t, c)| line(t, c)).collect()),
        );
    }
    let _ = stack.apply_components(&patch);
    Some(stack)
}

fn collect_visible(inv: &Inventory<ItemStack>, cosmetic_mode: bool) -> (Vec<VisibleCell>, bool, bool) {
    let mut cells = Vec::new();
    let mut any_cosmetic = false;
    let mut any_render_toggle = false;
    for g in &inv.groups {
        if !g.slot.use_native_gui || g.cells.is_empty() {
            continue;
        }
        any_cosmetic |= g.slot.add_cosmetic;
        any_render_toggle |= g.slot.render_toggle;
        for (i, c) in g.cells.iter().enumerate() {
            let ctx = c.context(&g.slot.id, i, cosmetic_mode);
            let stack = c.stacks[cosmetic_mode as usize].clone();
            cells.push(VisibleCell {
                slot_id: g.slot.id.clone(),
                index: i,
                add_cosmetic: g.slot.add_cosmetic,
                render_toggle: g.slot.render_toggle,
                active: ctx.active,
                render: ctx.visible,
                stack,
            });
        }
    }
    (cells, any_cosmetic, any_render_toggle)
}

fn build_menu_items(
    host: &dyn Host,
    cells: &[VisibleCell],
    layout: &MenuLayout,
    cosmetic_mode: bool,
    visibility_mode: bool,
    any_cosmetic: bool,
    any_render_toggle: bool,
) -> Vec<Option<ItemStack>> {
    let total_menu_slots = layout.total_rows as usize * 9;
    let mut items = vec![None; total_menu_slots];
    for (slot_idx, cell) in cells[layout.start..layout.start + layout.page_len]
        .iter()
        .enumerate()
    {
        if cosmetic_mode && !cell.add_cosmetic {
            let title = format!("{} (No Cosmetic)", format_slot_name(&cell.slot_id));
            items[slot_idx] = named_item(
                host,
                "minecraft:barrier",
                &title,
                "red",
                &[("This slot does not support cosmetics", "gray")],
            );
            continue;
        }
        if let Some(stack) = &cell.stack {
            items[slot_idx] = Some(stack.clone());
            continue;
        }
        let slot_title = format_slot_name(&cell.slot_id);
        let title = if !cell.active {
            format!("{slot_title} #{} (Inactive)", cell.index + 1)
        } else if cosmetic_mode {
            format!("{slot_title} #{} (Cosmetic)", cell.index + 1)
        } else {
            format!("{slot_title} #{}", cell.index + 1)
        };
        let mut lore: Vec<(&str, &str)> = Vec::new();
        if !cell.active {
            lore.push(("Slot is currently inactive", "red"));
        } else {
            lore.push(("Click an item in your inventory to equip", "gray"));
        }
        if cell.render_toggle {
            lore.push((
                if cell.render {
                    "Render: Visible"
                } else {
                    "Render: Hidden"
                },
                if cell.render { "green" } else { "dark_gray" },
            ));
            lore.push(("Right-click: Toggle Visibility", "aqua"));
        }
        let icon_item = if !cell.active {
            "minecraft:gray_stained_glass_pane"
        } else if cosmetic_mode {
            "minecraft:pink_stained_glass_pane"
        } else {
            "minecraft:light_gray_stained_glass_pane"
        };
        items[slot_idx] = named_item(
            host,
            icon_item,
            &title,
            if cell.active { "white" } else { "dark_gray" },
            &lore,
        );
    }

    let filler = named_item(host, "minecraft:gray_stained_glass_pane", " ", "gray", &[]);
    for slot in &mut items[layout.ctrl_start..total_menu_slots] {
        *slot = filler.clone();
    }

    if layout.total_pages > 1 {
        let page_text = format!("Page {} / {}", layout.page + 1, layout.total_pages);
        if layout.page > 0 {
            items[layout.prev_slot] = named_item(
                host,
                "minecraft:arrow",
                "Previous Page",
                "yellow",
                &[(&page_text, "gray")],
            );
        }
        if layout.page + 1 < layout.total_pages {
            items[layout.next_slot] = named_item(
                host,
                "minecraft:arrow",
                "Next Page",
                "yellow",
                &[(&page_text, "gray")],
            );
        }
    }

    if any_cosmetic {
        let label = if cosmetic_mode {
            "Cosmetics: ON"
        } else {
            "Cosmetics: OFF"
        };
        items[layout.cosmetic_slot] = named_item(
            host,
            "minecraft:armor_stand",
            label,
            if cosmetic_mode { "light_purple" } else { "gray" },
            &[("Click to switch Equipment / Cosmetic slots", "gray")],
        );
    }

    if any_render_toggle {
        let label = if visibility_mode {
            "Visibility Toggle Mode: ON"
        } else {
            "Visibility Toggle Mode: OFF"
        };
        items[layout.visibility_slot] = named_item(
            host,
            "minecraft:ender_eye",
            label,
            if visibility_mode { "aqua" } else { "gray" },
            &[
                ("Click to toggle visibility mode", "gray"),
                ("Or right-click any Curio slot directly", "gray"),
            ],
        );
    }

    items
}

impl MenuState {
    pub fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if !matches!(event.action, KeyAction::Press) {
            return;
        }
        let Some((key, mods)) = host.mod_key("curios", KEY_ID) else {
            return;
        };
        if event.key != key || (mods.bits != 0 && (event.modifiers & 7) != mods.bits) {
            return;
        }
        let own_inventory = host
            .observed_screen_id()
            .is_some_and(|s| s.id == "inventory")
            && host.screen_title().is_none();
        let in_curios_menu = host
            .screen_title()
            .is_some_and(|t| t == "Curios" || t.starts_with("Curios ") || t.starts_with("Curios -"));
        if !(host.playing() || own_inventory || in_curios_menu) {
            return;
        }
        if let Err(e) =
            host.send_payload_to_server(&PayloadId(OPEN_CHANNEL.into()), PayloadBytes(Vec::new()))
        {
            eprintln!("[curios] open: {e:?}");
        }
    }

    pub fn server_tick(&self, host: &mut dyn ServerHost) {
        let opens = std::mem::take(&mut *lock(&self.opens));
        for uuid in opens {
            self.toggle_or_open(host, uuid);
        }
    }

    fn toggle_or_open(&self, host: &mut dyn ServerHost, uuid: u128) {
        let Some(player) = host.player(uuid) else {
            return;
        };
        if let Some(open) = lock(&self.menus).get(&uuid).cloned()
            && player
                .container_menu(host)
                .is_some_and(|m| m.container_id(host) == Some(open.window))
        {
            host.close_menu(uuid);
            lock(&self.menus).remove(&uuid);
            return;
        }
        self.open(host, uuid, 0, false, false);
    }

    fn open(
        &self,
        host: &mut dyn ServerHost,
        uuid: u128,
        page: usize,
        cosmetic_mode: bool,
        visibility_mode: bool,
    ) {
        let Some(player) = host.player(uuid) else {
            return;
        };
        let entity = player.entity();
        let Some(access) = access::lookup(host, entity) else {
            let _ = player.action_bar(host, Text::literal("No Curios slots available"));
            return;
        };
        let Ok((cells, any_cosmetic, any_render_toggle)) =
            access.owner_view_collect(cosmetic_mode)
        else {
            return;
        };
        if cells.is_empty() {
            let _ = player.action_bar(host, Text::literal("No Curios slots available"));
            return;
        }
        let max_per_page = config::server().max_slots_per_page;
        let layout = MenuLayout::compute(cells.len(), page, max_per_page);
        let title = menu_title(cosmetic_mode, layout.page, layout.total_pages);
        let items = build_menu_items(
            host,
            &cells,
            &layout,
            cosmetic_mode,
            visibility_mode,
            any_cosmetic,
            any_render_toggle,
        );
        match host.open_menu(
            uuid,
            layout.total_rows,
            Text::literal(title.clone()),
            items,
            MenuReplace::CloseFirst,
        ) {
            Ok(Some(window)) => {
                lock(&self.menus).insert(
                    uuid,
                    OpenMenuState {
                        window,
                        page: layout.page,
                        cosmetic_mode,
                        visibility_mode,
                        rows: layout.total_rows,
                        title,
                    },
                );
            }
            Ok(None) => {}
            Err(e) => eprintln!("[curios] open_menu: {e:?}"),
        }
    }

    pub fn menu_closed(&self, event: &MenuClosedEvent) {
        let mut menus = lock(&self.menus);
        if menus.get(&event.uuid).is_some_and(|m| m.window == event.window) {
            menus.remove(&event.uuid);
        }
    }

    pub fn menu_clicked(&self, host: &mut dyn ServerHost, event: &MenuClickedEvent) {
        let Some(mut state) = lock(&self.menus)
            .get(&event.uuid)
            .filter(|m| m.window == event.window)
            .cloned()
        else {
            return;
        };
        if !matches!(event.mode, 0 | 1) {
            return;
        }
        let Some(player) = host.player(event.uuid) else {
            return;
        };
        let entity = player.entity();
        let Some(access) = access::lookup(host, entity) else {
            host.close_menu(event.uuid);
            return;
        };
        let Ok((cells, any_cosmetic, any_render_toggle)) =
            access.owner_view_collect(state.cosmetic_mode)
        else {
            return;
        };
        let max_per_page = config::server().max_slots_per_page;
        let layout = MenuLayout::compute(cells.len(), state.page, max_per_page);
        state.page = layout.page;

        let menu_size = state.rows as usize * 9;
        let mut message: Option<&str> = None;

        if let Ok(slot_idx) = usize::try_from(event.slot)
            && slot_idx < menu_size
        {
            if slot_idx == layout.prev_slot && layout.total_pages > 1 && state.page > 0 {
                state.page -= 1;
            } else if slot_idx == layout.next_slot
                && layout.total_pages > 1
                && state.page + 1 < layout.total_pages
            {
                state.page += 1;
            } else if slot_idx == layout.cosmetic_slot && any_cosmetic {
                state.cosmetic_mode = !state.cosmetic_mode;
            } else if slot_idx == layout.visibility_slot && any_render_toggle {
                state.visibility_mode = !state.visibility_mode;
            } else if slot_idx < layout.page_len {
                let cell = &cells[layout.start + slot_idx];
                if event.button == 1 || state.visibility_mode {
                    if cell.render_toggle {
                        match lifetime::flags(
                            host,
                            entity,
                            &cell.slot_id,
                            cell.index,
                            cell.active,
                            !cell.render,
                        ) {
                            Ok(true) => {
                                message = Some(if !cell.render {
                                    "Curio visibility: Visible"
                                } else {
                                    "Curio visibility: Hidden"
                                });
                            }
                            Ok(false) => {}
                            Err(e) => eprintln!("[curios] flags: {e:?}"),
                        }
                    }
                } else if !(state.cosmetic_mode && !cell.add_cosmetic) && cell.stack.is_some() {
                    let (inv, complete) = player_inventory(host, player);
                    let room = !complete || inv.iter().any(Option::is_none);
                    if !room {
                        message = Some("No room in your inventory");
                    } else {
                        match lifetime::extract(
                            host,
                            entity,
                            &cell.slot_id,
                            cell.index,
                            state.cosmetic_mode,
                            u32::MAX,
                            Mode::Commit,
                            |_| u32::MAX,
                        ) {
                            Ok(Some(taken)) => {
                                if !give(host, player, taken.clone()) {
                                    let rest = lifetime::insert(
                                        host,
                                        entity,
                                        &cell.slot_id,
                                        cell.index,
                                        state.cosmetic_mode,
                                        &taken,
                                        taken.count(),
                                        Mode::Commit,
                                    )
                                    .ok()
                                    .flatten();
                                    if let Some(leftover) = rest {
                                        drop_at(host, player, leftover);
                                    }
                                    message = Some("No room in your inventory");
                                }
                            }
                            Ok(None) => {
                                message = Some("Cannot unequip this curio");
                            }
                            Err(e) => eprintln!("[curios] extract: {e:?}"),
                        }
                    }
                }
            }
        } else if let Some(s) = inventory_slot(menu_size, event.slot) {
            let s_idx = s as usize;
            let (inv, complete) = player_inventory(host, player);
            let room = !complete || inv.iter().any(Option::is_none);
            if let Some(stack) = inv.get(s_idx).and_then(Clone::clone) {
                let split = stack.clone().split(1);
                if let Some(single) = split.taken {
                    let allow_swap = stack.count() == 1 || room;
                    match lifetime::equip_from_inventory(
                        host,
                        entity,
                        &single,
                        state.cosmetic_mode,
                        allow_swap,
                    ) {
                        Ok(InventoryEquipResult::Equipped(equipped)) => {
                            if stack.count() == 1 {
                                if let Err(e) = player.set_inventory_slot(host, s, equipped.old) {
                                    eprintln!("[curios] set_inventory_slot {s}: {e:?}");
                                }
                            } else {
                                if let Err(e) = player.set_inventory_slot(host, s, split.remainder)
                                {
                                    eprintln!("[curios] set_inventory_slot {s}: {e:?}");
                                }
                                if let Some(old) = equipped.old
                                    && !give(host, player, old.clone())
                                {
                                    drop_at(host, player, old);
                                }
                            }
                            let _ = player.play_sound(
                                host,
                                "minecraft:item.armor.equip_generic",
                                SoundSource::Players,
                                1.0,
                                1.0,
                            );
                        }
                        Ok(InventoryEquipResult::Rejected { room_blocked }) => {
                            message = Some(if room_blocked {
                                "No room in your inventory"
                            } else {
                                "That doesn't go in an active Curios slot"
                            });
                        }
                        Err(e) => eprintln!("[curios] equip_from_inventory: {e:?}"),
                    }
                }
            }
        } else {
            return;
        }

        if let Some(m) = message {
            let _ = player.action_bar(host, Text::literal(m));
        }

        self.refresh_open(host, event.uuid, state);
    }

    fn refresh_open(&self, host: &mut dyn ServerHost, uuid: u128, mut state: OpenMenuState) {
        let Some(player) = host.player(uuid) else {
            return;
        };
        let Some(access) = access::lookup(host, player.entity()) else {
            host.close_menu(uuid);
            lock(&self.menus).remove(&uuid);
            return;
        };
        let Ok((cells, any_cosmetic, any_render_toggle)) =
            access.owner_view_collect(state.cosmetic_mode)
        else {
            return;
        };
        if cells.is_empty() {
            host.close_menu(uuid);
            lock(&self.menus).remove(&uuid);
            return;
        }
        let layout = MenuLayout::compute(cells.len(), state.page, config::server().max_slots_per_page);
        state.page = layout.page;
        let next_title = menu_title(state.cosmetic_mode, layout.page, layout.total_pages);
        let items = build_menu_items(
            host,
            &cells,
            &layout,
            state.cosmetic_mode,
            state.visibility_mode,
            any_cosmetic,
            any_render_toggle,
        );
        if layout.total_rows != state.rows || next_title != state.title {
            match host.open_menu(
                uuid,
                layout.total_rows,
                Text::literal(next_title.clone()),
                items,
                MenuReplace::InPlace,
            ) {
                Ok(Some(window)) => {
                    state.window = window;
                    state.rows = layout.total_rows;
                    state.title = next_title;
                    lock(&self.menus).insert(uuid, state);
                }
                Ok(None) => {
                    lock(&self.menus).remove(&uuid);
                }
                Err(e) => eprintln!("[curios] reopen in-place: {e:?}"),
            }
        } else {
            if let Err(e) = host.menu_set_items(uuid, state.window, items) {
                eprintln!("[curios] menu_set_items: {e:?}");
            }
            lock(&self.menus).insert(uuid, state);
        }
    }

    pub fn right_click_item(
        &self,
        host: mod_api::HostSide<'_>,
        event: &mut RightClickItemEvent<'_>,
    ) -> Flow {
        let click = event.click;
        let equipped = match host {
            mod_api::HostSide::Server(host) => {
                let Some(player) = host.player(click.player) else {
                    return Flow::Continue;
                };
                let entity = player.entity();
                if access::lookup(host, entity).is_none() {
                    return Flow::Continue;
                }
                let creative = player.is_creative(&*host).unwrap_or(false);
                let hand_slot = match click.hand {
                    Hand::Main => player.selected_slot(&*host).map(|s| s as u32),
                    Hand::Off => Some(40),
                };
                let Some(hand_slot) = hand_slot else {
                    return Flow::Continue;
                };
                let mut hand_stack = Some(click.stack.clone());
                match lifetime::equip_from_use(host, entity, &mut hand_stack, creative) {
                    Ok(true) => {
                        if let Err(e) = player.set_inventory_slot(host, hand_slot, hand_stack) {
                            eprintln!("[curios] right_click set_inventory_slot: {e:?}");
                            return Flow::Continue;
                        }
                        let _ = player.play_sound(
                            host,
                            "minecraft:item.armor.equip_generic",
                            SoundSource::Players,
                            1.0,
                            1.0,
                        );
                        true
                    }
                    _ => false,
                }
            }
            mod_api::HostSide::Client(host) => {
                let Some(player) = host.local_player() else {
                    return Flow::Continue;
                };
                let entity = player.entity();
                let Some(inv) = sync::client_inventory(host, Holder::Player(click.player)) else {
                    return Flow::Continue;
                };
                let matching = sync::matching_player_slots(host, Some(&entity), click.stack);
                if matching.is_empty() {
                    return Flow::Continue;
                }
                let matching_ids: Vec<&str> = matching.iter().map(|s| s.id.as_str()).collect();
                let mut can = false;
                for g in &inv.groups {
                    if !matching_ids.contains(&g.slot.id.as_str()) {
                        continue;
                    }
                    for (i, c) in g.cells.iter().enumerate() {
                        if !c.active {
                            continue;
                        }
                        let ctx = c.context(&g.slot.id, i, false);
                        if extensions::can_equip_from_use(host, entity, ctx, click.stack) {
                            can = true;
                            break;
                        }
                    }
                    if can {
                        break;
                    }
                }
                can
            }
        };
        if !equipped {
            return Flow::Continue;
        }
        *event.cancellation_result = InteractionResult::Success;
        Flow::Cancel
    }
}

impl access::Access {
    fn owner_view_collect(&self, cosmetic_mode: bool) -> Result<(Vec<VisibleCell>, bool, bool), access::Error> {
        self.with_inventory(|inv| collect_visible(inv, cosmetic_mode))
    }
}
