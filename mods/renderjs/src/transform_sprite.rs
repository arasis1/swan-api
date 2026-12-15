fn transform_sprite(
    game: &Game<'_>,
    batch: &mut HudBatch,
    name: &str,
    src: [f32; 4],
    dst: [f32; 4],
    tint: Option<u32>,
) -> core::ops::ControlFlow<bool> {
    // Consume before re-entry so the original and nested decorations draw once.
    let Some(transform) = renderjs::take_transform() else {
        return core::ops::ControlFlow::Continue(());
    };
    let start = batch.vertices.len();
    let result = game.native_sprite(batch, name, src, dst, tint);
    for vertex in &mut batch.vertices[start..] {
        vertex.pos = transform(vertex.pos);
    }
    core::ops::ControlFlow::Break(result)
}
