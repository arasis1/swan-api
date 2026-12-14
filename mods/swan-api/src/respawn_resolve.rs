use super::{Dim, Game, Respawn};

pub(in crate::game) struct Resolved {
    pub to: Respawn,
    pub copy: bool,
    pub missing: Option<crate::game::respawn_anchor::RespawnConfig>,
}

pub(in crate::game) fn resolve(
    game: &mut Game<'_>,
    conn: u32,
    own: Option<crate::game::respawn_anchor::RespawnConfig>,
    forced: Option<[f64; 3]>,
) -> std::result::Result<Resolved, String> {
    use super::{pack_respawn_column::prepare_column, pack_respawn_world::find_world};
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    // Check the old player before any anchor charge can be spent.
    let uuid = game.lan.as_ref()
        .and_then(|host| host.hub.guest(conn))
        .ok_or_else(|| "respawn: guest disconnected".to_owned())?
        .uuid;
    let listening = mod_api::__private::listened(mod_api::HookId::PlayerRespawnPosition);
    if listening && game.player(uuid).is_none() {
        return Err("respawn: old player unavailable for position event".into());
    }

    let original = game.dim;
    let candidate = catch_unwind(AssertUnwindSafe(|| -> std::result::Result<_, String> {
        if let Some(c) = own {
            game.enter_level(c.dim).map_err(|e| e.to_string())?;
            let [x, y, z] = c.pos;
            let center = (x >> 4, z >> 4);
            prepare_column(game, center, false)?;

            // Only columns intersecting stand-up offsets. A bed extends the
            // anchor's 3x3 block footprint one row toward its foot.
            let state = game.world.block(x, y, z);
            let facing = if game.is_bed(state) && game.bed_sets_spawn(state) {
                Some(game.bed_forward(state))
            } else if game.is_anchor(state) && game.anchor_works() {
                Some([0; 3])
            } else {
                None
            };
            if let Some([fx, _, fz]) = facing {
                let columns = |p: i32, f: i32| {
                    let foot = p.saturating_sub(f);
                    (p.min(foot).saturating_sub(1) >> 4)..=(p.max(foot).saturating_add(1) >> 4)
                };
                for cz in columns(z, fz) {
                    for cx in columns(x, fx) {
                        if (cx, cz) != center {
                            prepare_column(game, (cx, cz), false)?;
                        }
                    }
                }
            }

            // The stock lookup includes BlockPart and consumes a valid
            // non-forced anchor once. A refused turn is not a missing bed.
            let point = game.as_guest(conn, |g| g.find_respawn_and_use(c, true))
                .ok_or_else(|| "respawn: guest turn refused".to_owned())?
                .map_err(|e| e.to_string())?;
            if let Some((at, yaw, pitch)) = point {
                return Ok((Respawn { dim: c.dim, at, yaw, pitch }, None));
            }
        } else if let Some([x, y, z]) = forced {
            return Ok((Respawn {
                dim: Dim::Overworld,
                at: horizon_core::geometry::Vec3::new(x, y, z),
                yaw: 0.0,
                pitch: 0.0,
            }, None));
        }

        game.enter_level(Dim::Overworld).map_err(|e| e.to_string())?;
        Ok((find_world(game, conn)?, own))
    }));
    if game.dim != original {
        game.enter_level(original).map_err(|e| format!("respawn: restore level: {e}"))?;
    }
    let (found, missing) = match candidate {
        Ok(result) => result?,
        Err(payload) => resume_unwind(payload),
    };

    // PlayerList.respawn decides the transition before clone. The caller
    // applies copy separately, even when the listener redirects to a lobby.
    let (to, copy) = match game.respawn_position(conn, found, missing) {
        Some(decision) => (decision.to, decision.copy),
        None if !listening => (found, missing.is_none()),
        None => return Err("respawn: position event lost its player".into()),
    };
    Ok(Resolved { to, copy, missing })
}
