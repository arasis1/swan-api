// 11cd4438 initial_sources. load_world_rest passes a fresh unregistered
// LoadConditions::new(inventory) for the prepared root. Adopt the table that
// built exactly this root, then run the stock body with it; otherwise the
// stock body runs unchanged and keeps refusing unknown conditions.
fn pack_initial_conditions_sources(
    root: &std::path::Path,
    item_data: &ItemData,
    overlay: &horizon_world::loot::PackOverlay,
) -> std::ops::ControlFlow<std::io::Result<Arc<ResolvedSources>>> {
    use horizon_world::conditions::LoadConditions;
    use horizon_world::native_load_context::DataLoadOrigin;
    use std::ops::ControlFlow;
    let Ok(inventory) = horizon_mod_package::enabled::EnabledMods::read(root) else {
        return ControlFlow::Continue(());
    };
    let bare = LoadConditions::new(inventory.server_ids());
    let Some(table) = swan_api::load_conditions::__adopt::<LoadConditions>(
        root,
        !overlay.conditions.has_registered() && *overlay.conditions == bare,
    ) else {
        return ControlFlow::Continue(());
    };
    // Same mod list and feature flags as the stock view; only the handlers differ.
    let conditions = table.with_mod_inventory(inventory.server_ids());
    if conditions.feature_flags() != bare.feature_flags() {
        return ControlFlow::Continue(());
    }
    let bound = horizon_world::loot::PackOverlay {
        conditions: &conditions,
        files: overlay.files,
    };
    let context = item_data.context();
    ControlFlow::Break(if context.origin() == DataLoadOrigin::ServerDataLoad {
        server_sources_with(root, item_data, &bound, || Ok(context.clone()))
    } else {
        ResolvedSources::load(root, &bound, context)
            .map(Arc::new)
            .map_err(|error| std::io::Error::other(error.to_string()))
    })
}
