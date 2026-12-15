fn transform_item_stack(
    game: &Game<'_>,
    batch: &mut HudBatch,
    stack: &ItemStack,
    at: [f32; 2],
    size: f32,
) -> core::ops::ControlFlow<bool> {
    // Consume before re-entry so the original and nested decorations draw once.
    let Some(transform) = renderjs::take_transform() else {
        return core::ops::ControlFlow::Continue(());
    };
    let start = batch.vertices.len();
    let result = game.native_item_stack(batch, stack, at, size);
    for vertex in &mut batch.vertices[start..] {
        vertex.pos = transform(vertex.pos);
    }
    core::ops::ControlFlow::Break(result)
}
