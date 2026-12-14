fn item_name_languages(
    overlay: horizon_client::Result<ContentOverlay>,
) -> horizon_client::Result<ContentOverlay> {
    use horizon_assets::resource_source::Resource;
    let mut overlay = overlay?;
    let files = kubejs::item_name_languages(|path| overlay.root.source().read(path).ok())?;
    if !files.is_empty() {
        let sprites = overlay.root.runtime_block_sprites().to_vec();
        let layer = files.into_iter().map(|(path, bytes)| (path, Resource::bytes(bytes))).collect();
        overlay.root = overlay.root.with_runtime_textures(layer, sprites);
    }
    Ok(overlay)
}
