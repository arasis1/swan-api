fn pack_potion_drink(game: &mut Game<'_>, slot: usize, stack: &ItemStack) -> bool {
    let ominous = &*stack.item == "minecraft:ominous_bottle";
    if &*stack.item != "minecraft:potion" && !ominous {
        return false;
    }
    let eye = game.eye_position().unwrap_or_default();
    game.using = None;
    game.send_use_item_complete();
    // Consumable.onConsume: the used statistic and the consume_item
    // trigger, with the stack as drunk (before it shrinks).
    game.award_stat("used", &stack.item, 1);
    game.trigger_item("minecraft:consume_item", stack);
    game.post_entity_event("minecraft:drink", horizon_client::mobs::Who::Player);
    if ominous {
        game.drink_ominous_bottle(slot, stack);
        return true;
    }
    // PotionContents.onConsume: the potion's and the custom effects, at the
    // stack's POTION_DURATION_SCALE.
    let mut contents = brewing::contents_effects(stack);
    if let Some((id, duration, amplifier)) = stack.potion().and_then(swan_api::potions::effect)
        // PlayerEffects substitutes speed for unknown ids. Require the registered effect.
        && let Some(effect) = brewing::effect(id)
    {
        contents.insert(0, (effect.id, duration, amplifier));
    }
    let (lasting, now) = PlayerEffects::contents_effects(
        &contents,
        stack.potion_duration_scale(),
    );
    for e in lasting {
        game.add_player_effect(e);
    }
    for a in now {
        game.apply_effect_action(a);
    }
    if !game.creative {
        if let Some(s) = game.stack_in_mut(slot).as_mut() {
            s.count -= 1;
            if s.count == 0 {
                *game.stack_in_mut(slot) = None;
            }
        }
        let bottle = ItemStack::new("minecraft:glass_bottle", 1);
        if game.stack_in(slot).is_none() {
            *game.stack_in_mut(slot) = Some(bottle);
        } else if let Some(rest) = game.add_stack_to_inventory(bottle) {
            game.spawn_item(rest, eye, [0.0, 0.1, 0.0], 40);
        }
    }
    true
}
