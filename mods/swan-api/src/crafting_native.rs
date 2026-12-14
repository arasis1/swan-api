fn crafting_candidates(
    game: &Game<'_>,
    level: LevelRef,
    recipe_type: &mod_api::Identifier,
    inputs: &RecipeInput,
) -> ::core::ops::ControlFlow<Result<Option<RecipeMatch>, RecipeLookupError>> {
    use ::core::ops::ControlFlow;
    use horizon_client::crafting::{Recipe as Rule, Recipes as Table, Special};
    use horizon_gameplay::api_values::{TryIntoApi, recipe_inputs};
    use swan_api::crafting::{self, Candidates};

    let handled = crafting::dispatch(level, recipe_type, inputs, |declared| {
        game.native_level_world(level).ok_or("unavailable crafting level")?;
        let RecipeInput::Crafting { width, height, slots } = inputs else {
            return Err("expected crafting input".into());
        };
        let size = *width as usize;
        let grid = slots.iter().map(|slot| {
            slot.as_ref().map(|stack| {
                recipe_inputs::stack(stack, game.items())
                    .map_err(|_| "invalid crafting item")
            }).transpose()
        }).collect::<Result<Vec<_>, _>>()?;
        let snapshot = mod_api::CraftingGrid::new(*width, *height, slots.clone())
            .map_err(|_| "invalid crafting grid")?;
        let recipes = game.recipes();
        let scale = |id: i32| game.maps.data.get(&id).map(|m| m.scale);
        // A single-rule table cannot enter crafting_recipe_choice. Keep only facts
        // consulted by the special rules (inputs and their output templates).
        let mut single = Table {
            mod_read_only: Vec::new(),
            mod_crafting: false,
            crafting: Vec::with_capacity(1),
            cooking: Vec::new(),
            by_type: Default::default(),
            meta: Default::default(),
            facts: Default::default(),
            curses: recipes.curses.clone(),
            cook_index: Default::default(),
            property_additions: Default::default(),
        };
        for stack in grid.iter().flatten() {
            if let Some(facts) = recipes.facts.get(&stack.item) {
                single.facts.insert(stack.item.clone(), facts.clone());
            }
        }
        // getRecipesFor completes the match pass before either consumer reads results.
        let occupied = grid.iter().flatten().count();
        let mut matches = Vec::new();
        for (id, rule) in &recipes.crafting {
            if let Rule::Mod(owner) = rule {
                if owner.handler.matches(&owner.value, snapshot.clone()) {
                    matches.push((id, rule));
                }
                continue;
            }
            // Avoid cloning rules the engine rejects on ingredient count alone.
            match rule {
                Rule::Shaped { cells, .. } if cells.iter().flatten().count() != occupied => continue,
                Rule::Shapeless { ingredients, .. } if ingredients.len() != occupied => continue,
                _ => {}
            }

            if let Rule::Special(special) = rule {
                use Special::*;
                let template = match special {
                    BannerDuplicate { result, .. } | ShieldDecoration { result, .. }
                    | Transmute { result, .. } | Dye { result, .. } | Imbue { result, .. }
                    | BookCloning { result, .. } | FireworkRocket { result, .. }
                    | FireworkStar { result, .. } | FireworkStarFade { result, .. }
                    | MapExtending { result, .. } | DecoratedPot { result, .. } => Some(result),
                    RepairItem => None,
                };
                if let Some(key) = template.and_then(|t| t.item.as_ref()) {
                    if let Some(facts) = recipes.facts.get(key) {
                        single.facts.insert(key.clone(), facts.clone());
                    }
                }
            }
            single.crafting.clear();
            single.crafting.push((id.clone(), rule.clone()));
            // recipe_matches supplies no map scale. The original map extension
            // recipe needs the level's scale and always makes one map on success.
            let matched = if matches!(rule, Rule::Special(Special::MapExtending { .. })) {
                single.find_with(&game.loop_context, &grid, size, &scale).is_some()
            } else {
                single.recipe_matches(&game.loop_context, id, &grid, size)
            };
            if matched {
                matches.push((id, rule));
            }
        }
        // 1.21.1 CustomRecipe declares EMPTY (AirItem delegates to the block).
        // Rockets, stars and map extension have their own declared stacks.
        let special_result = |id: &str, special: &Special| {
            use Special::*;
            match special {
                FireworkRocket { .. } => Ok((Some("minecraft:firework_rocket"), "item.minecraft.firework_rocket")),
                FireworkStar { .. } => Ok((Some("minecraft:firework_star"), "item.minecraft.firework_star")),
                MapExtending { .. } => Ok((Some("minecraft:map"), "item.minecraft.map")),
                Transmute { .. } if !matches!(qualified(id).as_str(),
                    "minecraft:map_cloning" | "minecraft:shulker_box_coloring") =>
                    Err(format!("{id}: unknown transmute declaration")),
                Transmute { .. } | BannerDuplicate { .. } | ShieldDecoration { .. }
                | Dye { .. } | Imbue { .. } | BookCloning { .. } | FireworkStarFade { .. }
                | DecoratedPot { .. } | RepairItem => Ok((None, "block.minecraft.air")),
            }
        };
        // NeoForge 21.1.268 RecipeManager.getRecipesFor uses stable Java String
        // order on the declared stack, even when the assembly will be empty.
        // ItemStack.getDescriptionId has no recipe-id argument. Equal fixed
        // declarations therefore tie even without an item description provider.
        // Compare the complete template patch, including explicit removals.
        let tied = match matches.first() {
            Some((_, Rule::Shaped { result, .. } | Rule::Shapeless { result, .. }))
                if result.item.is_some() =>
            {
                matches.iter().skip(1).all(|(_, rule)| match rule {
                    Rule::Shaped { result: other, .. } | Rule::Shapeless { result: other, .. } =>
                        result.item == other.item && result.count == other.count
                            && result.components == other.components,
                    _ => false,
                })
            }
            _ => false,
        };
        if matches.len() > 1 && !tied {
            let mut keyed = Vec::with_capacity(matches.len());
            for (id, rule) in matches {
                let key = match rule {
                    Rule::Shaped { result, .. } | Rule::Shapeless { result, .. } => {
                        let stack = result.create();
                        let api = stack.try_into_api().map_err(|_| format!("{id}: invalid result"))?;
                        crafting::fixed_description(&stack.item, &qualified(id), &api)?
                    }
                    Rule::Special(special) => special_result(id, special)?.1.to_owned(),
                    Rule::Mod(owner) =>
                        crafting::description(&owner.serializer, &qualified(id), &owner.value)?,
                };
                keyed.push((key, (id, rule)));
            }
            keyed.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            matches = keyed.into_iter().map(|(_, entry)| entry).collect();
        }
        let mut found = Candidates::default();
        for (id, rule) in matches {
            if declared {
                let item = match rule {
                    Rule::Shaped { result, .. } | Rule::Shapeless { result, .. } =>
                        Some(result.item.as_deref().ok_or_else(|| format!("{id}: missing result"))?.to_owned()),
                    Rule::Special(special) => special_result(id, special)?.0.map(str::to_owned),
                    Rule::Mod(owner) => {
                        let item = crafting::declaration(&owner.serializer, &qualified(id), &owner.value)?;
                        if let Some(key) = &item {
                            mod_api::__private::item_key(key)
                                .ok_or_else(|| format!("{id}: unregistered declaration {key}"))?;
                        }
                        item
                    }
                };
                found.items.push(item);
            } else if let Rule::Mod(owner) = rule {
                // CompactingUtil rechecks matches before assembling each candidate.
                if owner.handler.matches(&owner.value, snapshot.clone())
                    && let Some(stack) = owner.handler.assemble(&owner.value, snapshot.clone())
                {
                    recipe_inputs::stack(&stack, game.items())
                        .map_err(|_| format!("{id}: invalid assembly"))?;
                    found.outputs.push(stack);
                }
            } else {
                single.crafting.clear();
                single.crafting.push((id.clone(), rule.clone()));
                if let Some((_, output)) = single.find_with(&game.loop_context, &grid, size, &scale)
                    && output.count > 0
                {
                    found.outputs.push(output.try_into_api().map_err(|_| format!("{id}: invalid assembly"))?);
                }
            }
        }
        Ok(found)
    });
    if handled { ControlFlow::Break(Ok(None)) } else { ControlFlow::Continue(()) }
}
