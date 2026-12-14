//! Clean-room JEI bookmark model, persistence (`config/jei/bookmarks.json`), and left-side bar layout.
use crate::Runtime;
use mod_api::{ClientHost, ConfigPath, serde_json::{self, Value}};

pub const MAX_BOOKMARKS: usize = 128;
pub const BOOKMARK_FILE: &str = "jei/bookmarks.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BookmarkKind {
    Item,
    Fluid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub kind: BookmarkKind,
    pub id: String,
    pub components: Value,
}

impl Bookmark {
    pub fn item(id: impl Into<String>, components: Value) -> Self {
        Self { kind: BookmarkKind::Item, id: id.into(), components: normalize_components(components) }
    }

    pub fn fluid(id: impl Into<String>, components: Value) -> Self {
        Self { kind: BookmarkKind::Fluid, id: id.into(), components: normalize_components(components) }
    }

    pub fn matches(&self, kind: BookmarkKind, id: &str, components: &Value) -> bool {
        self.kind == kind && self.id == id && components_equal(&self.components, components)
    }
}

pub(crate) fn normalize_components(v: Value) -> Value {
    match v {
        Value::Null => Value::Object(Default::default()),
        Value::Object(map) => Value::Object(map),
        other => other,
    }
}

pub(crate) fn components_equal(a: &Value, b: &Value) -> bool {
    let is_empty = |v: &Value| match v {
        Value::Null => true,
        Value::Object(m) => m.is_empty(),
        _ => false,
    };
    if is_empty(a) && is_empty(b) {
        return true;
    }
    a == b
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToggleResult {
    Added(usize),
    Removed(usize),
    Full,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookmarkList {
    entries: Vec<Bookmark>,
}

impl BookmarkList {
    pub fn new(entries: Vec<Bookmark>) -> Self {
        let mut list = Self::default();
        for entry in entries {
            if list.entries.len() >= MAX_BOOKMARKS {
                break;
            }
            if !list.contains(entry.kind, &entry.id, &entry.components) {
                list.entries.push(Bookmark {
                    kind: entry.kind,
                    id: entry.id,
                    components: normalize_components(entry.components),
                });
            }
        }
        list
    }

    pub fn entries(&self) -> &[Bookmark] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&Bookmark> {
        self.entries.get(index)
    }

    pub fn position(&self, kind: BookmarkKind, id: &str, components: &Value) -> Option<usize> {
        self.entries.iter().position(|b| b.matches(kind, id, components))
    }

    pub fn contains(&self, kind: BookmarkKind, id: &str, components: &Value) -> bool {
        self.position(kind, id, components).is_some()
    }

    pub fn toggle(&mut self, entry: Bookmark) -> ToggleResult {
        let entry = Bookmark {
            kind: entry.kind,
            id: entry.id,
            components: normalize_components(entry.components),
        };
        if let Some(pos) = self.position(entry.kind, &entry.id, &entry.components) {
            self.entries.remove(pos);
            return ToggleResult::Removed(pos);
        }
        if self.entries.len() >= MAX_BOOKMARKS {
            return ToggleResult::Full;
        }
        let pos = self.entries.len();
        self.entries.push(entry);
        ToggleResult::Added(pos)
    }

    pub fn remove(&mut self, index: usize) -> Option<Bookmark> {
        (index < self.entries.len()).then(|| self.entries.remove(index))
    }

    pub fn move_slot(&mut self, from: usize, to: usize) -> bool {
        if from >= self.entries.len() || to >= self.entries.len() || from == to {
            return false;
        }
        let item = self.entries.remove(from);
        self.entries.insert(to, item);
        true
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn to_json(&self) -> String {
        let array: Vec<Value> = self.entries.iter().map(|b| {
            let mut obj = serde_json::Map::new();
            obj.insert("kind".into(), Value::String(match b.kind {
                BookmarkKind::Item => "item".into(),
                BookmarkKind::Fluid => "fluid".into(),
            }));
            obj.insert("id".into(), Value::String(b.id.clone()));
            if !matches!(&b.components, Value::Null)
                && !matches!(&b.components, Value::Object(m) if m.is_empty())
            {
                obj.insert("components".into(), b.components.clone());
            }
            Value::Object(obj)
        }).collect();
        serde_json::to_string_pretty(&Value::Array(array)).unwrap_or_else(|_| "[]".into())
    }

    pub fn from_text(text: &str) -> Self {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                let Some(obj) = v.as_object() else { continue; };
                let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let kind = match obj.get("kind").and_then(Value::as_str) {
                    Some("fluid") => BookmarkKind::Fluid,
                    _ => BookmarkKind::Item,
                };
                let components = obj.get("components").cloned().unwrap_or(Value::Null);
                out.push(Bookmark { kind, id: id.to_owned(), components });
            }
            return Self::new(out);
        }
        // Tolerant plain-text / TSV fallback (`id` or `kind\tid` or `id\tcount\tjson`).
        let mut out = Vec::new();
        for line in trimmed.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            let (kind, id, comp) = match parts.as_slice() {
                ["fluid", id] => (BookmarkKind::Fluid, *id, Value::Null),
                ["fluid", id, rest] => (
                    BookmarkKind::Fluid,
                    *id,
                    serde_json::from_str(rest).unwrap_or(Value::Null),
                ),
                ["item", id] => (BookmarkKind::Item, *id, Value::Null),
                ["item", id, rest] => (
                    BookmarkKind::Item,
                    *id,
                    serde_json::from_str(rest).unwrap_or(Value::Null),
                ),
                [id] => (BookmarkKind::Item, *id, Value::Null),
                [id, _count, rest] => (
                    BookmarkKind::Item,
                    *id,
                    serde_json::from_str(rest).unwrap_or(Value::Null),
                ),
                _ => (BookmarkKind::Item, parts[0], Value::Null),
            };
            let id = id.trim();
            if !id.is_empty() {
                out.push(Bookmark { kind, id: id.to_owned(), components: comp });
            }
        }
        Self::new(out)
    }

    pub fn load_from_host(host: &dyn ClientHost) -> Option<Self> {
        let path = ConfigPath::new(BOOKMARK_FILE).ok()?;
        let bytes = host.config_files().read(&path).ok()?;
        let text = std::str::from_utf8(&bytes).ok()?;
        Some(Self::from_text(text))
    }

    pub fn save_to_host(&self, host: &dyn ClientHost) {
        if let Ok(path) = ConfigPath::new(BOOKMARK_FILE) {
            let json = self.to_json();
            let _ = host.config_files().write(&path, json.as_bytes());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookmarkCell {
    pub bookmark_index: usize,
    pub catalog_index: Option<usize>,
    pub kind: BookmarkKind,
    pub id: String,
    pub handle: Option<usize>,
    pub fluid_index: Option<usize>,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BookmarkBarFrame {
    pub bounds: [f32; 4],
    pub cells: Vec<BookmarkCell>,
    pub page: usize,
    pub pages: usize,
    pub hovered: Option<usize>,
    pub dragging: Option<usize>,
    pub prev_rect: Option<[f32; 4]>,
    pub next_rect: Option<[f32; 4]>,
}

impl BookmarkBarFrame {
    pub fn cell_at(&self, mouse: [f32; 2]) -> Option<&BookmarkCell> {
        self.cells.iter().find(|c| {
            mouse[0] >= c.x - 1.0 && mouse[0] < c.x + 17.0
                && mouse[1] >= c.y - 1.0 && mouse[1] < c.y + 17.0
        })
    }
}

pub(crate) fn layout_bar(
    list: &BookmarkList,
    runtime: &Runtime,
    left: f32,
    height: f32,
    excluded: &[[f32; 4]],
    page: &mut usize,
    mouse: [f32; 2],
    dragging: Option<usize>,
) -> Option<BookmarkBarFrame> {
    if list.is_empty() {
        *page = 0;
        return None;
    }
    let avail_w = (left - 6.0).max(0.0);
    let cols = ((avail_w / 18.0) as usize).min(6);
    let header_h = 20.0;
    let rows = (((height - header_h - 6.0) / 18.0) as usize).min(16);
    if cols == 0 || rows == 0 {
        return None;
    }
    let x = 4.0;
    let y = 4.0;
    let mut positions = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let cx = x + 18.0 * col as f32;
            let cy = y + header_h + 18.0 * row as f32;
            let overlaps = excluded.iter().any(|&[a, b, c, d]| {
                cx < a + c && cx + 18.0 > a && cy < b + d && cy + 18.0 > b
            });
            if !overlaps {
                positions.push((cx + 1.0, cy + 1.0));
            }
        }
    }
    if positions.is_empty() {
        return None;
    }
    let pages = list.len().div_ceil(positions.len()).max(1);
    *page = (*page).min(pages - 1);
    let start = *page * positions.len();
    let mut cells = Vec::new();
    let mut max_col_x = x + 18.0 * (cols.min(list.len().max(1)) as f32);
    let mut max_row_y = y + header_h + 18.0;
    for (offset, (cx, cy)) in positions.into_iter().enumerate() {
        let bm_idx = start + offset;
        let Some(entry) = list.get(bm_idx) else { break; };
        let (catalog_index, handle, fluid_index) = match entry.kind {
            BookmarkKind::Item => {
                let idx = runtime.resolve_item(&entry.id, &entry.components);
                let h = idx.and_then(|i| runtime.items.get(i).map(|it| it.handle));
                (idx, h, None)
            }
            BookmarkKind::Fluid => {
                let idx = runtime.resolve_fluid(&entry.id, &entry.components);
                (idx.map(|i| runtime.items.len() + i), None, idx)
            }
        };
        max_col_x = max_col_x.max(cx + 17.0);
        max_row_y = max_row_y.max(cy + 17.0);
        cells.push(BookmarkCell {
            bookmark_index: bm_idx,
            catalog_index,
            kind: entry.kind,
            id: entry.id.clone(),
            handle,
            fluid_index,
            x: cx,
            y: cy,
        });
    }
    let w = (max_col_x - x).max(if pages > 1 { 54.0 } else { 36.0 });
    let h = (max_row_y - y + 2.0).min(height - 6.0);
    let bounds = [x, y, w, h];
    let (prev_rect, next_rect) = if pages > 1 {
        (Some([x + 1.0, y + 1.0, 14.0, 16.0]), Some([x + w - 15.0, y + 1.0, 14.0, 16.0]))
    } else {
        (None, None)
    };
    let hovered = cells.iter().find_map(|c| {
        (mouse[0] >= c.x - 1.0 && mouse[0] < c.x + 17.0
            && mouse[1] >= c.y - 1.0 && mouse[1] < c.y + 17.0)
            .then_some(c.bookmark_index)
    });
    Some(BookmarkBarFrame {
        bounds,
        cells,
        page: *page + 1,
        pages,
        hovered,
        dragging,
        prev_rect,
        next_rect,
    })
}
