fn transform_text(
    game: &Game<'_>,
    batch: &mut HudBatch,
    text: &str,
    at: [f32; 2],
    color: u32,
    shadow: bool,
) -> core::ops::ControlFlow<()> {
    // Consume before re-entry so the original and nested decorations draw once.
    let Some(transform) = renderjs::take_transform() else {
        return core::ops::ControlFlow::Continue(());
    };
    let start = batch.vertices.len();
    let result = game.native_text(batch, text, at, color, shadow);
    for vertex in &mut batch.vertices[start..] {
        vertex.pos = transform(vertex.pos);
    }
    core::ops::ControlFlow::Break(result)
}
