// 11cd4438 content_root_with_conditions. Keep the registered table the stock
// root was built with, for that root only (swan_api::load_conditions).
fn pack_initial_conditions_publish(
    root: &std::path::Path,
    jars: &std::path::Path,
    mods: &[horizon_client::mod_content::ContentMod],
    cache: &std::path::Path,
    inventory: &horizon_mod_package::enabled::EnabledMods,
    conditions: &horizon_world::conditions::LoadConditions,
    original: impl FnOnce(&std::path::Path, &std::path::Path, &[horizon_client::mod_content::ContentMod], &std::path::Path, &horizon_mod_package::enabled::EnabledMods, &horizon_world::conditions::LoadConditions) -> horizon_client::Result<std::path::PathBuf>,
) -> horizon_client::Result<std::path::PathBuf> {
    let result = original(root, jars, mods, cache, inventory, conditions);
    // resource_root_with_conditions' own rule: only content with registered
    // handlers stamps the build time into the root, making the path unique.
    let has_content = mods.iter().any(|m| {
        !m.jars.is_empty()
            || !m.content.is_empty()
            || !m.content.blocks.is_empty()
            || !m.content.items.is_empty()
            || !m.content.block_entity_types.is_empty()
            || !m.content.vanilla_shapes.is_empty()
    });
    swan_api::load_conditions::__record(
        &result,
        has_content && conditions.has_registered() && conditions.feature_flags().is_none(),
        || conditions.clone(),
    );
    result
}
