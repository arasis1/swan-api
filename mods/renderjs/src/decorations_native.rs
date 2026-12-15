fn after_item_decorations(
    game: &Game<'_>,
    stack: &ItemStack,
    x: f32,
    y: f32,
    draw: &mut HudBatch,
    original: impl FnOnce(&Game<'_>, &ItemStack, f32, f32, &mut HudBatch) -> (),
) {
    use horizon_gameplay::api_values::TryIntoApi;

    original(game, stack, x, y, draw);
    let Some(callbacks) = renderjs::global_decorations() else { return };
    let Ok(value) = stack.try_into_api() else { return };
    let mut context = crate::game::host::draw::GameDrawContext::new(game, draw);
    callbacks.paint(game, &mut context, &value, [x, y], |ctx, _, at, size| {
        // GuiGraphics.renderItem draws only the model. DrawContext::item_stack
        // would call native_item_decorations again for this very stack.
        let start = ctx.surface.vertices.len();
        game.draw_item_model(ctx.surface, stack, at[0], at[1]);
        ctx.surface.scale_since(start, at[0], at[1], size / 16.0, size / 16.0);
        true
    });
}
