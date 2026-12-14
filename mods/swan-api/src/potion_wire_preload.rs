// 11cd4438 preload_sync_data. Map the worker result before SyncPreload::adopt.
// The prepared root's registered load conditions (swan_api::load_conditions)
// join the stock vanilla view; its mod list and flags stay as they were.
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
    let table = swan_api::load_conditions::__adopt::<horizon_world::conditions::LoadConditions>(
        &root, true,
    )
    .map(|table| table.with_mod_inventory(std::iter::empty::<&str>()))
    .filter(|view| view.feature_flags().is_none());
    let item_data = Arc::clone(item_data);
    // Loading recipes asks mods' ingredient and recipe property set hooks, wasm mods included.
    horizon_guest_stack::spawn("Server data preload".into(), move || {
        let none = horizon_world::loot::PackOverlay::NONE;
        let overlay = match &table {
            Some(conditions) => horizon_world::loot::PackOverlay {
                conditions,
                files: none.files,
            },
            None => none,
        };
        SyncData::load(
            item_data.root(),
            &overlay,
            item_data.defaults(),
            server_sources(item_data.root(), &item_data, &overlay)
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
