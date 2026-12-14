// 11cd4438 cached_sync_data. Both loads are inside a closure, before Arc::new.
fn pack_potion_cached_sync_data(
    sync: &mut SyncCache,
    root: &std::path::Path,
    overlay: &horizon_world::loot::PackOverlay,
    item_data: &ItemData,
) -> std::result::Result<Arc<SyncData>, String> {
    let packs = !overlay.files.is_empty();
    let generation = item_data.defaults().generation();
    if sync
        .data
        .as_ref()
        .is_some_and(|cached| cached.generation != generation || cached.root != root)
    {
        sync.data = None;
    }
    let load = || {
        let sources =
            server_sources(root, item_data, overlay).map_err(|error| error.to_string())?;
        match &sync.damage {
            Some(damage) => SyncData::load_with_frozen_damage(
                root,
                overlay,
                damage,
                item_data.defaults(),
                &sources,
            ),
            None => SyncData::load(root, overlay, item_data.defaults(), &sources),
        }
        .and_then(pack_potion_wire::mapped)
        .map(Arc::new)
    };
    // A late vanilla preload must not replace a packed world's lazy snapshot.
    if sync.data.is_none() && sync.world_packs && !packs {
        return load();
    }
    sync.data
        .get_or_insert_with(|| Synced {
            root: root.to_owned(),
            with_packs: packs,
            generation,
            result: load(),
        })
        .result
        .clone()
}
