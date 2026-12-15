fn pack_recipe_prepare_server_sources(
    root: &std::path::Path,
    item_data: &ItemData,
    overlay: &horizon_world::loot::PackOverlay,
) -> std::ops::ControlFlow<std::io::Result<Arc<ResolvedSources>>> {
    pack_recipe_sources::intercept(root, item_data, overlay, pack_recipe_sources::Load::Reload)
}
