// 11cd4438 preload_sync_data. Map the worker result before SyncPreload::adopt.
fn pack_potion_preload_sync_data(item_data: &Arc<ItemData>) -> Option<SyncPreload> {
    let generation = item_data.defaults().generation();
    if !SYNC.try_lock().is_ok_and(|sync| {
        sync.damage.is_none()
            && sync
                .data
                .as_ref()
                .is_none_or(|cached| cached.generation != generation)
    }) {
        return None;
    }
    let root = item_data.root().to_owned();
    let item_data = Arc::clone(item_data);
    // Loading recipes asks mods' ingredient and recipe property set hooks, wasm mods included.
    horizon_guest_stack::spawn("Server data preload".into(), move || {
        let none = horizon_world::loot::PackOverlay::NONE;
        SyncData::load(
            item_data.root(),
            &none,
            item_data.defaults(),
            server_sources(item_data.root(), &item_data, &none)
                .map_err(|error| error.to_string())?
                .as_ref(),
        )
        .and_then(pack_potion_wire::mapped)
    })
    .map(|worker| SyncPreload {
        root,
        generation,
        worker,
    })
    .ok()
}
