//! Clean-room JEI recipe/usage data model, lookup, generic JSON extraction, and interactive viewer layout.
use crate::{
    Runtime,
    bookmarks::{Bookmark, BookmarkKind, components_equal, normalize_components},
};
use mod_api::serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortMode {
    #[default]
    Mod,
    Name,
    Id,
}

impl SortMode {
    pub fn from_choice(index: u32) -> Self {
        match index {
            1 => Self::Name,
            2 => Self::Id,
            _ => Self::Mod,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mod => "Mod",
            Self::Name => "Name",
            Self::Id => "ID",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipeKind {
    CraftingShaped,
    CraftingShapeless,
    Smelting,
    Blasting,
    Smoking,
    Campfire,
    Stonecutting,
    Smithing,
    Brewing,
    Generic,
}

impl RecipeKind {
    pub fn default_category(self) -> &'static str {
        match self {
            Self::CraftingShaped | Self::CraftingShapeless => "minecraft:crafting",
            Self::Smelting => "minecraft:smelting",
            Self::Blasting => "minecraft:blasting",
            Self::Smoking => "minecraft:smoking",
            Self::Campfire => "minecraft:campfire_cooking",
            Self::Stonecutting => "minecraft:stonecutting",
            Self::Smithing => "minecraft:smithing",
            Self::Brewing => "minecraft:brewing",
            Self::Generic => "jei:generic",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeIngredient {
    Item { id: String, count: u32, components: Value },
    Fluid { id: String, amount: u32, components: Value },
}

impl RecipeIngredient {
    pub fn item(id: impl Into<String>, count: u32, components: Value) -> Self {
        Self::Item {
            id: qualify_id(&id.into()),
            count: count.max(1),
            components: normalize_components(components),
        }
    }

    pub fn fluid(id: impl Into<String>, amount: u32, components: Value) -> Self {
        Self::Fluid {
            id: qualify_id(&id.into()),
            amount: amount.max(1),
            components: normalize_components(components),
        }
    }

    pub fn to_bookmark(&self) -> Bookmark {
        match self {
            Self::Item { id, components, .. } => Bookmark::item(id.clone(), components.clone()),
            Self::Fluid { id, components, .. } => Bookmark::fluid(id.clone(), components.clone()),
        }
    }

    pub fn matches_item(&self, id: &str, components: &Value) -> bool {
        let Self::Item { id: my_id, components: my_comp, .. } = self else {
            return false;
        };
        if my_id != id {
            return false;
        }
        // An unspecialized recipe ingredient matches any subtype; specialized matches exact or bare lookup.
        let bare = |v: &Value| matches!(v, Value::Null) || matches!(v, Value::Object(m) if m.is_empty());
        bare(my_comp) || bare(components) || components_equal(my_comp, components)
    }

    pub fn matches_fluid(&self, id: &str, components: &Value) -> bool {
        let Self::Fluid { id: my_id, components: my_comp, .. } = self else {
            return false;
        };
        if my_id != id {
            return false;
        }
        let bare = |v: &Value| matches!(v, Value::Null) || matches!(v, Value::Object(m) if m.is_empty());
        bare(my_comp) || bare(components) || components_equal(my_comp, components)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecipeSlot {
    pub alternatives: Vec<RecipeIngredient>,
    pub chance: Option<f32>,
}

impl RecipeSlot {
    pub fn single(ing: RecipeIngredient) -> Self {
        Self { alternatives: vec![ing], chance: None }
    }

    pub fn empty() -> Self {
        Self { alternatives: Vec::new(), chance: None }
    }

    pub fn is_empty(&self) -> bool {
        self.alternatives.is_empty()
    }

    pub fn current(&self, tick_sec: u64) -> Option<&RecipeIngredient> {
        if self.alternatives.is_empty() {
            return None;
        }
        let idx = (tick_sec as usize) % self.alternatives.len();
        self.alternatives.get(idx)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecipeEntry {
    pub id: String,
    pub category: String,
    pub kind: RecipeKind,
    pub width: u8,
    pub height: u8,
    pub inputs: Vec<RecipeSlot>,
    pub outputs: Vec<RecipeSlot>,
    pub cooking_time: Option<u32>,
    pub experience: Option<f32>,
    pub note: String,
}

impl RecipeEntry {
    pub fn produces_item(&self, id: &str, components: &Value) -> bool {
        self.outputs.iter().any(|s| s.alternatives.iter().any(|a| a.matches_item(id, components)))
    }

    pub fn consumes_item(&self, id: &str, components: &Value) -> bool {
        self.inputs.iter().any(|s| s.alternatives.iter().any(|a| a.matches_item(id, components)))
    }

    pub fn produces_fluid(&self, id: &str, components: &Value) -> bool {
        self.outputs.iter().any(|s| s.alternatives.iter().any(|a| a.matches_fluid(id, components)))
    }

    pub fn consumes_fluid(&self, id: &str, components: &Value) -> bool {
        self.inputs.iter().any(|s| s.alternatives.iter().any(|a| a.matches_fluid(id, components)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecipeCounts {
    pub recipes: u32,
    pub uses: u32,
}

pub fn qualify_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

pub fn category_title(category_id: &str) -> String {
    match category_id {
        "minecraft:crafting" => "Crafting".into(),
        "minecraft:smelting" => "Smelting".into(),
        "minecraft:blasting" => "Blasting".into(),
        "minecraft:smoking" => "Smoking".into(),
        "minecraft:campfire_cooking" => "Campfire Cooking".into(),
        "minecraft:stonecutting" => "Stonecutting".into(),
        "minecraft:smithing" => "Smithing".into(),
        "minecraft:brewing" => "Brewing".into(),
        other => {
            let path = other.split_once(':').map_or(other, |(_, p)| p);
            path.split(['_', '/', '-'])
                .filter(|s| !s.is_empty())
                .map(|word| {
                    let mut chars = word.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

/// Pack-agnostic generic JSON recipe extractor for modded recipe types from `recipes.by_type`.
pub fn parse_generic_recipe(
    id: &str,
    category: &str,
    json: &Value,
    tag_lookup: &impl Fn(&str) -> Vec<String>,
) -> Option<RecipeEntry> {
    let obj = json.as_object()?;
    let mut inputs = Vec::new();
    for key in ["ingredients", "inputs", "ingredient", "input", "fluid_inputs", "fluidIngredients"] {
        if let Some(val) = obj.get(key) {
            if matches!(key, "ingredient" | "input") {
                inputs.extend(extract_one_slot(val, tag_lookup));
            } else {
                extract_slots(val, tag_lookup, &mut inputs);
            }
        }
    }
    let mut outputs = Vec::new();
    for key in ["results", "outputs", "result", "output", "fluid_outputs", "fluidResults"] {
        if let Some(val) = obj.get(key) {
            extract_slots(val, tag_lookup, &mut outputs);
        }
    }
    if inputs.is_empty() && outputs.is_empty() {
        return None;
    }
    let cooking_time = obj.get("cookingtime")
        .or_else(|| obj.get("processingTime"))
        .or_else(|| obj.get("processing_time"))
        .or_else(|| obj.get("time"))
        .and_then(Value::as_u64)
        .map(|n| n.min(u32::MAX as u64) as u32);
    let experience = obj.get("experience").and_then(Value::as_f64).map(|x| x as f32);
    Some(RecipeEntry {
        id: qualify_id(id),
        category: qualify_id(category),
        kind: RecipeKind::Generic,
        width: 0,
        height: 0,
        inputs,
        outputs,
        cooking_time,
        experience,
        note: String::new(),
    })
}

fn extract_slots(val: &Value, tag_lookup: &impl Fn(&str) -> Vec<String>, out: &mut Vec<RecipeSlot>) {
    match val {
        Value::Array(arr) => {
            for elem in arr {
                if let Some(slot) = extract_one_slot(elem, tag_lookup) {
                    out.push(slot);
                }
            }
        }
        other => {
            if let Some(slot) = extract_one_slot(other, tag_lookup) {
                out.push(slot);
            }
        }
    }
}

fn extract_one_slot(val: &Value, tag_lookup: &impl Fn(&str) -> Vec<String>) -> Option<RecipeSlot> {
    match val {
        Value::String(s) => {
            if let Some(tag) = s.strip_prefix('#') {
                let alts: Vec<_> = tag_lookup(tag)
                    .into_iter()
                    .map(|id| RecipeIngredient::item(id, 1, Value::Null))
                    .collect();
                (!alts.is_empty()).then_some(RecipeSlot { alternatives: alts, chance: None })
            } else if !s.is_empty() {
                Some(RecipeSlot::single(RecipeIngredient::item(s, 1, Value::Null)))
            } else {
                None
            }
        }
        Value::Array(arr) => {
            let mut alts = Vec::new();
            for item in arr {
                if let Some(slot) = extract_one_slot(item, tag_lookup) {
                    alts.extend(slot.alternatives);
                }
            }
            (!alts.is_empty()).then_some(RecipeSlot { alternatives: alts, chance: None })
        }
        Value::Object(map) => {
            let chance = map.get("chance")
                .and_then(Value::as_f64)
                .map(|c| {
                    let c = c as f32;
                    if c <= 1.0 { c * 100.0 } else { c }
                });
            let count = map.get("count")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, i32::MAX as u64) as u32)
                .unwrap_or(1);
            let components = map.get("components").cloned().unwrap_or(Value::Null);
            if let Some(fluid_id) = map.get("fluid")
                .or_else(|| map.get("fluid_id"))
                .and_then(Value::as_str)
            {
                let amount = map.get("amount")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, i32::MAX as u64) as u32)
                    .unwrap_or(crate::BUCKET_VOLUME);
                return Some(RecipeSlot {
                    alternatives: vec![RecipeIngredient::fluid(fluid_id, amount, components)],
                    chance,
                });
            }
            if let Some(tag) = map.get("tag").and_then(Value::as_str) {
                let tag = tag.strip_prefix('#').unwrap_or(tag);
                let alts: Vec<_> = tag_lookup(tag)
                    .into_iter()
                    .map(|id| RecipeIngredient::item(id, count, components.clone()))
                    .collect();
                return (!alts.is_empty()).then_some(RecipeSlot { alternatives: alts, chance });
            }
            if let Some(item_id) = map.get("item")
                .or_else(|| map.get("id"))
                .and_then(Value::as_str)
            {
                return Some(RecipeSlot {
                    alternatives: vec![RecipeIngredient::item(item_id, count, components)],
                    chance,
                });
            }
            if let Some(inner) = map.get("ingredient").or_else(|| map.get("item")) {
                let mut slot = extract_one_slot(inner, tag_lookup)?;
                for alt in &mut slot.alternatives {
                    match alt {
                        RecipeIngredient::Item { count: n, .. } if map.contains_key("count") => *n = count,
                        RecipeIngredient::Fluid { amount, .. } => {
                            if let Some(n) = map.get("amount").and_then(Value::as_u64) {
                                *amount = n.clamp(1, i32::MAX as u64) as u32;
                            }
                        }
                        _ => {}
                    }
                }
                slot.chance = slot.chance.or(chance);
                return Some(slot);
            }
            None
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewerQuery {
    Recipes(Bookmark),
    Uses(Bookmark),
    Category(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HistoryEntry {
    query: ViewerQuery,
    tab: usize,
    page: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerTab {
    pub index: usize,
    pub category_id: String,
    pub title: String,
    pub recipe_count: usize,
    pub catalyst_handle: Option<usize>,
    pub catalyst_id: Option<String>,
    pub rect: [f32; 4],
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerSlotDraw {
    pub rect: [f32; 4],
    pub ingredient: Option<RecipeIngredient>,
    pub catalog_item_handle: Option<usize>,
    pub catalog_fluid_index: Option<usize>,
    pub count: u32,
    pub chance: Option<f32>,
    pub is_output: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerCardDraw {
    pub recipe_id: String,
    pub kind: RecipeKind,
    pub rect: [f32; 4],
    pub slots: Vec<ViewerSlotDraw>,
    pub arrow: Option<[f32; 4]>,
    pub flame: Option<[f32; 4]>,
    pub caption: String,
    pub badge: String,
}

impl ViewerCardDraw {
    pub fn transfer_rect(&self) -> [f32; 4] {
        let [x, y, w, h] = self.rect;
        [x + w - 16., y + (h - 13.) * 0.5, 13., 13.]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecipeViewerFrame {
    pub panel: [f32; 4],
    pub title: String,
    pub title_rect: [f32; 4],
    pub category_id: String,
    pub tabs: Vec<ViewerTab>,
    pub cards: Vec<ViewerCardDraw>,
    pub page: usize,
    pub pages: usize,
    pub can_go_back: bool,
    pub back_rect: [f32; 4],
    pub close_rect: [f32; 4],
    pub prev_rect: [f32; 4],
    pub next_rect: [f32; 4],
    pub hovered_slot: Option<ViewerSlotDraw>,
    pub hovered_tab: Option<ViewerTab>,
}

impl RecipeViewerFrame {
    pub fn contains(&self, mouse: [f32; 2]) -> bool {
        inside(mouse, self.panel) || self.tabs.iter().any(|t| inside(mouse, t.rect))
    }

    pub fn slot_at(&self, mouse: [f32; 2]) -> Option<&ViewerSlotDraw> {
        self.cards.iter().flat_map(|c| &c.slots).find(|s| inside(mouse, s.rect))
    }

    pub fn tab_at(&self, mouse: [f32; 2]) -> Option<usize> {
        self.tabs.iter().position(|t| inside(mouse, t.rect))
    }
}

pub(crate) fn inside(p: [f32; 2], r: [f32; 4]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

#[derive(Clone, Debug, Default)]
pub struct RecipeViewerState {
    history: Vec<HistoryEntry>,
    pub(crate) last_frame: Option<RecipeViewerFrame>,
}

impl RecipeViewerState {
    pub fn is_open(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn close(&mut self) {
        self.history.clear();
        self.last_frame = None;
    }

    pub fn back(&mut self) -> bool {
        if self.history.len() > 1 {
            self.history.pop();
            true
        } else if !self.history.is_empty() {
            self.history.clear();
            self.last_frame = None;
            true
        } else {
            false
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.history.len() > 1
    }

    pub fn open_recipes(&mut self, rt: &Runtime, target: Bookmark) -> bool {
        let query = ViewerQuery::Recipes(target);
        if grouped_recipes(rt, &query).is_empty() {
            return false;
        }
        self.push_query(query);
        true
    }

    pub fn open_uses(&mut self, rt: &Runtime, target: Bookmark) -> bool {
        let query = ViewerQuery::Uses(target);
        if grouped_recipes(rt, &query).is_empty() {
            return false;
        }
        self.push_query(query);
        true
    }

    pub fn open_category(&mut self, rt: &Runtime, category_id: &str) -> bool {
        let query = ViewerQuery::Category(qualify_id(category_id));
        if grouped_recipes(rt, &query).is_empty() {
            return false;
        }
        self.push_query(query);
        true
    }

    fn push_query(&mut self, query: ViewerQuery) {
        if self.history.last().is_some_and(|top| top.query == query) {
            return;
        }
        const MAX_HISTORY: usize = 32;
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        self.history.push(HistoryEntry { query, tab: 0, page: 0 });
    }

    pub fn select_tab(&mut self, tab: usize) {
        if let Some(top) = self.history.last_mut() {
            if top.tab != tab {
                top.tab = tab;
                top.page = 0;
            }
        }
    }

    pub fn turn_page(&mut self, next: bool, pages: usize) {
        if pages <= 1 {
            return;
        }
        if let Some(top) = self.history.last_mut() {
            top.page = (top.page + if next { 1 } else { pages - 1 }) % pages;
        }
    }

    pub fn layout(
        &mut self,
        rt: &Runtime,
        width: f32,
        height: f32,
        mouse: [f32; 2],
        tick_sec: u64,
    ) -> Option<RecipeViewerFrame> {
        let query = self.history.last()?.query.clone();
        let groups = grouped_recipes(rt, &query);
        if groups.is_empty() {
            self.close();
            return None;
        }
        let top = self.history.last_mut()?;
        if top.tab >= groups.len() {
            top.tab = 0;
            top.page = 0;
        }
        let active_tab = top.tab;
        let (active_cat_id, active_recipes) = &groups[active_tab];

        let panel_w = (width - 24.0).clamp(168.0, 212.0);
        let tab_h = 22.0;
        let header_h = 24.0;
        let footer_h = 22.0;
        let card_h = card_height_for(active_recipes.first().map_or(RecipeKind::Generic, |r| r.kind));
        let card_gap = 6.0;
        let max_body_h = (height - tab_h - header_h - footer_h - 24.0).max(card_h);
        let per_page = (((max_body_h + card_gap) / (card_h + card_gap)) as usize).clamp(1, 3);
        let pages = active_recipes.len().div_ceil(per_page).max(1);
        top.page = top.page.min(pages - 1);
        let page_idx = top.page;
        let visible_slice = &active_recipes[page_idx * per_page..((page_idx + 1) * per_page).min(active_recipes.len())];
        let body_h = (visible_slice.len() as f32) * card_h + (visible_slice.len().saturating_sub(1) as f32) * card_gap + 8.0;
        let panel_h = header_h + body_h + footer_h;
        let panel_x = ((width - panel_w) * 0.5).floor().max(4.0);
        let panel_y = ((height - panel_h + tab_h) * 0.5).floor().max(tab_h + 4.0);
        let panel = [panel_x, panel_y, panel_w, panel_h];

        // Build category tabs across the top of the panel.
        let tab_w = 24.0;
        let max_tabs = ((panel_w - 8.0) / (tab_w + 2.0)).floor().max(1.0) as usize;
        let tab_window_start = if active_tab >= max_tabs { active_tab + 1 - max_tabs } else { 0 };
        let mut tabs = Vec::new();
        for (offset, (cat_id, list)) in groups.iter().enumerate().skip(tab_window_start).take(max_tabs) {
            let catalyst_id = rt.categories.iter()
                .find(|c| c.id == *cat_id)
                .and_then(|c| c.catalysts.first().cloned())
                .or_else(|| list.first().and_then(|r| r.outputs.first()).and_then(|s| s.alternatives.first()).map(|a| match a {
                    RecipeIngredient::Item { id, .. } | RecipeIngredient::Fluid { id, .. } => id.clone(),
                }));
            let catalyst_handle = catalyst_id.as_deref()
                .and_then(|id| rt.resolve_item(id, &Value::Null))
                .and_then(|idx| rt.items.get(idx).map(|i| i.handle));
            let tx = panel_x + 4.0 + (offset - tab_window_start) as f32 * (tab_w + 2.0);
            let ty = panel_y - tab_h + 2.0;
            tabs.push(ViewerTab {
                index: offset,
                category_id: cat_id.clone(),
                title: category_title(cat_id),
                recipe_count: list.len(),
                catalyst_handle,
                catalyst_id,
                rect: [tx, ty, tab_w, tab_h],
                active: offset == active_tab,
            });
        }

        let back_rect = [panel_x + 5.0, panel_y + 4.0, 16.0, 16.0];
        let close_rect = [panel_x + panel_w - 21.0, panel_y + 4.0, 16.0, 16.0];
        let title_rect = [panel_x + 24.0, panel_y + 4.0, (panel_w - 48.0).max(20.0), 16.0];
        let prev_rect = [panel_x + 6.0, panel_y + panel_h - 19.0, 16.0, 14.0];
        let next_rect = [panel_x + panel_w - 22.0, panel_y + panel_h - 19.0, 16.0, 14.0];

        let mut cards = Vec::with_capacity(visible_slice.len());
        let mut cy = panel_y + header_h + 4.0;
        for recipe in visible_slice {
            let card_rect = [panel_x + 6.0, cy, panel_w - 12.0, card_h];
            cards.push(layout_card(rt, recipe, card_rect, tick_sec));
            cy += card_h + card_gap;
        }

        let hovered_slot = cards.iter().flat_map(|c| &c.slots).find(|s| inside(mouse, s.rect)).cloned();
        let hovered_tab = tabs.iter().find(|t| inside(mouse, t.rect)).cloned();

        let frame = RecipeViewerFrame {
            panel,
            title: category_title(active_cat_id),
            title_rect,
            category_id: active_cat_id.clone(),
            tabs,
            cards,
            page: page_idx + 1,
            pages,
            can_go_back: self.can_go_back(),
            back_rect,
            close_rect,
            prev_rect,
            next_rect,
            hovered_slot,
            hovered_tab,
        };
        self.last_frame = Some(frame.clone());
        Some(frame)
    }
}

fn card_height_for(kind: RecipeKind) -> f32 {
    match kind {
        RecipeKind::CraftingShaped | RecipeKind::CraftingShapeless => 62.0,
        RecipeKind::Smelting | RecipeKind::Blasting | RecipeKind::Smoking | RecipeKind::Campfire => 46.0,
        RecipeKind::Brewing => 50.0,
        RecipeKind::Stonecutting | RecipeKind::Smithing => 40.0,
        RecipeKind::Generic => 58.0,
    }
}

fn make_slot(
    rt: &Runtime,
    rect: [f32; 4],
    slot: Option<&RecipeSlot>,
    tick_sec: u64,
    is_output: bool,
) -> ViewerSlotDraw {
    let chance = slot.and_then(|s| s.chance);
    let ingredient = slot.and_then(|s| s.current(tick_sec)).cloned();
    let (catalog_item_handle, catalog_fluid_index, count) = match &ingredient {
        Some(RecipeIngredient::Item { id, count, components }) => {
            let handle = rt.resolve_item(id, components).and_then(|i| rt.items.get(i).map(|it| it.handle));
            (handle, None, *count)
        }
        Some(RecipeIngredient::Fluid { id, amount, components }) => {
            let fluid = rt.resolve_fluid(id, components);
            (None, fluid, *amount)
        }
        None => (None, None, 0),
    };
    ViewerSlotDraw {
        rect,
        ingredient,
        catalog_item_handle,
        catalog_fluid_index,
        count,
        chance,
        is_output,
    }
}

fn layout_card(rt: &Runtime, recipe: &RecipeEntry, rect: [f32; 4], tick_sec: u64) -> ViewerCardDraw {
    let [x, y, w, h] = rect;
    let mut slots = Vec::new();
    let arrow;
    let mut flame = None;
    let mut caption = recipe.note.clone();
    let mut badge = String::new();

    match recipe.kind {
        RecipeKind::CraftingShaped | RecipeKind::CraftingShapeless => {
            let gx = x + 12.0;
            let gy = y + (h - 54.0) * 0.5;
            if recipe.kind == RecipeKind::CraftingShaped {
                let rw = (recipe.width as usize).clamp(1, 3);
                let rh = (recipe.height as usize).clamp(1, 3);
                for row in 0..3 {
                    for col in 0..3 {
                        let slot = if row < rh && col < rw {
                            recipe.inputs.get(row * rw + col)
                        } else {
                            None
                        };
                        slots.push(make_slot(rt, [gx + col as f32 * 18.0, gy + row as f32 * 18.0, 18.0, 18.0], slot, tick_sec, false));
                    }
                }
            } else {
                badge = "Shapeless".into();
                for i in 0..9 {
                    let row = i / 3;
                    let col = i % 3;
                    slots.push(make_slot(rt, [gx + col as f32 * 18.0, gy + row as f32 * 18.0, 18.0, 18.0], recipe.inputs.get(i), tick_sec, false));
                }
            }
            let ax = gx + 62.0;
            let ay = gy + 20.0;
            arrow = Some([ax, ay, 24.0, 14.0]);
            let ox = ax + 34.0;
            let oy = gy + 16.0;
            slots.push(make_slot(rt, [ox, oy, 22.0, 22.0], recipe.outputs.first(), tick_sec, true));
        }
        RecipeKind::Smelting | RecipeKind::Blasting | RecipeKind::Smoking | RecipeKind::Campfire => {
            let ix = x + 28.0;
            let iy = y + 6.0;
            slots.push(make_slot(rt, [ix, iy, 18.0, 18.0], recipe.inputs.first(), tick_sec, false));
            flame = Some([ix + 2.0, iy + 21.0, 14.0, 14.0]);
            arrow = Some([ix + 30.0, iy + 4.0, 26.0, 14.0]);
            slots.push(make_slot(rt, [ix + 68.0, iy - 1.0, 22.0, 22.0], recipe.outputs.first(), tick_sec, true));
            let mut parts = Vec::new();
            if let Some(ticks) = recipe.cooking_time.filter(|&t| t > 0) {
                parts.push(format!("{:.1}s", ticks as f32 / 20.0));
            }
            if let Some(xp) = recipe.experience.filter(|&e| e > 0.0) {
                parts.push(format!("{xp:.2} XP"));
            }
            if !parts.is_empty() {
                caption = parts.join("  ");
            }
        }
        RecipeKind::Stonecutting => {
            let iy = y + (h - 18.0) * 0.5;
            let ix = x + 32.0;
            slots.push(make_slot(rt, [ix, iy, 18.0, 18.0], recipe.inputs.first(), tick_sec, false));
            arrow = Some([ix + 30.0, iy + 2.0, 26.0, 14.0]);
            slots.push(make_slot(rt, [ix + 68.0, iy - 2.0, 22.0, 22.0], recipe.outputs.first(), tick_sec, true));
        }
        RecipeKind::Smithing => {
            let iy = y + (h - 18.0) * 0.5;
            let ix = x + 12.0;
            for i in 0..3 {
                slots.push(make_slot(rt, [ix + i as f32 * 20.0, iy, 18.0, 18.0], recipe.inputs.get(i), tick_sec, false));
            }
            arrow = Some([ix + 66.0, iy + 2.0, 24.0, 14.0]);
            slots.push(make_slot(rt, [ix + 98.0, iy - 2.0, 22.0, 22.0], recipe.outputs.first(), tick_sec, true));
        }
        RecipeKind::Brewing => {
            let ix = x + 26.0;
            let iy = y + 6.0;
            // Top: reagent, Bottom: input potion
            slots.push(make_slot(rt, [ix, iy, 18.0, 18.0], recipe.inputs.get(1), tick_sec, false));
            slots.push(make_slot(rt, [ix, iy + 20.0, 18.0, 18.0], recipe.inputs.first(), tick_sec, false));
            arrow = Some([ix + 30.0, iy + 12.0, 26.0, 14.0]);
            slots.push(make_slot(rt, [ix + 68.0, iy + 8.0, 22.0, 22.0], recipe.outputs.first(), tick_sec, true));
        }
        RecipeKind::Generic => {
            let gx = x + 8.0;
            let gy = y + 6.0;
            let in_cols = recipe.inputs.len().clamp(1, 3);
            for (i, slot) in recipe.inputs.iter().take(6).enumerate() {
                let col = i % in_cols;
                let row = i / in_cols;
                slots.push(make_slot(rt, [gx + col as f32 * 18.0, gy + row as f32 * 18.0, 18.0, 18.0], Some(slot), tick_sec, false));
            }
            let ax = gx + in_cols as f32 * 18.0 + 8.0;
            let ay = gy + 12.0;
            arrow = Some([ax, ay, 22.0, 14.0]);
            let ox = ax + 28.0;
            for (i, slot) in recipe.outputs.iter().take(4).enumerate() {
                let col = i % 2;
                let row = i / 2;
                slots.push(make_slot(rt, [ox + col as f32 * 20.0, gy + row as f32 * 20.0, 18.0, 18.0], Some(slot), tick_sec, true));
            }
            if caption.is_empty() {
                let mut parts = Vec::new();
                if let Some(ticks) = recipe.cooking_time.filter(|&t| t > 0) {
                    parts.push(format!("{:.1}s", ticks as f32 / 20.0));
                }
                if let Some(xp) = recipe.experience.filter(|&e| e > 0.0) {
                    parts.push(format!("{xp:.2} XP"));
                }
                caption = parts.join("  ");
            }
        }
    }

    let _ = w;
    ViewerCardDraw {
        recipe_id: recipe.id.clone(),
        kind: recipe.kind,
        rect,
        slots,
        arrow,
        flame,
        caption,
        badge,
    }
}

pub(crate) fn visible_recipe_set(rt: &Runtime) -> HashSet<(&str, &str)> {
    let mut allowed = HashSet::new();
    for cat in rt.visible_categories() {
        for rid in &cat.recipes {
            if !cat.hidden_recipes.contains(rid) {
                allowed.insert((cat.id.as_str(), rid.as_str()));
            }
        }
    }
    allowed
}

pub(crate) fn is_entry_visible(rt: &Runtime, entry: &RecipeEntry, allowed: &HashSet<(&str, &str)>) -> bool {
    if allowed.contains(&(entry.category.as_str(), entry.id.as_str())) {
        return true;
    }
    // If the category wasn't explicitly registered, allow it unless explicitly hidden.
    match rt.categories.iter().find(|c| c.id == entry.category) {
        Some(cat) => !cat.hidden && !cat.hidden_recipes.contains(&entry.id) && allowed.contains(&(cat.id.as_str(), entry.id.as_str())),
        None => false,
    }
}

fn grouped_recipes<'a>(rt: &'a Runtime, query: &ViewerQuery) -> Vec<(String, Vec<&'a RecipeEntry>)> {
    let matches: Vec<&'a RecipeEntry> = match query {
        ViewerQuery::Recipes(bm) => match bm.kind {
            BookmarkKind::Item => rt.recipes_for_item(&bm.id, &bm.components),
            BookmarkKind::Fluid => rt.recipes_for_fluid(&bm.id, &bm.components),
        },
        ViewerQuery::Uses(bm) => match bm.kind {
            BookmarkKind::Item => rt.uses_for_item(&bm.id, &bm.components),
            BookmarkKind::Fluid => rt.uses_for_fluid(&bm.id, &bm.components),
        },
        ViewerQuery::Category(cat) => rt.recipes_in_category(cat),
    };
    let mut ordered_cats: Vec<String> = Vec::new();
    for cat in rt.visible_categories() {
        if matches.iter().any(|r| r.category == cat.id) {
            ordered_cats.push(cat.id.clone());
        }
    }
    for r in &matches {
        if !ordered_cats.contains(&r.category) {
            ordered_cats.push(r.category.clone());
        }
    }
    ordered_cats
        .into_iter()
        .map(|cat_id| {
            let list: Vec<_> = matches.iter().copied().filter(|r| r.category == cat_id).collect();
            (cat_id, list)
        })
        .filter(|(_, list)| !list.is_empty())
        .collect()
}
