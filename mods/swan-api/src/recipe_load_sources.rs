fn pack_recipe_load_sources(
    root: &std::path::Path,
    item_data: &ItemData,
    origin: horizon_world::native_load_context::DataLoadOrigin,
    overlay: &horizon_world::loot::PackOverlay,
) -> std::ops::ControlFlow<std::io::Result<Arc<ResolvedSources>>> {
    // The server branch already delegates to server_sources.
    if origin == horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad {
        return std::ops::ControlFlow::Continue(());
    }
    pack_recipe_sources::intercept(root, item_data, overlay, pack_recipe_sources::Load::Other(origin))
}
