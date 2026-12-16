//! Potion brewing recipe models, filters, and runtime registry.
//!
//! Mirrors `com.almostreliable.morejs.features.potion.*`.

use crate::util::{ItemPredicate, normalize_id};
use std::sync::{LazyLock, RwLock};

/// Standard potion-to-potion brewing mix (`PotionBrewing.Mix<Potion>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PotionBrewingMix {
    pub input_potion: String,
    pub ingredient: ItemPredicate,
    pub output_potion: String,
    pub is_vanilla: bool,
}

impl PotionBrewingMix {
    pub fn new(input_potion: &str, ingredient: &str, output_potion: &str) -> Self {
        Self {
            input_potion: normalize_id(input_potion),
            ingredient: ItemPredicate::parse(ingredient),
            output_potion: normalize_id(output_potion),
            is_vanilla: false,
        }
    }

    pub fn vanilla(input_potion: &str, ingredient: &str, output_potion: &str) -> Self {
        Self {
            is_vanilla: true,
            ..Self::new(input_potion, ingredient, output_potion)
        }
    }
}

/// Custom item-to-item brewing mix (`IBrewingRecipe` / `CustomBrewingFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomBrewingMix {
    pub input: ItemPredicate,
    pub ingredient: ItemPredicate,
    pub output_item: String,
    pub is_vanilla: bool,
}

impl CustomBrewingMix {
    pub fn new(input: &str, ingredient: &str, output_item: &str) -> Self {
        Self {
            input: ItemPredicate::parse(input),
            ingredient: ItemPredicate::parse(ingredient),
            output_item: normalize_id(output_item),
            is_vanilla: false,
        }
    }
}

/// Filter for removing potion brewing mixes (`PotionBrewingFilter`).
#[derive(Debug, Clone, Default)]
pub struct PotionBrewingFilter {
    pub input_potion: Option<String>,
    pub ingredient_item: Option<String>,
    pub output_potion: Option<String>,
}

impl PotionBrewingFilter {
    pub fn by_input(potion: &str) -> Self {
        Self {
            input_potion: Some(normalize_id(potion)),
            ..Self::default()
        }
    }

    pub fn by_ingredient(item: &str) -> Self {
        Self {
            ingredient_item: Some(normalize_id(item)),
            ..Self::default()
        }
    }

    pub fn by_output(potion: &str) -> Self {
        Self {
            output_potion: Some(normalize_id(potion)),
            ..Self::default()
        }
    }

    pub fn matches<F>(&self, mix: &PotionBrewingMix, mut tag_lookup: F) -> bool
    where
        F: FnMut(&str, &str) -> bool,
    {
        if let Some(input) = &self.input_potion
            && mix.input_potion != *input
        {
            return false;
        }
        if let Some(ing) = &self.ingredient_item
            && !mix.ingredient.matches(ing, &mut tag_lookup)
        {
            return false;
        }
        if let Some(output) = &self.output_potion
            && mix.output_potion != *output
        {
            return false;
        }
        true
    }
}

/// Filter for removing custom brewing mixes (`CustomBrewingFilter`).
#[derive(Debug, Clone, Default)]
pub struct CustomBrewingFilter {
    pub input_item: Option<String>,
    pub ingredient_item: Option<String>,
    pub output_item: Option<ItemPredicate>,
}

impl CustomBrewingFilter {
    pub fn matches<F>(&self, mix: &CustomBrewingMix, mut tag_lookup: F) -> bool
    where
        F: FnMut(&str, &str) -> bool,
    {
        if let Some(input) = &self.input_item
            && !mix.input.matches(input, &mut tag_lookup)
        {
            return false;
        }
        if let Some(ing) = &self.ingredient_item
            && !mix.ingredient.matches(ing, &mut tag_lookup)
        {
            return false;
        }
        if let Some(out) = &self.output_item
            && !out.matches(&mix.output_item, &mut tag_lookup)
        {
            return false;
        }
        true
    }
}

/// Collector for `MoreJSEvents.potionBrewing` (`PotionBrewingRegisterEvent`).
#[derive(Debug, Default)]
pub struct PotionBrewingRegisterEvent {
    pub added_potions: Vec<PotionBrewingMix>,
    pub added_custom: Vec<CustomBrewingMix>,
    pub potion_removals: Vec<PotionBrewingFilter>,
    pub custom_removals: Vec<CustomBrewingFilter>,
}

impl PotionBrewingRegisterEvent {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_potion_brewing(&mut self, ingredient: &str, input_potion: &str, output_potion: &str) {
        self.added_potions
            .push(PotionBrewingMix::new(input_potion, ingredient, output_potion));
    }

    pub fn add_custom_brewing(&mut self, ingredient: &str, input: &str, output_item: &str) {
        self.added_custom
            .push(CustomBrewingMix::new(input, ingredient, output_item));
    }

    pub fn remove_by_potion(&mut self, filter: PotionBrewingFilter) {
        self.potion_removals.push(filter);
    }

    pub fn remove_by_custom(&mut self, filter: CustomBrewingFilter) {
        self.custom_removals.push(filter);
    }
}

/// Runtime registry for potion and custom brewing recipes.
#[derive(Debug, Default)]
pub struct PotionBrewingRegistry {
    potion_mixes: Vec<PotionBrewingMix>,
    custom_mixes: Vec<CustomBrewingMix>,
}

impl PotionBrewingRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed_potion_mix(&mut self, mix: PotionBrewingMix) {
        self.potion_mixes.push(mix);
    }

    pub fn seed_custom_mix(&mut self, mix: CustomBrewingMix) {
        self.custom_mixes.push(mix);
    }

    pub fn apply_event<F>(&mut self, event: &PotionBrewingRegisterEvent, mut tag_lookup: F)
    where
        F: FnMut(&str, &str) -> bool,
    {
        for filter in &event.potion_removals {
            self.potion_mixes
                .retain(|mix| !filter.matches(mix, &mut tag_lookup));
        }
        for filter in &event.custom_removals {
            self.custom_mixes
                .retain(|mix| !filter.matches(mix, &mut tag_lookup));
        }
        self.potion_mixes.extend(event.added_potions.iter().cloned());
        self.custom_mixes.extend(event.added_custom.iter().cloned());
    }

    pub fn resolve_potion<F>(
        &self,
        input_potion: &str,
        ingredient_item: &str,
        mut tag_lookup: F,
    ) -> Option<&str>
    where
        F: FnMut(&str, &str) -> bool,
    {
        let norm_in = normalize_id(input_potion);
        let norm_ing = normalize_id(ingredient_item);
        self.potion_mixes
            .iter()
            .find(|mix| {
                mix.input_potion == norm_in && mix.ingredient.matches(&norm_ing, &mut tag_lookup)
            })
            .map(|mix| mix.output_potion.as_str())
    }

    pub fn resolve_custom<F>(
        &self,
        input_item: &str,
        ingredient_item: &str,
        mut tag_lookup: F,
    ) -> Option<&str>
    where
        F: FnMut(&str, &str) -> bool,
    {
        let norm_in = normalize_id(input_item);
        let norm_ing = normalize_id(ingredient_item);
        self.custom_mixes
            .iter()
            .find(|mix| {
                mix.input.matches(&norm_in, &mut tag_lookup)
                    && mix.ingredient.matches(&norm_ing, &mut tag_lookup)
            })
            .map(|mix| mix.output_item.as_str())
    }

    pub fn potion_mixes(&self) -> &[PotionBrewingMix] {
        &self.potion_mixes
    }

    pub fn custom_mixes(&self) -> &[CustomBrewingMix] {
        &self.custom_mixes
    }

    pub fn clear(&mut self) {
        self.potion_mixes.clear();
        self.custom_mixes.clear();
    }
}

static BREWING_REGISTRY: LazyLock<RwLock<PotionBrewingRegistry>> =
    LazyLock::new(|| RwLock::new(PotionBrewingRegistry::new()));

pub fn with_brewing_registry<R>(f: impl FnOnce(&PotionBrewingRegistry) -> R) -> R {
    let guard = BREWING_REGISTRY.read().unwrap_or_else(|p| p.into_inner());
    f(&guard)
}

pub fn with_brewing_registry_mut<R>(f: impl FnOnce(&mut PotionBrewingRegistry) -> R) -> R {
    let mut guard = BREWING_REGISTRY.write().unwrap_or_else(|p| p.into_inner());
    f(&mut guard)
}

pub fn reset_brewing_registry() {
    with_brewing_registry_mut(PotionBrewingRegistry::clear);
}
