//! CraftingRecipeKind owns these two serializers under minecraft:crafting.
//! Its callbacks have no Host. Bind only the live server recipe rows after
//! tags_updated, never a script's pre-overlay copy or a borrowed Host.
mod recipe;
use recipe::{Recipe, Return, SHAPED, SHAPELESS};
use mod_api::{
    CraftingGrid, CraftingRecipeCodec, CraftingRecipeKind, Host, Identifier, ItemKey, ItemStack,
    Registrar, Tag, serde_json::{self, Value},
};
use std::{collections::HashMap, sync::{Arc, RwLock}};

pub(crate) fn register(r: &mut dyn Registrar) {
    for kind in [SHAPED, SHAPELESS] {
        r.register_crafting_recipe_serializer(kind, Serializer(kind));
    }
}

struct Serializer(&'static str);

struct Defaults {
    remainder: Option<ItemStack>,
    max_damage: u32,
}

struct Bound {
    recipe: Recipe<ItemKey, ItemStack>,
    defaults: HashMap<ItemKey, Defaults>,
}

type Tables<T = Bound> = HashMap<&'static str, HashMap<String, Arc<T>>>;
static SERVER: RwLock<Option<Tables>> = RwLock::new(None);

pub(crate) fn clear() {
    *SERVER.write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn bind(host: &dyn Host, kind: &str, body: &Value) -> Result<Bound, String> {
    let resolve = |name: &str| {
        if name == "*" { return Ok(host.item_keys()); }
        if let Some(tag) = name.strip_prefix('#') {
            let tags = host.tags();
            let id = Identifier::parse(tag).map_err(|_| format!("invalid tag {name}"))?;
            tags.key(&id).and_then(|k| tags.items(k)).ok_or_else(|| format!("tag unavailable {name}"))
        } else {
            let id = Identifier::parse(name).map_err(|_| format!("invalid item {name}"))?;
            host.item_key(&id).map(|k| vec![k]).ok_or_else(|| format!("unknown item {name}"))
        }
    };
    let recipe = Recipe::parse(kind, body, resolve, |stack| {
        host.recipe_result(&stack.to_string()).map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| format!("unresolved recipe stack {stack}"))
    })?;
    // ShapedKubeJSRecipe uses ItemStack.STRICT_CODEC. Replacement actions
    // use ItemStack.CODEC and may return more than the item's normal limit.
    let output = &recipe.result;
    let patch = output.components().map(|c| c.as_nbt());
    let limit = match patch.and_then(|p| p.get(&"minecraft:max_stack_size".into())) {
        Some(Tag::Int(n)) if *n > 0 => *n as u32,
        Some(_) => return Err("invalid output stack size component".into()),
        None if patch.is_some_and(|p| p.contains_key(&"!minecraft:max_stack_size".into())) => 1,
        None => host.max_stack_size(output.item()).ok_or("missing output stack limit")?,
    };
    if output.count() > limit {
        return Err(format!("result count {} exceeds item limit {limit}", output.count()));
    }
    let mut defaults = HashMap::new();
    for &key in recipe.keys() {
        if defaults.contains_key(&key) { continue }
        let stack = ItemStack::new(key, 1).ok_or("invalid item key")?;
        let remainder = host.item_crafting_remainder(&stack);
        let max_damage = host.max_damage(key).ok_or_else(|| format!("missing item metadata {}", key.id(host)))?;
        defaults.insert(key, Defaults { remainder, max_damage });
    }
    Ok(Bound { recipe, defaults })
}

/// The owning serializer writes its decoded, type-free value. The engine has
/// already resolved ID overrides and removals before building this snapshot.
pub(crate) fn bind_published(host: &dyn Host, rows: impl IntoIterator<Item = (String, String, String)>) {
    replace_tables(&SERVER, rows, |kind, body| bind(host, kind, body));
}

fn replace_tables<T>(
    store: &RwLock<Option<Tables<T>>>,
    rows: impl IntoIterator<Item = (String, String, String)>,
    mut binder: impl FnMut(&'static str, &Value) -> Result<T, String>,
) {
    *store.write().unwrap_or_else(|e| e.into_inner()) = None;
    let mut next = Tables::new();
    for (id, serializer, json) in rows {
        let kind = match serializer.as_str() {
            SHAPED => SHAPED,
            SHAPELESS => SHAPELESS,
            _ => continue,
        };
        let body: Value = match serde_json::from_str(&json) {
            Ok(body) => body,
            Err(error) => {
                eprintln!("[KubeJS] {id} cannot match: {error}");
                continue;
            }
        };
        match binder(kind, &body) {
            Ok(recipe) => {
                // Serializer::write returns the exact String used by matches,
                // assemble and remaining_items, including any component keys.
                next.entry(kind).or_default().insert(json, Arc::new(recipe));
            }
            Err(error) => eprintln!("[KubeJS] {id} cannot match: {error}"),
        }
    }
    *store.write().unwrap_or_else(|e| e.into_inner()) = Some(next);
}

impl Serializer {
    fn bound(&self, json: &str) -> Option<Arc<Bound>> {
        SERVER.read().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(self.0)?.get(json).cloned()
    }
}

impl CraftingRecipeKind for Serializer {
    type Value = String;

    fn codec(&self) -> Option<CraftingRecipeCodec<String>> {
        Some(CraftingRecipeCodec::wire())
    }

    fn decode(&self, json: &str) -> Result<String, String> {
        let body: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Recipe::parse(self.0, &body, |_| Ok(vec![()]), |_| Ok(()))?;
        Ok(body.to_string())
    }

    fn write(&self, value: &String) -> Result<String, String> {
        Ok(value.clone())
    }

    fn matches(&self, value: &String, grid: CraftingGrid) -> bool {
        let Some(bound) = self.bound(value) else { return false };
        let cells: Vec<_> = grid.cells.iter().map(|c| c.as_ref().map(ItemStack::item)).collect();
        bound.recipe.matches(&cells, grid.width as usize)
    }

    fn assemble(&self, value: &String, grid: CraftingGrid) -> Option<ItemStack> {
        let bound = self.bound(value)?;
        let cells: Vec<_> = grid.cells.iter().map(|c| c.as_ref().map(ItemStack::item)).collect();
        bound.recipe.matches(&cells, grid.width as usize).then(|| bound.recipe.result.clone())
    }

    fn remaining_items(&self, value: &String, grid: CraftingGrid) -> Option<Vec<Option<ItemStack>>> {
        let bound = self.bound(value)?;
        let stride = grid.width as usize;
        let cells: Vec<_> = grid.cells.iter().map(|c| c.as_ref().map(ItemStack::item)).collect();
        // None delegates the whole grid to the game's stack-aware item hooks.
        // On a mixed grid the API only exposes data remainders via Host.
        if !bound.recipe.matches(&cells, stride) { return None }
        let plan = bound.recipe.returns(&cells, stride, |slot| {
            let stack = grid.cells[slot].as_ref().unwrap();
            (stack.damage(), max_damage(stack, bound.defaults[&stack.item()].max_damage))
        })?;
        let mut result = Vec::with_capacity(plan.len());
        for (cell, action) in grid.cells.into_iter().zip(plan) {
            result.push(match action {
                Return::Empty => None,
                Return::Default => bound.defaults.get(&cell?.item())?.remainder.clone(),
                Return::Replace(item) => Some(item.clone()),
                Return::KeepOne => {
                    let mut item = cell?;
                    item.set_count(1).ok()?;
                    Some(item)
                }
                Return::Damaged(damage) => {
                    let mut item = cell?;
                    item.set_damage(damage);
                    Some(item)
                }
            });
        }
        Some(result)
    }
}

fn max_damage(stack: &ItemStack, default: u32) -> u32 {
    let Some(patch) = stack.components().map(|v| v.as_nbt()) else { return default };
    if patch.contains_key(&"!minecraft:max_damage".into()) { return 0 }
    match patch.get(&"minecraft:max_damage".into()) {
        Some(Tag::Int(value)) => (*value).max(0) as u32,
        _ => default,
    }
}

#[cfg(test)]
mod tests;
