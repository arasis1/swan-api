fn remote_forget(game: &Game<'_>, packet: &C) {
    let Some(remote) = game.remote.as_ref() else { return };
    // Inspect the old mapping before a replacement or removal changes it.
    let forget = |id: i32| {
        if remote.player_uuid(id as u32).is_some() {
            kubejs::client::forget_entity(id as u32);
        }
    };
    match packet {
        C::AddEntity(p) => forget(p.id),
        C::RemoveEntities(p) => {
            for &id in &p.ids {
                forget(id);
            }
        }
        _ => {}
    }
}
