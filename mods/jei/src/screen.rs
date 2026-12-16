use crate::{
    Runtime,
    bookmarks::{self, Bookmark, BookmarkBarFrame, BookmarkKind, BookmarkList},
    recipes::{RecipeViewerFrame, RecipeViewerState, SortMode, ViewerSlotDraw, ViewerTab, inside},
    request_refresh,
};
use mod_api::{*, serde_json::Value};
use std::cell::Cell;
use std::sync::{Arc, LazyLock, Mutex};

const SHIFT_MOD: u32 = 1;
const CTRL_MOD: u32 = 2;
const SEARCH_HISTORY_MAX: usize = 32;

thread_local! {
    static COLLECTING: Cell<bool> = const { Cell::new(false) };
}

/// Suppress JEI tooltip hints while the native catalog is collecting search tooltip lines.
pub fn set_collecting(active: bool) {
    COLLECTING.set(active);
}

#[derive(Clone, Copy, Debug)]
struct BookmarkDrag {
    from: usize,
    moved: bool,
}

struct Overlay {
    text: String,
    cursor: usize,
    select_all: bool,
    history: Vec<String>,
    history_index: Option<usize>,
    focus: bool,
    swallow_next_char: bool,
    page: usize,
    pages: usize,
    bounds: Option<[f32; 4]>,
    runtime: Option<Arc<Runtime>>,
    mod_owner: Option<String>,
    dirty: bool,
    indices: Vec<usize>,
    cells: Vec<(usize, f32, f32)>,
    hidden: bool,
    show_bookmarks: bool,
    hints: bool,
    sort: SortMode,
    bookmarks: BookmarkList,
    in_world: bool,
    bookmark_page: usize,
    bookmark_bar: Option<BookmarkBarFrame>,
    bookmark_drag: Option<BookmarkDrag>,
    viewer: RecipeViewerState,
    transfers: Option<TransferButtons>,
}

impl Default for Overlay {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            select_all: false,
            history: Vec::new(),
            history_index: None,
            focus: false,
            swallow_next_char: false,
            page: 0,
            pages: 1,
            bounds: None,
            runtime: None,
            mod_owner: None,
            dirty: false,
            indices: Vec::new(),
            cells: Vec::new(),
            hidden: false,
            show_bookmarks: true,
            hints: true,
            sort: SortMode::Mod,
            bookmarks: BookmarkList::default(),
            in_world: false,
            bookmark_page: 0,
            bookmark_bar: None,
            bookmark_drag: None,
            viewer: RecipeViewerState::default(),
            transfers: None,
        }
    }
}

static GUI: LazyLock<Mutex<Overlay>> = LazyLock::new(Default::default);

pub struct Frame {
    pub slots: Vec<(usize, f32, f32)>,
    pub fluid_slots: Vec<(usize, f32, f32)>,
    pub bounds: [f32; 4],
    pub text: String,
    pub focused: bool,
    pub page: usize,
    pub pages: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TooltipTarget {
    ItemHandle(usize),
    FluidIndex(usize),
    BookmarkItem { handle: Option<usize>, id: String },
    BookmarkFluid { fluid_index: Option<usize>, id: String },
    ViewerSlot(ViewerSlotDraw),
    ViewerTab(ViewerTab),
}

pub struct OverlayFrame {
    pub grid: Option<Frame>,
    pub hovered_grid_slot: Option<[f32; 4]>,
    pub search_cursor: usize,
    pub search_selected: bool,
    pub sort: SortMode,
    pub total_filtered: usize,
    pub hidden: bool,
    pub bookmarks: Option<BookmarkBarFrame>,
    pub viewer: Option<RecipeViewerFrame>,
    pub tooltip: Option<TooltipTarget>,
}

pub fn runtime() -> Option<Arc<Runtime>> {
    GUI.lock().unwrap().runtime.clone()
}

pub fn is_bookmarked(kind: BookmarkKind, id: &str, components: &Value) -> bool {
    GUI.lock().unwrap().bookmarks.contains(kind, id, components)
}

pub fn hints_enabled() -> bool {
    GUI.lock().unwrap().hints
}

/// Open the live recipe viewer for recipes producing `id` (JEI OUTPUT focus).
pub fn show_item_recipes(id: &str) -> bool {
    let mut gui = GUI.lock().unwrap();
    let Some(rt) = gui.runtime.clone() else { return false };
    gui.viewer.open_recipes(&rt, Bookmark::item(id, Value::Null))
}

/// A catalog from a previous inventory is insufficient. The native Post
/// hook must have reached this screen since it opened.
pub fn mod_screen_ready(owner: &str) -> bool {
    let gui = GUI.lock().unwrap();
    gui.mod_owner.as_deref() == Some(owner) && gui.runtime.is_some()
}

pub fn mod_screen_viewer_open(owner: &str) -> bool {
    let gui = GUI.lock().unwrap();
    gui.mod_owner.as_deref() == Some(owner) && gui.viewer.is_open()
}

#[doc(hidden)]
pub fn mod_screen_frame(
    owner: &str, width: f32, height: f32, mouse: [f32; 2], tick_sec: u64,
) -> Option<OverlayFrame> {
    let mut gui = GUI.lock().unwrap();
    gui.runtime.as_ref()?;
    if gui.mod_owner.as_deref() != Some(owner) {
        gui.viewer.close();
        gui.mod_owner = Some(owner.to_owned());
        gui.bounds = None;
        gui.cells.clear();
        gui.bookmark_bar = None;
        gui.focus = false;
    }
    if !gui.viewer.is_open() { return None; }
    Some(gui.layout_full(0., width, width, height, &[], mouse, tick_sec))
}

/// Hit-test the most recently rendered page in scaled GUI coordinates.
pub fn item_under_mouse<R>(mouse: [f32; 2], read: impl FnOnce(&crate::Item) -> R) -> Option<R> {
    let (rt, index, _) = pick(mouse)?;
    Some(read(rt.items.get(index)?))
}

pub fn fluid_under_mouse<R>(mouse: [f32; 2], read: impl FnOnce(&crate::Fluid) -> R) -> Option<R> {
    let (rt, index, _) = pick(mouse)?;
    Some(read(rt.fluids.get(index.checked_sub(rt.items.len())?)?))
}

pub(super) fn pick(mouse: [f32; 2]) -> Option<(Arc<Runtime>, usize, [f32; 4])> {
    let gui = GUI.lock().unwrap();
    let rt = gui.runtime.clone()?;
    if let Some((index, area)) = gui.hit(mouse) {
        return Some((rt, index, area));
    }
    if let Some(bar) = &gui.bookmark_bar {
        if let Some(cell) = bar.cell_at(mouse) {
            if let Some(index) = cell.catalog_index {
                return Some((rt, index, [cell.x - 1.0, cell.y - 1.0, 18.0, 18.0]));
            }
        }
    }
    None
}

/// Read the full filtered list, including entries outside the current page.
pub fn filtered_items<R>(read: impl FnOnce(&Runtime, &[usize]) -> R) -> Option<R> {
    let (runtime, text, sort) = {
        let gui = GUI.lock().unwrap();
        (gui.runtime.clone()?, gui.text.clone(), gui.sort)
    };
    let indices = runtime.filtered_sorted(&text, sort);
    Some(read(&runtime, &indices))
}

pub fn install(runtime: Runtime) {
    crate::ghost::cancel();
    let mut gui = GUI.lock().unwrap();
    gui.mod_owner = None;
    gui.runtime = Some(Arc::new(runtime));
    gui.transfers = None;
    gui.viewer.last_frame = None;
    gui.cells.clear();
    gui.dirty = true;
    gui.page = 0;
}

pub fn stop() {
    crate::ghost::cancel();
    let old = {
        let mut gui = GUI.lock().unwrap();
        gui.bounds = None;
        gui.focus = false;
        gui.bookmark_bar = None;
        gui.bookmark_drag = None;
        gui.viewer.close();
        gui.mod_owner = None;
        gui.runtime.take()
    };
    if let Some(rt) = old {
        for p in &rt.plugins {
            p.on_runtime_unavailable();
        }
    }
}

pub fn frame(right: f32, width: f32, height: f32, excluded: &[[f32; 4]]) -> Option<Frame> {
    GUI.lock().unwrap().layout(right, width, height, excluded)
}

pub fn overlay_frame(
    left: f32,
    right: f32,
    width: f32,
    height: f32,
    excluded: &[[f32; 4]],
    mouse: [f32; 2],
    tick_sec: u64,
) -> OverlayFrame {
    let mut gui = GUI.lock().unwrap();
    if gui.mod_owner.take().is_some() { gui.viewer.close(); }
    gui.layout_full(left, right, width, height, excluded, mouse, tick_sec)
}

fn tag_to_json(tag: &Tag) -> Value {
    match tag {
        Tag::End => Value::Null,
        Tag::Byte(n) => (*n).into(),
        Tag::Short(n) => (*n).into(),
        Tag::Int(n) => (*n).into(),
        Tag::Long(n) => (*n).into(),
        Tag::Float(n) => f32::from_bits(*n).into(),
        Tag::Double(n) => f64::from_bits(*n).into(),
        Tag::String(s) => s.to_string_lossy().to_string().into(),
        Tag::List(list) => Value::Array(list.iter().map(tag_to_json).collect()),
        Tag::Compound(map) => Value::Object(
            map.iter().map(|(k, v)| (k.to_string_lossy().to_string(), tag_to_json(v))).collect(),
        ),
        Tag::ByteArray(a) => a.clone().into(),
        Tag::IntArray(a) => a.clone().into(),
        Tag::LongArray(a) => a.clone().into(),
    }
}

fn components_to_json(components: Option<&Components>) -> Value {
    match components {
        Some(c) => Value::Object(
            c.as_nbt().iter().map(|(k, v)| (k.to_string_lossy().to_string(), tag_to_json(v))).collect(),
        ),
        None => Value::Null,
    }
}

fn styled_line(text: String, color: &str) -> (Text, u32) {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some(color.to_owned());
    (Text::literal(text).with_style(style), u32::MAX)
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

impl Overlay {
    fn sync_from_host(&mut self, host: &dyn ClientHost) {
        if !self.in_world {
            return;
        }
        if let Some(v) = host.setting_bool("bookmarks") {
            self.show_bookmarks = v;
        }
        if let Some(v) = host.setting_bool("hints") {
            self.hints = v;
        }
        if let Some(v) = host.setting_choice("sort") {
            let next = SortMode::from_choice(v);
            if next != self.sort {
                self.sort = next;
                self.dirty = true;
            }
        }
    }

    fn save_bookmarks(&self, host: Option<&dyn ClientHost>) {
        if self.in_world {
            if let Some(h) = host {
                self.bookmarks.save_to_host(h);
            }
        }
    }

    fn hit(&self, [x, y]: [f32; 2]) -> Option<(usize, [f32; 4])> {
        self.bounds?;
        self.cells.iter().find_map(|&(i, a, b)| {
            ((a - 1.0..a + 17.0).contains(&x) && (b - 1.0..b + 17.0).contains(&y))
                .then_some((i, [a - 1.0, b - 1.0, 18.0, 18.0]))
        })
    }

    fn bookmark_for_catalog_index(&self, idx: usize) -> Option<Bookmark> {
        let rt = self.runtime.as_ref()?;
        if let Some(item) = rt.items.get(idx) {
            Some(Bookmark::item(item.id.clone(), item.components.clone()))
        } else {
            let fluid = rt.fluids.get(idx.checked_sub(rt.items.len())?)?;
            Some(Bookmark::fluid(fluid.id.clone(), fluid.components.clone()))
        }
    }

    fn target_under_mouse(&self, host: &dyn ClientHost, mouse: [f32; 2]) -> Option<Bookmark> {
        if let Some(frame) = &self.viewer.last_frame {
            if let Some(slot) = frame.slot_at(mouse) {
                return slot.ingredient.as_ref().map(|ing| ing.to_bookmark());
            }
            if frame.contains(mouse) {
                return None;
            }
        }
        if let Some(bar) = &self.bookmark_bar {
            if let Some(cell) = bar.cell_at(mouse) {
                if let Some(bm) = self.bookmarks.get(cell.bookmark_index) {
                    return Some(bm.clone());
                }
            }
        }
        if let Some((idx, _)) = self.hit(mouse) {
            return self.bookmark_for_catalog_index(idx);
        }
        let key = host.screen_hovered_item()?;
        let id = key.id(host);
        if id.is_empty() || id == "minecraft:air" {
            return None;
        }
        Some(Bookmark::item(id, Value::Null))
    }

    fn layout(&mut self, right: f32, width: f32, height: f32, excluded: &[[f32; 4]]) -> Option<Frame> {
        self.bounds = None;
        if self.hidden {
            self.cells.clear();
            self.focus = false;
            return None;
        }
        let runtime = self.runtime.as_ref()?;
        let cols = (((width - right - 4.0) / 18.0) as usize).min(9);
        let rows = (((height - 44.0) / 18.0) as usize).min(16);
        if cols < 2 || rows == 0 {
            self.focus = false;
            self.cells.clear();
            return None;
        }
        let w = cols as f32 * 18.0;
        let x = width - w - 2.0;
        let mut cells = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let left = x + 18.0 * col as f32;
                let top = 22.0 + 18.0 * row as f32;
                if !excluded.iter().any(|&[a, b, c, d]| left < a + c && left + 18.0 > a && top < b + d && top + 18.0 > b) {
                    cells.push((left + 1.0, top + 1.0));
                }
            }
        }
        if cells.is_empty() {
            self.focus = false;
            self.cells.clear();
            return None;
        }
        if self.dirty {
            self.indices = crate::search::filter_sorted(runtime, &self.text, self.sort);
            self.dirty = false;
        }
        self.pages = self.indices.len().div_ceil(cells.len()).max(1);
        self.page = self.page.min(self.pages - 1);
        self.cells = self.indices.iter().skip(self.page * cells.len()).zip(cells)
            .map(|(&i, (x, y))| (i, x, y)).collect();
        let mut slots = Vec::new();
        let mut fluid_slots = Vec::new();
        for &(i, x, y) in &self.cells {
            if let Some(item) = runtime.items.get(i) {
                slots.push((item.handle, x, y));
            } else {
                fluid_slots.push((i - runtime.items.len(), x, y));
            }
        }
        let bounds = [x, 2.0, w, height - 4.0];
        self.bounds = Some(bounds);
        Some(Frame {
            slots,
            fluid_slots,
            bounds,
            text: self.text.clone(),
            focused: self.focus,
            page: self.page + 1,
            pages: self.pages,
        })
    }

    fn layout_full(
        &mut self,
        left: f32,
        right: f32,
        width: f32,
        height: f32,
        excluded: &[[f32; 4]],
        mouse: [f32; 2],
        tick_sec: u64,
    ) -> OverlayFrame {
        let viewer_only = self.mod_owner.is_some();
        let grid = if viewer_only { None } else { self.layout(right, width, height, excluded) };
        let rt_clone = self.runtime.clone();
        let bookmarks = if !viewer_only && !self.hidden && self.show_bookmarks {
            if let Some(rt) = rt_clone.as_deref() {
                let drag_from = self.bookmark_drag.map(|d| d.from);
                bookmarks::layout_bar(
                    &self.bookmarks,
                    rt,
                    left,
                    height,
                    excluded,
                    &mut self.bookmark_page,
                    mouse,
                    drag_from,
                )
            } else {
                None
            }
        } else {
            None
        };
        self.bookmark_bar = bookmarks.clone();

        let viewer = if viewer_only || !self.hidden {
            if let Some(rt) = rt_clone.as_deref() {
                self.viewer.layout(rt, width, height, mouse, tick_sec)
            } else {
                None
            }
        } else {
            None
        };

        let hovered_grid_slot = if viewer.as_ref().is_some_and(|v| v.contains(mouse)) {
            None
        } else {
            self.hit(mouse).map(|(_, rect)| rect)
        };

        let tooltip = if let Some(v) = &viewer {
            if let Some(slot) = &v.hovered_slot {
                slot.ingredient.as_ref().map(|_| TooltipTarget::ViewerSlot(slot.clone()))
            } else if let Some(tab) = &v.hovered_tab {
                Some(TooltipTarget::ViewerTab(tab.clone()))
            } else if v.contains(mouse) {
                None
            } else {
                self.side_tooltip(mouse, &bookmarks)
            }
        } else {
            self.side_tooltip(mouse, &bookmarks)
        };

        OverlayFrame {
            grid,
            hovered_grid_slot,
            search_cursor: self.cursor.min(self.text.chars().count()),
            search_selected: self.select_all && self.focus && !self.text.is_empty(),
            sort: self.sort,
            total_filtered: self.indices.len(),
            hidden: self.hidden,
            bookmarks,
            viewer,
            tooltip,
        }
    }

    fn side_tooltip(&self, mouse: [f32; 2], bookmarks: &Option<BookmarkBarFrame>) -> Option<TooltipTarget> {
        if let Some(bar) = bookmarks {
            if let Some(cell) = bar.cell_at(mouse) {
                return Some(match cell.kind {
                    BookmarkKind::Item => TooltipTarget::BookmarkItem { handle: cell.handle, id: cell.id.clone() },
                    BookmarkKind::Fluid => TooltipTarget::BookmarkFluid { fluid_index: cell.fluid_index, id: cell.id.clone() },
                });
            }
        }
        let rt = self.runtime.as_ref()?;
        let (idx, _) = self.hit(mouse)?;
        if let Some(item) = rt.items.get(idx) {
            Some(TooltipTarget::ItemHandle(item.handle))
        } else {
            idx.checked_sub(rt.items.len()).map(TooltipTarget::FluidIndex)
        }
    }

    fn turn(&mut self, next: bool) {
        self.page = (self.page + if next { 1 } else { self.pages - 1 }) % self.pages;
    }

    fn turn_bookmark_page(&mut self, next: bool) {
        let Some(bar) = &self.bookmark_bar else { return; };
        if bar.pages <= 1 {
            return;
        }
        self.bookmark_page = (self.bookmark_page + if next { 1 } else { bar.pages - 1 }) % bar.pages;
    }

    fn record_history(&mut self) {
        let trimmed = self.text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == trimmed) {
            return;
        }
        if self.history.len() >= SEARCH_HISTORY_MAX {
            self.history.remove(0);
        }
        self.history.push(trimmed.to_owned());
        self.history_index = None;
    }

    fn changed(&mut self) {
        self.page = 0;
        self.dirty = true;
        self.select_all = false;
        self.history_index = None;
        self.cursor = self.cursor.min(self.text.chars().count());
    }

    #[cfg(test)]
    fn click(&mut self, [mx, my]: [f32; 2], button: i32) -> Flow {
        self.click_with_mods([mx, my], button, 0, None)
    }

    fn click_with_mods(
        &mut self,
        mouse: [f32; 2],
        button: i32,
        modifiers: u32,
        host: Option<&dyn ClientHost>,
    ) -> Flow {
        let [mx, my] = mouse;
        self.focus = false;
        self.select_all = false;

        // 1. Recipe viewer modal takes priority.
        if let Some(frame) = self.viewer.last_frame.clone() {
            if frame.contains(mouse) {
                if button == 0 && inside(mouse, frame.close_rect) {
                    self.viewer.close();
                    return Flow::Cancel;
                }
                if button == 0 && inside(mouse, frame.back_rect) {
                    self.viewer.back();
                    return Flow::Cancel;
                }
                if button == 0 && inside(mouse, frame.prev_rect) {
                    self.viewer.turn_page(false, frame.pages);
                    return Flow::Cancel;
                }
                if button == 0 && inside(mouse, frame.next_rect) {
                    self.viewer.turn_page(true, frame.pages);
                    return Flow::Cancel;
                }
                if button == 0 && inside(mouse, frame.title_rect) {
                    if let Some(rt) = self.runtime.clone() {
                        self.viewer.open_category(&rt, &frame.category_id);
                    }
                    return Flow::Cancel;
                }
                if let Some(tab_idx) = frame.tab_at(mouse) {
                    if button == 0 {
                        if let Some(tab) = frame.tabs.get(tab_idx) {
                            self.viewer.select_tab(tab.index);
                        }
                    }
                    return Flow::Cancel;
                }
                if let Some(slot) = frame.slot_at(mouse) {
                    if let Some(ing) = &slot.ingredient {
                        if let Some(rt) = self.runtime.clone() {
                            let bm = ing.to_bookmark();
                            if button == 0 {
                                self.viewer.open_recipes(&rt, bm);
                            } else if button == 1 {
                                self.viewer.open_uses(&rt, bm);
                            }
                        }
                    }
                    return Flow::Cancel;
                }
                return Flow::Cancel;
            }
            // Click outside recipe viewer: if not on sidebars, dismiss viewer cleanly.
            let on_right = self.bounds.is_some_and(|r| inside(mouse, r));
            let on_left = self.bookmark_bar.as_ref().is_some_and(|b| inside(mouse, b.bounds));
            if !on_right && !on_left {
                self.viewer.close();
                return Flow::Cancel;
            }
        }

        // 2. Bookmark bar clicks.
        if let Some(bar) = self.bookmark_bar.clone() {
            if inside(mouse, bar.bounds) {
                if button == 0 {
                    if bar.prev_rect.is_some_and(|r| inside(mouse, r)) {
                        self.turn_bookmark_page(false);
                        return Flow::Cancel;
                    }
                    if bar.next_rect.is_some_and(|r| inside(mouse, r)) {
                        self.turn_bookmark_page(true);
                        return Flow::Cancel;
                    }
                }
                if let Some(cell) = bar.cell_at(mouse) {
                    let idx = cell.bookmark_index;
                    match button {
                        0 if modifiers & SHIFT_MOD != 0 => {
                            if self.bookmarks.remove(idx).is_some() {
                                self.save_bookmarks(host);
                            }
                        }
                        2 => {
                            if self.bookmarks.remove(idx).is_some() {
                                self.save_bookmarks(host);
                            }
                        }
                        0 => {
                            self.bookmark_drag = Some(BookmarkDrag { from: idx, moved: false });
                        }
                        1 => {
                            if let (Some(rt), Some(bm)) = (self.runtime.clone(), self.bookmarks.get(idx).cloned()) {
                                self.viewer.open_uses(&rt, bm);
                            }
                        }
                        _ => {}
                    }
                    return Flow::Cancel;
                }
            }
        }

        // 3. Right-side ingredient grid clicks.
        let Some([x, y, w, h]) = self.bounds else {
            return Flow::Continue;
        };
        if !(x..x + w).contains(&mx) {
            return Flow::Continue;
        }
        if (y + h - 18.0..y + h).contains(&my) {
            self.focus = true;
            self.cursor = self.text.chars().count();
            if button == 1 {
                self.text.clear();
                self.cursor = 0;
                self.changed();
            }
            return Flow::Cancel;
        }
        if (y..y + 18.0).contains(&my) && (mx < x + 18.0 || mx >= x + w - 18.0) {
            self.turn(mx >= x + w - 18.0);
            return Flow::Cancel;
        }
        if let Some((idx, _)) = self.hit(mouse) {
            if let (Some(rt), Some(bm)) = (self.runtime.clone(), self.bookmark_for_catalog_index(idx)) {
                match button {
                    0 => {
                        if self.viewer.open_recipes(&rt, bm) {
                            return Flow::Cancel;
                        }
                    }
                    1 => {
                        if self.viewer.open_uses(&rt, bm) {
                            return Flow::Cancel;
                        }
                    }
                    _ => {}
                }
            }
        }
        Flow::Continue
    }

    fn drag_bookmark(&mut self, mouse: [f32; 2], button: i32, host: Option<&dyn ClientHost>) -> Flow {
        if button != 0 {
            return Flow::Continue;
        }
        let Some(mut drag) = self.bookmark_drag else {
            return Flow::Continue;
        };
        let Some(bar) = &self.bookmark_bar else {
            return Flow::Cancel;
        };
        if let Some(cell) = bar.cell_at(mouse) {
            let to = cell.bookmark_index;
            if to != drag.from && self.bookmarks.move_slot(drag.from, to) {
                drag.from = to;
                drag.moved = true;
                self.bookmark_drag = Some(drag);
                self.save_bookmarks(host);
            }
        }
        Flow::Cancel
    }

    fn release_bookmark(&mut self, button: i32) -> Flow {
        if button != 0 {
            return Flow::Continue;
        }
        let Some(drag) = self.bookmark_drag.take() else {
            return Flow::Continue;
        };
        if !drag.moved {
            if let (Some(rt), Some(bm)) = (self.runtime.clone(), self.bookmarks.get(drag.from).cloned()) {
                self.viewer.open_recipes(&rt, bm);
            }
        }
        Flow::Cancel
    }

    fn typed(&mut self, c: char) -> Flow {
        if self.swallow_next_char {
            self.swallow_next_char = false;
            return Flow::Cancel;
        }
        if !self.focus || c.is_control() {
            return Flow::Continue;
        }
        if self.select_all {
            self.text.clear();
            self.cursor = 0;
            self.select_all = false;
        }
        let byte = char_to_byte(&self.text, self.cursor);
        self.text.insert(byte, c);
        self.cursor += 1;
        self.changed();
        Flow::Cancel
    }

    #[cfg(test)]
    fn key(&mut self, key: &str) -> Flow {
        self.key_with_context(key, 0, None, None)
    }

    fn key_with_context(
        &mut self,
        key: &str,
        modifiers: u32,
        mouse: Option<[f32; 2]>,
        host: Option<&dyn ClientHost>,
    ) -> Flow {
        let ctrl = modifiers & CTRL_MOD != 0;

        // Ctrl+F focuses search bar when overlay is present.
        if ctrl && key == "key.keyboard.f" && self.bounds.is_some() && !self.hidden {
            self.focus = true;
            self.select_all = !self.text.is_empty();
            self.cursor = self.text.chars().count();
            self.swallow_next_char = true;
            return Flow::Cancel;
        }

        if self.focus {
            let len = self.text.chars().count();
            self.cursor = self.cursor.min(len);
            match key {
                "key.keyboard.backspace" => {
                    if self.select_all {
                        self.text.clear();
                        self.cursor = 0;
                        self.changed();
                    } else if self.cursor > 0 {
                        let start = char_to_byte(&self.text, self.cursor - 1);
                        let end = char_to_byte(&self.text, self.cursor);
                        self.text.replace_range(start..end, "");
                        self.cursor -= 1;
                        self.changed();
                    }
                }
                "key.keyboard.delete" => {
                    if self.select_all {
                        self.text.clear();
                        self.cursor = 0;
                        self.changed();
                    } else if self.cursor < len {
                        let start = char_to_byte(&self.text, self.cursor);
                        let end = char_to_byte(&self.text, self.cursor + 1);
                        self.text.replace_range(start..end, "");
                        self.changed();
                    }
                }
                "key.keyboard.left" => {
                    self.select_all = false;
                    self.cursor = self.cursor.saturating_sub(1);
                }
                "key.keyboard.right" => {
                    self.select_all = false;
                    self.cursor = (self.cursor + 1).min(len);
                }
                "key.keyboard.home" => {
                    self.select_all = false;
                    self.cursor = 0;
                }
                "key.keyboard.end" => {
                    self.select_all = false;
                    self.cursor = len;
                }
                "key.keyboard.up" if !self.history.is_empty() => {
                    let next = match self.history_index {
                        None => self.history.len() - 1,
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    self.text = self.history[next].clone();
                    self.cursor = self.text.chars().count();
                    self.page = 0;
                    self.dirty = true;
                    self.select_all = false;
                    self.history_index = Some(next);
                }
                "key.keyboard.down" if !self.history.is_empty() => {
                    match self.history_index {
                        Some(i) if i + 1 < self.history.len() => {
                            let next = i + 1;
                            self.text = self.history[next].clone();
                            self.cursor = self.text.chars().count();
                            self.page = 0;
                            self.dirty = true;
                            self.select_all = false;
                            self.history_index = Some(next);
                        }
                        Some(_) => {
                            self.text.clear();
                            self.cursor = 0;
                            self.page = 0;
                            self.dirty = true;
                            self.select_all = false;
                            self.history_index = None;
                        }
                        None => {}
                    }
                }
                "key.keyboard.a" if ctrl => {
                    self.select_all = !self.text.is_empty();
                    self.cursor = len;
                    self.swallow_next_char = true;
                }
                "key.keyboard.c" if ctrl => {
                    if let Some(h) = host {
                        if !self.text.is_empty() {
                            let _ = h.set_clipboard_text(&self.text);
                        }
                    }
                    self.swallow_next_char = true;
                }
                "key.keyboard.v" if ctrl => {
                    if let Some(h) = host {
                        if let Some(clip) = h.clipboard_text() {
                            let clean: String = clip.chars().filter(|c| !c.is_control()).collect();
                            if !clean.is_empty() {
                                if self.select_all {
                                    self.text.clear();
                                    self.cursor = 0;
                                }
                                let byte = char_to_byte(&self.text, self.cursor);
                                self.text.insert_str(byte, &clean);
                                self.cursor += clean.chars().count();
                                self.changed();
                            }
                        }
                    }
                    self.swallow_next_char = true;
                }
                "key.keyboard.enter" | "key.keyboard.kp.enter" => {
                    self.record_history();
                    self.focus = false;
                    self.select_all = false;
                }
                "key.keyboard.escape" => {
                    self.focus = false;
                    self.select_all = false;
                }
                _ => {}
            }
            return Flow::Cancel;
        }

        // Recipe viewer navigation keys when open.
        if self.viewer.is_open() {
            if key == "key.keyboard.escape" {
                self.viewer.close();
                return Flow::Cancel;
            }
            if key == "key.keyboard.backspace" {
                self.viewer.back();
                return Flow::Cancel;
            }
        }

        // Toggle overlay visibility (default Ctrl+O).
        let (toggle_key, toggle_mods) = host
            .and_then(|h| h.mod_key("jei", "toggle_overlay"))
            .map_or(("key.keyboard.o".to_owned(), CTRL_MOD), |(k, m)| (k, m.bits));
        if key == toggle_key && (modifiers & 7) == (toggle_mods & 7) && self.runtime.is_some() {
            self.hidden = !self.hidden;
            if self.hidden {
                self.focus = false;
                self.viewer.close();
            }
            self.swallow_next_char = true;
            return Flow::Cancel;
        }

        if self.hidden {
            return Flow::Continue;
        }

        let (Some(mouse), Some(h)) = (mouse, host) else {
            return Flow::Continue;
        };

        let recipe_bind = h.mod_key("jei", "recipe")
            .map_or(("key.keyboard.r".to_owned(), 0), |(k, m)| (k, m.bits));
        let uses_bind = h.mod_key("jei", "uses")
            .map_or(("key.keyboard.u".to_owned(), 0), |(k, m)| (k, m.bits));
        let bookmark_bind = h.mod_key("jei", "bookmark")
            .map_or(("key.keyboard.a".to_owned(), 0), |(k, m)| (k, m.bits));

        let matches_bind = |bind: &(String, u32)| key == bind.0 && (modifiers & 7) == (bind.1 & 7);

        if matches_bind(&bookmark_bind) {
            if let Some(target) = self.target_under_mouse(h, mouse) {
                let res = self.bookmarks.toggle(target);
                if res != bookmarks::ToggleResult::Full {
                    self.save_bookmarks(Some(h));
                }
                self.swallow_next_char = true;
                return Flow::Cancel;
            }
        } else if matches_bind(&recipe_bind) {
            if let (Some(rt), Some(target)) = (self.runtime.clone(), self.target_under_mouse(h, mouse)) {
                if self.viewer.open_recipes(&rt, target) {
                    self.swallow_next_char = true;
                    return Flow::Cancel;
                }
            }
        } else if matches_bind(&uses_bind) {
            if let (Some(rt), Some(target)) = (self.runtime.clone(), self.target_under_mouse(h, mouse)) {
                if self.viewer.open_uses(&rt, target) {
                    self.swallow_next_char = true;
                    return Flow::Cancel;
                }
            }
        }

        Flow::Continue
    }
}

#[cfg(test)]
#[test]
fn input_to_grid() {
    let mut runtime = Runtime::default();
    for (index, name) in ["Apple", "Oak", "Oak Leaf", "Oak Wood", "Acacia"].iter().enumerate() {
        runtime.add_item(index, &format!("test:{index}"), serde_json::Value::Null,
            "Test", &[], false, || vec![name.to_string()]);
    }
    runtime.finish();
    let mut gui = Overlay { runtime: Some(Arc::new(runtime)), dirty: true, ..Default::default() };
    let draw = |gui: &mut Overlay| gui.layout(100., 140., 70., &[]).unwrap();
    let first = draw(&mut gui);
    assert_eq!((first.page, first.pages), (1, 3));
    gui.click([110., 60.], 0);
    gui.typed('o');
    gui.typed('a');
    gui.typed('x');
    assert!(draw(&mut gui).slots.is_empty());
    gui.key("key.keyboard.backspace");
    assert_eq!(draw(&mut gui).slots[0].0, 1);
    gui.click([135., 8.], 0);
    let next = draw(&mut gui);
    assert_eq!((next.page, next.pages, next.slots[0].0), (2, 2, 3));
    gui.click([110., 60.], 1);
    assert_eq!(draw(&mut gui).slots[0].0, 0);
    let blocked = gui.layout(100., 140., 70., &[[102., 22., 18., 18.]]).unwrap();
    assert_eq!(blocked.slots, [(0, 121., 23.)]);
    assert_eq!(gui.hit([119., 22.]), None);
    assert_eq!(gui.hit([120., 22.]), Some((0, [120., 22., 18., 18.])));
    assert_eq!(gui.hit([138., 22.]), None);
    assert!(gui.layout(120., 140., 70., &[]).is_none());
    assert!(!gui.focus);
}

#[derive(Default)]
pub struct Mod;

struct TransferButtons {
    menu: MenuRef,
    kind: String,
    category: String,
    cards: Vec<(String, [f32; 4], bool)>,
}

pub(crate) fn preview_transfers(h: &dyn ClientHost, screen: &ScreenView<'_>,
    mut draw: impl FnMut([f32; 4], bool)) {
    let mut gui = GUI.lock().unwrap();
    gui.transfers = None;
    if gui.hidden || !gui.viewer.is_open() { return; }
    let (Some(kind), Some(menu), Some(rt), Some(frame)) =
        (screen.menu, h.screen_menu(), gui.runtime.clone(), gui.viewer.last_frame.as_ref())
        else { return };
    if rt.transfers.is_empty() { return; }
    let category = frame.category_id.clone();
    let mut cards: Vec<_> = frame.cards.iter().map(|c| (c.recipe_id.clone(), c.transfer_rect(), false)).collect();
    drop(gui);
    cards.retain_mut(|(id, rect, active)| {
        *active = match rt.simulate_transfer(h, menu, kind, &category, id, false) {
            Err(crate::transfer::Error::Unsupported) => return false,
            Err(_) => false,
            Ok(()) => true,
        };
        draw(*rect, *active);
        true
    });
    GUI.lock().unwrap().transfers = Some(TransferButtons { menu, kind: kind.into(), category, cards });
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
        crate::transfer::register(r);
        for (id, key, mods, label) in [
            ("recipe", "key.keyboard.r", 0u32, "Show recipes"),
            ("uses", "key.keyboard.u", 0, "Show uses"),
            ("bookmark", "key.keyboard.a", 0, "Bookmark item"),
            ("toggle_overlay", "key.keyboard.o", CTRL_MOD, "Toggle JEI overlay"),
        ] {
            let mut k = KeyRegistration::new(id, key);
            k.label = label.into();
            k.modifiers = ClientModifiers::new(mods);
            r.register_key_mapping(k);
        }
        for setting in [
            SettingSpec::toggle("bookmarks", "Show bookmark bar", true),
            SettingSpec::toggle("hints", "Recipe tooltip hints", true),
            SettingSpec::choice("sort", "Sort items", ["Mod", "Name", "ID"], 0),
        ] {
            if let Err(err) = r.register_setting(setting) {
                cx.refuse(&format!("jei setting registration failed: {err:?}"));
            }
        }
    }

    fn setting_changed(&self, h: &mut dyn ClientHost, e: &mut SettingChangedEvent<'_>) {
        if e.mod_id == "jei" {
            GUI.lock().unwrap().sync_from_host(h);
        }
    }

    fn recipes_received(&self, _: &mut dyn ClientHost, _: &mut RecipesReceivedEvent<'_>) {
        request_refresh();
    }

    fn item_tooltip(&self, h: &dyn ClientHost, e: &mut ItemTooltipEvent<'_>) {
        if COLLECTING.get() {
            return;
        }
        let (rt, hints, marked, counts) = {
            let gui = GUI.lock().unwrap();
            if !gui.hints {
                return;
            }
            let Some(rt) = gui.runtime.clone() else { return; };
            let id = e.stack.item().id(h);
            let comp = components_to_json(e.stack.components());
            let counts = rt.item_counts(&id, &comp);
            let marked = gui.bookmarks.contains(BookmarkKind::Item, &id, &comp);
            (rt, gui.hints, marked, counts)
        };
        let _ = (rt, hints);
        if counts.recipes == 0 && counts.uses == 0 && !marked {
            return;
        }
        if counts.recipes > 0 {
            e.lines.push(styled_line(format!("R: Recipes ({})", counts.recipes), "#AAAAAA"));
        }
        if counts.uses > 0 {
            e.lines.push(styled_line(format!("U: Uses ({})", counts.uses), "#AAAAAA"));
        }
        if marked {
            e.lines.push(styled_line("* Bookmarked".into(), "#FFFF55"));
        }
    }

    fn fluid_tooltip(&self, h: &dyn ClientHost, e: &mut FluidTooltipEvent<'_>) {
        if COLLECTING.get() {
            return;
        }
        let Some(key) = e.stack.fluid.key() else { return; };
        let id = key.id(h);
        let comp = components_to_json(e.stack.components.as_deref());
        let (marked, counts) = {
            let gui = GUI.lock().unwrap();
            if !gui.hints {
                return;
            }
            let Some(rt) = gui.runtime.as_ref() else { return; };
            (
                gui.bookmarks.contains(BookmarkKind::Fluid, &id, &comp),
                rt.fluid_counts(&id, &comp),
            )
        };
        if counts.recipes > 0 {
            e.lines.push(styled_line(format!("R: Recipes ({})", counts.recipes), "#AAAAAA"));
        }
        if counts.uses > 0 {
            e.lines.push(styled_line(format!("U: Uses ({})", counts.uses), "#AAAAAA"));
        }
        if marked {
            e.lines.push(styled_line("* Bookmarked".into(), "#FFFF55"));
        }
    }

    fn screen_opening(&self, h: &dyn ClientHost, _: &mut ScreenOpeningEvent<'_>) -> Option<ScreenOpening> {
        let mut gui = GUI.lock().unwrap();
        gui.sync_from_host(h);
        gui.focus = false;
        gui.select_all = false;
        gui.swallow_next_char = false;
        gui.bounds = None;
        gui.bookmark_drag = None;
        gui.viewer.close();
        gui.mod_owner = None;
        None
    }

    fn screen_closing(&self, _: &dyn ClientHost, _: &mut ScreenClosingEvent<'_>) {
        crate::ghost::cancel();
        let mut gui = GUI.lock().unwrap();
        gui.bounds = None;
        gui.focus = false;
        gui.select_all = false;
        gui.swallow_next_char = false;
        gui.bookmark_bar = None;
        gui.bookmark_drag = None;
        gui.viewer.close();
        gui.mod_owner = None;
    }

    fn screen_render_post(&self, h: &dyn ClientHost, e: &mut ScreenRenderPostEvent<'_>) {
        GUI.lock().unwrap().sync_from_host(h);
        crate::ghost::highlight(h, e);
        preview_transfers(h, e.screen, |rect, active| {
            let [x,y,_,_] = rect;
            let color = if !active { 0xff595959 } else if inside(e.screen.mouse, rect) {
                0xff6686c5
            } else { 0xff808080 };
            e.draw.fill(rect, 0xff202020);
            e.draw.fill([x+1.,y+1.,11.,11.], color);
            let ink = if active { 0xffffffff } else { 0xffb0b0b0 };
            e.draw.fill([x+3.,y+6.,7.,1.], ink);
            e.draw.fill([x+6.,y+3.,1.,7.], ink);
        });
    }

    fn screen_mouse_button_pressed_pre(&self, h: &dyn ClientHost, e: &mut ScreenMouseButtonPressedPreEvent<'_>) -> Flow {
        if e.cancelled {
            return Flow::Continue;
        }
        {
            let mut gui = GUI.lock().unwrap();
            gui.sync_from_host(h);
            // If recipe viewer is open and mouse is inside it, let viewer consume before ghost drag.
            if gui.viewer.last_frame.as_ref().is_some_and(|f| f.contains(e.screen.mouse)) {
                if e.button == 0 && !gui.hidden
                    && let (Some(buttons), Some(kind), Some(rt), Some(frame)) =
                        (&gui.transfers, e.screen.menu, gui.runtime.clone(), gui.viewer.last_frame.as_ref())
                    && buttons.kind == kind && buttons.category == frame.category_id
                    && let Some(card) = frame.cards.iter().find(|c| inside(e.screen.mouse, c.transfer_rect()))
                    && buttons.cards.iter().any(|(id, rect, _)| *id == card.recipe_id && *rect == card.transfer_rect())
                {
                    let menu = buttons.menu;
                    let category = frame.category_id.clone();
                    let id = card.recipe_id.clone();
                    drop(gui);
                    if rt.request_transfer(h, menu, kind, &category, &id, e.modifiers & SHIFT_MOD != 0).is_ok() {
                        GUI.lock().unwrap().viewer.close();
                    }
                    return Flow::Cancel;
                }
                return gui.click_with_mods(e.screen.mouse, e.button, e.modifiers, Some(h));
            }
        }
        if crate::ghost::press(h, e.screen, e.button) {
            GUI.lock().unwrap().focus = false;
            return Flow::Cancel;
        }
        GUI.lock().unwrap().click_with_mods(e.screen.mouse, e.button, e.modifiers, Some(h))
    }

    fn screen_mouse_dragged_pre(&self, h: &dyn ClientHost, e: &mut ScreenMouseDraggedPreEvent<'_>) -> Flow {
        if e.cancelled {
            return Flow::Continue;
        }
        if crate::ghost::captured(h, e.screen, e.button) {
            return Flow::Cancel;
        }
        GUI.lock().unwrap().drag_bookmark(e.screen.mouse, e.button, Some(h))
    }

    fn screen_mouse_button_released_pre(&self, h: &dyn ClientHost, e: &mut ScreenMouseButtonReleasedPreEvent<'_>) -> Flow {
        if e.cancelled && e.button == 0 {
            crate::ghost::cancel();
            GUI.lock().unwrap().bookmark_drag = None;
            return Flow::Continue;
        }
        if crate::ghost::is_active() {
            crate::ghost::release_position(h, e.screen, e.button);
            return Flow::Continue;
        }
        GUI.lock().unwrap().release_bookmark(e.button)
    }

    fn container_mouse_input_pre(&self, h: &mut dyn ClientHost, e: &mut ContainerMouseInputPreEvent) -> Flow {
        if matches!(e.input, ContainerMouseInput::Button { button: 0, pressed: false }) {
            if e.cancelled {
                crate::ghost::cancel();
            } else if crate::ghost::release(h, e.menu) {
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn screen_mouse_scrolled_pre(&self, _: &dyn ClientHost, e: &mut ScreenMouseScrolledPreEvent<'_>) -> Flow {
        if e.scroll[1] == 0.0 {
            return Flow::Continue;
        }
        let mut gui = GUI.lock().unwrap();
        let mouse = e.screen.mouse;
        if let Some(frame) = gui.viewer.last_frame.clone() {
            if frame.contains(mouse) {
                gui.viewer.turn_page(e.scroll[1] < 0.0, frame.pages);
                return Flow::Cancel;
            }
        }
        if let Some(bar) = &gui.bookmark_bar {
            if inside(mouse, bar.bounds) && bar.pages > 1 {
                gui.turn_bookmark_page(e.scroll[1] < 0.0);
                return Flow::Cancel;
            }
        }
        if let Some(bounds) = gui.bounds {
            if inside(mouse, bounds) {
                gui.turn(e.scroll[1] < 0.0);
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn screen_key_pressed_pre(&self, h: &dyn ClientHost, e: &mut ScreenKeyPressedPreEvent<'_>) -> Flow {
        if e.cancelled {
            return Flow::Continue;
        }
        let mut gui = GUI.lock().unwrap();
        gui.sync_from_host(h);
        gui.key_with_context(e.key, e.modifiers, Some(e.screen.mouse), Some(h))
    }

    fn screen_char_typed_pre(&self, _: &dyn ClientHost, e: &mut ScreenCharTypedPreEvent<'_>) -> Flow {
        if e.cancelled {
            return Flow::Continue;
        }
        GUI.lock().unwrap().typed(e.c)
    }

    fn client_player_logging_in(&self, h: &mut dyn ClientHost, _: &mut ClientPlayerLoggingInEvent) {
        let mut gui = GUI.lock().unwrap();
        gui.in_world = true;
        if let Some(loaded) = BookmarkList::load_from_host(h) {
            gui.bookmarks = loaded;
        }
        gui.sync_from_host(h);
    }

    fn client_player_logging_out(&self, _: &mut dyn ClientHost, _: &mut ClientPlayerLoggingOutEvent) {
        stop();
        let mut gui = GUI.lock().unwrap();
        let saved_bookmarks = std::mem::take(&mut gui.bookmarks);
        let show_bookmarks = gui.show_bookmarks;
        let hints = gui.hints;
        let sort = gui.sort;
        *gui = Overlay {
            bookmarks: saved_bookmarks,
            in_world: false,
            show_bookmarks,
            hints,
            sort,
            ..Overlay::default()
        };
        request_refresh();
    }
}
