//! JEI client registration and runtime. Native stack handles are valid for one catalog only.
use mod_api::serde_json::Value;
use std::collections::{HashMap,HashSet};
use std::sync::{Mutex, atomic::{AtomicU64, Ordering}};

mod search;
pub mod bookmarks;
pub mod ghost;
pub mod recipes;
pub mod transfer;
mod screen;
pub use bookmarks::{Bookmark, BookmarkBarFrame, BookmarkCell, BookmarkKind, BookmarkList, ToggleResult};
pub use recipes::{RecipeCounts, RecipeEntry, RecipeIngredient, RecipeKind, RecipeSlot, RecipeViewerFrame, RecipeViewerState, SortMode};
pub use screen::{
    Frame, Mod, OverlayFrame, TooltipTarget,
    frame, overlay_frame, hooks, install, runtime, stop, filtered_items, item_under_mouse, fluid_under_mouse,
    set_collecting, is_bookmarked, hints_enabled, show_item_recipes,
    mod_screen_frame, mod_screen_ready, mod_screen_viewer_open,
};
#[cfg(test)]
mod tests;

pub const HIDDEN_TAG: &str = "c:hidden_from_recipe_viewers";

pub trait Plugin: Sync {
    fn uid(&self) -> &'static str;
    fn subtype(&self, _id: &str, _components: &Value) -> Option<Value> { None }
    fn fluid_subtype(&self, _id: &str, _components: &Value) -> Option<Value> { None }
    fn register_ingredients(&self, _runtime: &mut Runtime) {}
    fn register_categories(&self, _runtime: &mut Runtime) {}
    fn register_recipes(&self, _runtime: &mut Runtime) {}
    fn register_recipe_transfer_handlers(&self, _r: &mut transfer::Registration) {}
    fn on_runtime_available(&self, _runtime: &mut Runtime) {}
    fn on_runtime_unavailable(&self) {}
}
static PLUGINS: Mutex<Vec<(&'static str,&'static dyn Plugin)>> = Mutex::new(Vec::new());
static REVISION: AtomicU64 = AtomicU64::new(1);

/// Transfer providers register on both sides. No plugin code runs under the registry lock.
pub fn register_plugin(plugin: &'static dyn Plugin) -> bool {
    let uid=plugin.uid();
    let mut list = PLUGINS.lock().unwrap();
    if list.iter().any(|(id,_)| *id==uid) { return false; }
    list.push((uid,plugin));
    request_refresh();
    true
}

/// After a connection-local data change invalidate even an empty replacement.
pub fn request_refresh() { REVISION.fetch_add(1, Ordering::Release); }
pub fn revision() -> u64 { REVISION.load(Ordering::Acquire) }

pub struct Item {
    slot: usize,
    pub id: String,
    pub components: Value,
    pub handle: usize,
    pub count: u32,
    pub damage: u32,
    pub names: Vec<String>,
    pub(crate) display_name: String,
    pub(crate) mod_display: String,
    mods: Vec<String>,
    tags: Vec<String>,
    tooltip: Vec<String>,
    tag_hidden: bool,
    removed: bool,
}
impl Item {
    pub fn visible(&self) -> bool { !self.tag_hidden && !self.removed }
    pub fn alias(&mut self, alias: &str) { self.names.push(alias.to_lowercase()); }
    pub fn display_name(&self) -> &str {
        if self.display_name.is_empty() { &self.id } else { &self.display_name }
    }
    pub fn mod_name(&self) -> &str { &self.mod_display }
}

pub const BUCKET_VOLUME:u32=1000;

pub struct Fluid {
    pub id:String,
    pub components:Value,
    pub amount:u32,
    pub display_name:String,
    pub names:Vec<String>,
    pub(crate) mod_display:String,
    mods:Vec<String>,
    tags:Vec<String>,
    tag_hidden:bool,
    removed:bool,
}

impl Fluid {
    pub fn visible(&self)->bool {!self.tag_hidden && !self.removed}
    pub fn alias(&mut self,alias:&str) {self.names.push(alias.to_lowercase());}
    pub fn mod_name(&self) -> &str { &self.mod_display }
}

#[derive(Default)]
pub struct Category {
    pub id: String,
    pub catalysts: Vec<String>,
    pub recipes: Vec<String>,
    pub hidden: bool,
    pub hidden_recipes: HashSet<String>,
}

#[derive(Default)]
pub struct Runtime {
    pub items: Vec<Item>,
    pub fluids: Vec<Fluid>,
    fluid_positions:HashMap<(String,Option<Value>),usize>,
    fluid_replacements:HashMap<usize,Fluid>,
    pub categories: Vec<Category>,
    pub recipe_entries: Vec<recipes::RecipeEntry>,
    transfers: transfer::Registration,
    plugins: Vec<&'static dyn Plugin>,
    positions: HashMap<(String,Option<Value>),usize>,
    live: bool,
    // After GUI creation, a replacement changes the manager's value but
    // IngredientFilter keeps the element it indexed for this UID.
    replacements: HashMap<usize,Item>,
}

fn vanilla_subtype(id: &str, c: &Value) -> Option<Value> {
    let key = match id {
        "minecraft:potion" | "minecraft:lingering_potion" | "minecraft:splash_potion" | "minecraft:tipped_arrow" =>
            return c.get("minecraft:potion_contents")?.get("potion").cloned(),
        "minecraft:painting" => return c.get("minecraft:entity_data")?.get("variant").cloned(),
        "minecraft:light" => return c.get("minecraft:block_state")?.get("level").cloned(),
        "minecraft:enchanted_book" => "minecraft:stored_enchantments",
        "minecraft:goat_horn" => "minecraft:instrument",
        "minecraft:firework_rocket" => "minecraft:fireworks",
        "minecraft:suspicious_stew" => "minecraft:suspicious_stew_effects",
        "minecraft:ominous_bottle" => "minecraft:ominous_bottle_amplifier",
        _ => return None,
    };
    c.get(key).cloned()
}

impl Runtime {
    pub fn begin() -> Self {
        Self { plugins: PLUGINS.lock().unwrap().iter().map(|(_,p)|*p).collect(), ..Self::default() }
    }

    /// ItemStackListFactory discards duplicate UIDs before registration.
    pub fn add_creative_item(&mut self, handle: usize, id: &str, components: Value, mod_name: &str,
        tags: &[String], block_hidden: bool, lines: impl FnOnce() -> Vec<String>) -> Option<&mut Item> {
        self.insert_item(true,handle,id,components,mod_name,tags,block_hidden,lines)
    }

    /// RegisteredIngredientIndex replaces the value without moving its slot.
    pub fn add_item(&mut self, handle: usize, id: &str, components: Value, mod_name: &str,
        tags: &[String], block_hidden: bool, lines: impl FnOnce() -> Vec<String>) -> Option<&mut Item> {
        self.insert_item(false,handle,id,components,mod_name,tags,block_hidden,lines)
    }

    fn insert_item(&mut self, creative:bool, handle: usize, id: &str, components: Value, mod_name: &str,
        tags: &[String], block_hidden: bool, lines: impl FnOnce() -> Vec<String>) -> Option<&mut Item> {
        let subtype = vanilla_subtype(id, &components)
            .or_else(|| self.plugins.iter().find_map(|p| p.subtype(id,&components)));
        let uid=(id.to_owned(),subtype);
        let existing=self.positions.get(&uid).copied();
        if creative && existing.is_some() {return None;}
        let slot=existing.unwrap_or(self.items.len());
        let (namespace,path) = id.split_once(':').unwrap_or(("minecraft",id));
        let raw_lines = lines();
        let display_name = raw_lines.first().cloned().unwrap_or_default();
        let mut lines = raw_lines.into_iter().map(|l| l.to_lowercase());
        let name = lines.next().unwrap_or_default();
        let owner = mod_name.to_lowercase();
        let tooltip = lines.filter(|s| ![name.as_str(),owner.as_str(),namespace,path].contains(&s.as_str())).collect();
        let item=Item {
            slot, handle, id:id.into(), components, count:1, damage:0, names:vec![name],
            display_name, mod_display: mod_name.to_owned(),
            mods:vec![owner.split_whitespace().collect(), namespace.into()],
            tags:tags.iter().map(|t| t.split_once(':').map_or(t.as_str(),|(_,p)|p).to_owned()).collect(),
            tooltip, tag_hidden:block_hidden || tags.iter().any(|t|t==HIDDEN_TAG), removed:false,
        };
        if existing.is_none() {
            self.positions.insert(uid,slot);
            self.items.push(item);
        } else if self.live {
            // IngredientBlacklistInternal clears removal on re-addition.
            self.items[slot].removed=false;
            self.replacements.insert(slot,item);
            return self.replacements.get_mut(&slot);
        } else {
            self.items[slot]=item;
        }
        self.items.get_mut(slot)
    }

    /// FluidStackListFactory and plugin variants. The provider must check the
    /// default state, including for fluids without a placeable block.
    pub fn add_fluid(&mut self,id:&str,source:bool,components:Value,amount:u32,
        mod_name:&str,tags:&[String],display_name:&str)->Option<&mut Fluid> {
        if !source || id=="minecraft:empty" || amount==0 || amount>i32::MAX as u32 {return None;}
        let subtype=self.plugins.iter().find_map(|p|p.fluid_subtype(id,&components));
        let uid=(id.to_owned(),subtype);
        let namespace=id.split_once(':').map_or("minecraft",|(ns,_)|ns);
        let fluid=Fluid {
            id:id.into(),components,amount,display_name:display_name.into(),
            names:vec![display_name.to_lowercase()],
            mod_display: mod_name.to_owned(),
            mods:vec![mod_name.to_lowercase().split_whitespace().collect(),namespace.into()],
            tags:tags.iter().map(|t|t.split_once(':').map_or(t.as_str(),|(_,p)|p).to_owned()).collect(),
            tag_hidden:tags.iter().any(|t|t==HIDDEN_TAG),removed:false,
        };
        let slot=*self.fluid_positions.entry(uid).or_insert(self.fluids.len());
        if slot==self.fluids.len() {self.fluids.push(fluid);}
        else if self.live {
            self.fluids[slot].removed=false;
            self.fluid_replacements.insert(slot,fluid);
            return self.fluid_replacements.get_mut(&slot);
        } else {self.fluids[slot]=fluid;}
        self.fluids.get_mut(slot)
    }

    pub fn remove_fluids(&mut self,mut test:impl FnMut(&Fluid)->bool) {
        for (slot,f) in self.fluids.iter_mut().enumerate() {
            if !f.removed && test(self.fluid_replacements.get(&slot).unwrap_or(f)) {
                f.removed=true;
            }
        }
    }

    pub fn category(&mut self, id: &str, catalysts: &[&str]) -> &mut Category {
        if let Some(i) = self.categories.iter().position(|c|c.id==id) {return &mut self.categories[i];}
        self.categories.push(Category {id:id.into(),catalysts:catalysts.iter().map(|s|s.to_string()).collect(),..Category::default()});
        self.categories.last_mut().unwrap()
    }

    pub fn finish(&mut self) {
        if self.live {return;}
        let plugins = self.plugins.clone();
        for p in &plugins {p.register_ingredients(self);}
        self.items.sort_by(|a,b| {
            let key = |i:&Item| i.mods[1]!="minecraft";
            key(a).cmp(&key(b)).then_with(||a.mods[0].cmp(&b.mods[0]))
        });
        let mut sorted=vec![0;self.items.len()];
        for (index,item) in self.items.iter().enumerate() {sorted[item.slot]=index;}
        for slot in self.positions.values_mut() {*slot=sorted[*slot];}
        for p in &plugins { p.register_categories(self); }
        for p in &plugins { p.register_recipes(self); }
        for p in &plugins { p.register_recipe_transfer_handlers(&mut self.transfers); }
        self.live=true;
        for p in plugins { p.on_runtime_available(self); }
    }

    pub fn remove_items(&mut self, mut test:impl FnMut(&str,&Value)->bool) {
        for (slot,item) in self.items.iter_mut().enumerate() {
            let current=self.replacements.get(&slot).unwrap_or(item);
            if !item.removed && test(&current.id,&current.components) { item.removed=true; }
        }
    }

    pub fn visible_categories(&self) -> impl Iterator<Item=&Category> {
        self.categories.iter().filter(|c| !c.hidden
            && c.recipes.iter().any(|id|!c.hidden_recipes.contains(id))
            && (c.catalysts.is_empty() || c.catalysts.iter().any(|id| {
                let mut matching = self.items.iter().filter(|i|&i.id==id).peekable();
                matching.peek().is_none() || matching.any(Item::visible)
            })))
    }

    /// Apply to the visible category lookup, as used by runtime plugins.
    pub fn hide_categories(&mut self, mut test:impl FnMut(&str)->bool) {
        let hidden:HashSet<_>=self.visible_categories().filter(|c|test(&c.id)).map(|c|c.id.clone()).collect();
        for c in &mut self.categories {
            c.hidden |= hidden.contains(&c.id);
        }
    }

    pub fn filtered(&self, text:&str) -> Vec<usize> {
        search::filter(self,text).into_iter().filter(|&i|i<self.items.len()).collect()
    }
    pub fn filtered_sorted(&self, text:&str, sort: recipes::SortMode) -> Vec<usize> {
        search::filter_sorted(self,text,sort).into_iter().filter(|&i|i<self.items.len()).collect()
    }
    pub fn filtered_fluids(&self,text:&str)->Vec<usize> {
        search::filter(self,text).into_iter().filter_map(|i|i.checked_sub(self.items.len())).collect()
    }

    /// Add a structured recipe entry for R/U viewer lookup and ensure its category tracks its ID.
    pub fn add_recipe(&mut self, entry: recipes::RecipeEntry) {
        let cat = self.category(&entry.category, &[]);
        if !cat.recipes.iter().any(|id| id == &entry.id) {
            cat.recipes.push(entry.id.clone());
        }
        self.recipe_entries.push(entry);
    }

    pub fn resolve_item(&self, id: &str, components: &Value) -> Option<usize> {
        let subtype = vanilla_subtype(id, components)
            .or_else(|| self.plugins.iter().find_map(|p| p.subtype(id, components)));
        if let Some(&slot) = self.positions.get(&(id.to_owned(), subtype)) {
            if self.items.get(slot).is_some_and(Item::visible) {
                return Some(slot);
            }
        }
        self.items.iter().position(|i| i.id == id && i.visible())
            .or_else(|| self.items.iter().position(|i| i.id == id))
    }

    pub fn resolve_fluid(&self, id: &str, components: &Value) -> Option<usize> {
        let subtype = self.plugins.iter().find_map(|p| p.fluid_subtype(id, components));
        if let Some(&slot) = self.fluid_positions.get(&(id.to_owned(), subtype)) {
            if self.fluids.get(slot).is_some_and(Fluid::visible) {
                return Some(slot);
            }
        }
        self.fluids.iter().position(|f| f.id == id && f.visible())
            .or_else(|| self.fluids.iter().position(|f| f.id == id))
    }

    pub fn item_display_name(&self, id: &str) -> Option<&str> {
        self.items.iter().find(|i| i.id == id).map(Item::display_name)
    }

    pub fn fluid_display_name(&self, id: &str) -> Option<&str> {
        self.fluids.iter().find(|f| f.id == id).map(|f| f.display_name.as_str())
    }

    pub fn recipes_for_item(&self, id: &str, components: &Value) -> Vec<&recipes::RecipeEntry> {
        let id = recipes::qualify_id(id);
        let allowed = recipes::visible_recipe_set(self);
        self.recipe_entries.iter()
            .filter(|r| recipes::is_entry_visible(self, r, &allowed) && r.produces_item(&id, components))
            .collect()
    }

    pub fn uses_for_item(&self, id: &str, components: &Value) -> Vec<&recipes::RecipeEntry> {
        let id = recipes::qualify_id(id);
        let allowed = recipes::visible_recipe_set(self);
        let catalyst_cats: HashSet<&str> = self.visible_categories()
            .filter(|c| c.catalysts.iter().any(|cat| cat == &id))
            .map(|c| c.id.as_str())
            .collect();
        self.recipe_entries.iter()
            .filter(|r| recipes::is_entry_visible(self, r, &allowed)
                && (r.consumes_item(&id, components) || catalyst_cats.contains(r.category.as_str())))
            .collect()
    }

    pub fn recipes_for_fluid(&self, id: &str, components: &Value) -> Vec<&recipes::RecipeEntry> {
        let id = recipes::qualify_id(id);
        let allowed = recipes::visible_recipe_set(self);
        self.recipe_entries.iter()
            .filter(|r| recipes::is_entry_visible(self, r, &allowed) && r.produces_fluid(&id, components))
            .collect()
    }

    pub fn uses_for_fluid(&self, id: &str, components: &Value) -> Vec<&recipes::RecipeEntry> {
        let id = recipes::qualify_id(id);
        let allowed = recipes::visible_recipe_set(self);
        self.recipe_entries.iter()
            .filter(|r| recipes::is_entry_visible(self, r, &allowed) && r.consumes_fluid(&id, components))
            .collect()
    }

    pub fn recipes_in_category(&self, category_id: &str) -> Vec<&recipes::RecipeEntry> {
        let cat = recipes::qualify_id(category_id);
        let allowed = recipes::visible_recipe_set(self);
        self.recipe_entries.iter()
            .filter(|r| r.category == cat && recipes::is_entry_visible(self, r, &allowed))
            .collect()
    }

    pub fn item_counts(&self, id: &str, components: &Value) -> recipes::RecipeCounts {
        recipes::RecipeCounts {
            recipes: self.recipes_for_item(id, components).len().min(u32::MAX as usize) as u32,
            uses: self.uses_for_item(id, components).len().min(u32::MAX as usize) as u32,
        }
    }

    pub fn fluid_counts(&self, id: &str, components: &Value) -> recipes::RecipeCounts {
        recipes::RecipeCounts {
            recipes: self.recipes_for_fluid(id, components).len().min(u32::MAX as usize) as u32,
            uses: self.uses_for_fluid(id, components).len().min(u32::MAX as usize) as u32,
        }
    }
}
