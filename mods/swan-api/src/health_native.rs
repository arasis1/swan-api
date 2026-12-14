fn after_health_dispatch(
    returned: (),
    game: &mut Game<'_>,
    inputs: &mod_api::client::hud_layout::HealthInputs,
    wi: i32,
    hi: i32,
    draws: &mut Option<Vec<GuiDraw>>,
) -> () {
    use crate::game::api_values::{TryIntoApi, TryIntoEngine};

    if draws.is_some() { return returned }
    let event = mod_api::HealthHudEvent { inputs, wi, hi };
    let Some(active) = swan_api::health::__begin_with_frame(&event, || {
        let local_camera = !game.studio.flying() && game.spectated_camera_snapshot().is_none();
        let can_hurt = !game.creative && !game.spectator();
        let player = game.player.as_mut()?;
        let effects = &game.potions.effects;
        // 11cd4438 HealthHud::layout_into_with_heart_blink uses h - 39 for both.
        let base = 39;
        Some(swan_api::health::Frame {
            local_camera,
            hidden: game.ui.hide_gui,
            can_hurt,
            poisoned: effects.get("poison").is_some(),
            wither: effects.get("wither").is_some(),
            frozen: player.is_fully_frozen(),
            toughness: player.attribute("minecraft:armor_toughness").ok(),
            exhaustion: player.health.food.exhaustion,
            peaceful: game.ui.difficulty == 0,
            natural_regeneration: (game.remote.is_none() && game.integrated.is_none())
                .then_some(game.world.health_rules.natural_regeneration),
            health_height: base,
            food_height: (inputs.vehicle_hearts == 0).then_some(base),
        })
    }) else {
        return returned;
    };

    // Same state and RNG sequence as hud_layers_into's None branch. Once run,
    // always return Some, even on conversion failure, to avoid a second tick.
    let mut blink = game.health_hud.heart_blink(inputs.tick);
    game.native_heart_blink(&mut blink);
    let mut rows = Vec::new();
    game.health_hud.layout_into_with_heart_blink(inputs, wi, hi, blink, &mut rows);
    if let Ok(stock) = rows.try_into_api() {
        if let Some(commands) = active.compose(&event, &stock) {
            if let Ok(updated) = commands.try_into_engine(&()) {
                rows = updated;
            }
        }
    }
    *draws = Some(rows);
    returned
}
