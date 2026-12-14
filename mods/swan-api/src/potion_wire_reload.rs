// Apply the same mapping before the stock reload restores features and shares the result.
fn pack_potion_reload(
    root: &std::path::Path,
    item_data: &ItemData,
    overlay: &horizon_world::loot::PackOverlay,
    kept: &SyncData,
    sources: &ResolvedSources,
) -> std::result::Result<Arc<SyncData>, String> {
    SyncData::reload(root, overlay, kept, item_data.defaults(), sources)
        .and_then(pack_potion_wire::mapped)
        .map(|mut sync| {
            sync.features.clone_from(&kept.features);
            Arc::new(sync)
        })
}
