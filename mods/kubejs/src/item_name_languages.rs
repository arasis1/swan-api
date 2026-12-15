fn item_name_languages(
    root: &std::path::Path,
    sources: &ModsState,
    jar_store: &std::path::Path,
) -> std::ops::ControlFlow<horizon_client::Result<ContentOverlay>> {
    use horizon_assets::resource_source::Resource;
    use std::ops::ControlFlow;

    // Only HEAD supports this body. Consume the flag on entry, before any
    // original work, so errors and nested loads cannot skip a later merge.
    std::thread_local! {
        static ENTER_ORIGINAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if ENTER_ORIGINAL.replace(false) {
        return ControlFlow::Continue(());
    }
    ENTER_ORIGINAL.set(true);
    let result = content_overlay(root, sources, jar_store);
    ControlFlow::Break(result.and_then(|mut overlay| {
        let files = kubejs::item_name_languages(|path| overlay.root.source().read(path).ok())?;
        if !files.is_empty() {
            let sprites = overlay.root.runtime_block_sprites().to_vec();
            let layer = files.into_iter().map(|(path, bytes)| (path, Resource::bytes(bytes))).collect();
            overlay.root = overlay.root.with_runtime_textures(layer, sprites);
        }
        Ok(overlay)
    }))
}
