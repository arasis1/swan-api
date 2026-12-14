//! Ordered crafting queries. No recipe selection, remainder calculation or consumption.
use mod_api::{CraftingRecipeValue, Host, Identifier, ItemStack, LevelRef, RecipeInput};
use std::{cell::Cell, sync::RwLock};

/// Nonempty assemblies in getRecipesFor order, including duplicates and later matches.
pub fn assembled(host: &dyn Host, level: LevelRef, input: &RecipeInput) -> Result<Vec<ItemStack>, String> {
    Ok(query(host, level, input, false)?.outputs)
}

/// One getResultItem(null) item id per match. None denotes a known empty declaration.
pub fn declared_items(host: &dyn Host, level: LevelRef, input: &RecipeInput) -> Result<Vec<Option<String>>, String> {
    Ok(query(host, level, input, true)?.items)
}

/// The serializer owns the encoding and the declaration, independent of the input grid.
pub type Declaration = fn(&str, &CraftingRecipeValue) -> Result<Option<String>, String>;
/// getResultItem(registryAccess).getDescriptionId(), including stack-dependent keys.
pub type Description = fn(&str, &CraftingRecipeValue) -> Result<String, String>;
pub type FixedDescription = fn(&str, &ItemStack) -> Result<String, String>;
static OWNERS: RwLock<Vec<(&'static str, Declaration, Description)>> = RwLock::new(Vec::new());
static DESCRIPTIONS: RwLock<Vec<(&'static str, FixedDescription)>> = RwLock::new(Vec::new());

pub fn register_declaration(serializer: &'static str, owner: Declaration, description: Description) -> Result<(), String> {
    Identifier::parse(serializer).map_err(|_| format!("invalid serializer {serializer}"))?;
    let mut owners = OWNERS.write().unwrap();
    if owners.iter().any(|&(key, ..)| key == serializer) {
        return Err(format!("duplicate crafting declaration for {serializer}"));
    }
    owners.push((serializer, owner, description));
    Ok(())
}

/// Item owner for shaped/shapeless result stacks. The item id alone cannot
/// distinguish block items, custom keys and component-dependent descriptions.
pub fn register_description(item: &'static str, description: FixedDescription) -> Result<(), String> {
    Identifier::parse(item).map_err(|_| format!("invalid item {item}"))?;
    let mut owners = DESCRIPTIONS.write().unwrap();
    if owners.iter().any(|&(key, _)| key == item) {
        return Err(format!("duplicate crafting description for {item}"));
    }
    owners.push((item, description));
    Ok(())
}

#[doc(hidden)]
pub fn fixed_description(item: &str, id: &str, stack: &ItemStack) -> Result<String, String> {
    let describe = DESCRIPTIONS.read().unwrap().iter().find(|&&(key, _)| key == item)
        .map(|&(_, describe)| describe)
        .ok_or_else(|| format!("{id}: missing getDescriptionId for {item}"))?;
    describe(id, stack)
}

fn owner(serializer: &str, id: &str) -> Result<(Declaration, Description), String> {
    OWNERS.read().unwrap().iter().find(|&&(key, ..)| key == serializer)
        .map(|&(_, declare, describe)| (declare, describe))
        .ok_or_else(|| format!("{id}: unknown declaration for {serializer}"))
}

#[doc(hidden)]
pub fn description(serializer: &str, id: &str, value: &CraftingRecipeValue) -> Result<String, String> {
    let (_, describe) = owner(serializer, id)?;
    describe(id, value)
}

#[doc(hidden)]
pub fn declaration(serializer: &str, id: &str, value: &CraftingRecipeValue) -> Result<Option<String>, String> {
    let (declare, _) = owner(serializer, id)?;
    let item = declare(id, value)?;
    if let Some(key) = &item {
        Identifier::parse(key).map_err(|_| format!("{id}: invalid declared item {key}"))?;
    }
    Ok(item)
}

#[derive(Default)]
#[doc(hidden)]
pub struct Candidates {
    pub outputs: Vec<ItemStack>,
    pub items: Vec<Option<String>>,
}

const LOOKUP: &str = "swan_api:crafting_candidates";
enum Frame {
    Waiting(LevelRef, RecipeInput, bool),
    Done(Result<Candidates, String>),
}

thread_local! {
    static FRAME: Cell<Option<Frame>> = const { Cell::new(None) };
}

struct Restore(Option<Frame>);
impl Drop for Restore {
    fn drop(&mut self) {
        FRAME.set(self.0.take());
    }
}

fn query(host: &dyn Host, level: LevelRef, input: &RecipeInput, declared: bool) -> Result<Candidates, String> {
    let RecipeInput::Crafting { width, height, slots } = input else {
        return Err("expected crafting input".into());
    };
    if width != height || !(1..=3).contains(width) || slots.len() != (width * height) as usize {
        return Err("expected square crafting grid of side 1..3".into());
    }
    let _restore = Restore(FRAME.replace(Some(Frame::Waiting(level, input.clone(), declared))));
    level.recipe_for(host, &Identifier::parse(LOOKUP).unwrap(), input)
        .map_err(|e| format!("crafting candidates: {e:?}"))?;
    match FRAME.take() {
        Some(Frame::Done(result)) => result,
        _ => Err("crafting candidates not handled by level".into()),
    }
}

/// Claim only this synchronous request. Leave the slot vacant during owner calls.
#[doc(hidden)]
pub fn dispatch(level: LevelRef, kind: &Identifier, input: &RecipeInput,
    collect: impl FnOnce(bool) -> Result<Candidates, String>) -> bool {
    if kind.namespace() != "swan_api" || kind.path() != "crafting_candidates" {
        return false;
    }
    match FRAME.take() {
        Some(Frame::Waiting(expected, grid, declared)) if level == expected && input == &grid => {
            let result = collect(declared);
            FRAME.set(Some(Frame::Done(result)));
            true
        }
        other => {
            FRAME.set(other);
            false
        }
    }
}
