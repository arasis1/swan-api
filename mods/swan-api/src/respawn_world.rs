use super::{Game, Respawn, pack_respawn_column::prepare_column};

// resolve has entered the world spawn level and owns restoration on every exit.
pub(super) fn find_world(game: &mut Game<'_>, conn: u32) -> std::result::Result<Respawn, String> {
    if game.lan.as_ref().and_then(|host| host.hub.guest(conn)).is_none() {
        return Err("world spawn: respawning player is no longer connected".into());
    }
    // world_spawn_trip centers this block, then arrive_server_trips floors it.
    let suggestion = game.level.world_spawn
        .ok_or_else(|| "world spawn: level has no spawn point".to_owned())?;
    let dim = game.dim;
    // Before Hub::respawn, the guest still carries the dead player's angles.
    // Hub::respawn uses TickCtx.spawn_angle for the new body by default.
    let [yaw, pitch] = game.level.world_spawn_angle;
    let mut finder = None;
    loop {
        match game.search_spawn(suggestion, &mut finder) {
            Ok(at) => return Ok(Respawn { dim, at, yaw, pitch }),
            Err(chunk) => {
                // search_spawn already rewound the pending candidate. Reuse its
                // finder so retries keep both the walk and its single RNG draw.
                prepare_column(game, chunk, true)?;
                if !game.streaming.is_lit(chunk.0, chunk.1) {
                    return Err(format!("world spawn: column {chunk:?} is still unlit"));
                }
            }
        }
    }
}
