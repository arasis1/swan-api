// Adopt only the table that built this root, preserving an already registered
// overlay. Both views must reach the same pre-resolution callback.
fn pack_initial_conditions_sources(
    root: &std::path::Path,
    item_data: &ItemData,
    overlay: &horizon_world::loot::PackOverlay,
) -> std::ops::ControlFlow<std::io::Result<Arc<ResolvedSources>>> {
    use horizon_world::conditions::LoadConditions;
    use horizon_world::native_load_context::DataLoadOrigin;
    use std::ops::ControlFlow;
    let adopted = horizon_mod_package::enabled::EnabledMods::read(root).ok().and_then(|inventory| {
        let bare = LoadConditions::new(inventory.server_ids());
        let table = swan_api::load_conditions::__adopt::<LoadConditions>(
            root,
            !overlay.conditions.has_registered() && *overlay.conditions == bare,
        )?;
        let conditions = table.with_mod_inventory(inventory.server_ids());
        (conditions.feature_flags() == bare.feature_flags()).then_some(conditions)
    });
    let bound = horizon_world::loot::PackOverlay {
        conditions: adopted.as_ref().unwrap_or(overlay.conditions),
        files: overlay.files,
    };
    pack_recipe_sources::intercept(root, item_data, &bound, pack_recipe_sources::Load::Initial)?;
    if adopted.is_none() {
        return ControlFlow::Continue(());
    }
    let context = item_data.context();
    ControlFlow::Break(if context.origin() == DataLoadOrigin::ServerDataLoad {
        server_sources_with(root, item_data, &bound, || Ok(context.clone()))
    } else {
        ResolvedSources::load(root, &bound, context)
            .map(Arc::new)
            .map_err(|error| std::io::Error::other(error.to_string()))
    })
}
