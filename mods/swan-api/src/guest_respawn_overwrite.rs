fn pack_api_guest_respawn(game: &mut Game<'_>, conn: u32) {
    let Some(host) = game.lan.as_ref() else {
        return;
    };
    let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn) else {
        return;
    };
    // The guest's own bed, else the world spawn: never the host's bed.
    let world = game.world_spawn_position();
    let spawn = host.hub.guests[i].spawn.unwrap_or(world);
    if !host.hub.guests[i].dead {
        return;
    }
    let (uuid, entity_id) = (host.hub.guests[i].uuid, host.hub.guests[i].entity_id);
    // Resolve on the dead player, before replacing any of its state.
    let resolved = if swan_api::respawn::enabled() && game.options.dedicated.is_some() {
        let guest = &host.hub.guests[i];
        let own = guest.respawn_elsewhere.as_ref().map(RespawnConfig::from_saved);
        let forced = guest.spawn;
        match crate::game::respawn_position::pack_respawn::resolve(game, conn, own, forced) {
            Ok(done) => Some((done, own, forced)),
            Err(error) => {
                log::error!("could not resolve guest {conn} respawn: {error}");
                return;
            }
        }
    } else {
        None
    };
    // A listener may have selected a level the lookup did not open.
    // Park it before destructive clone work, keeping cleanup in the old level.
    if let Some((done, _, _)) = &resolved {
        let back = game.dim;
        if done.to.dim != back
            && let Err(e) = game.enter_level(done.to.dim).and_then(|_| game.enter_level(back))
        {
            log::error!("could not prepare guest {conn} respawn level: {e}");
            return;
        }
    }
    let original = game.capture_original_player(conn);
    // PlayerList.respawn replaces the player, retaining only opted-in data.
    if let Some(attachments) = game
        .lan
        .as_mut()
        .and_then(|host| host.hub.guests.attachments_mut(conn))
        && let Ok(copy) = attachments.copy_on_death()
    {
        attachments.replace_contents(copy);
    }
    // NeoForge's clone keeps only the `PlayerPersisted` part of a mod's saved compound.
    game.keep_only_player_persisted(conn);
    game.reinitialize_server_player(uuid, conn);
    // The new `ServerPlayer` is filed where it is placed, untold.
    game.entity_section_forget(entity_id as u32);
    // PlayerList.respawn removes the dead player (Player.remove).
    game.guest_drop_carried(i);
    // AbstractContainerScreen.tick / ServerPlayer.closeContainer: the dead
    // player's open container goes with it, so a chest's lid (its opener
    // count) falls instead of staying up for a player who is gone.
    game.guest_close_menus_and_tell(conn);
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    // PlayerList.respawn builds a new `ServerPlayer`, whose `lastEquipmentItems` starts
    // empty: the mods hear each worn item again from empty (`native_players_equipment`).
    if let Some(play) = host.play.get_mut(&conn) {
        play.equipment_heard = None;
        play.inventory_heard = None;
        play.level_up_sound = Default::default();
    }
    // PlayerList.respawn: a server's player comes back in its respawn
    // point's level: the Overworld, where the world spawn and beds are,
    // or another one's anchor or forced point, which its block resolves
    // once the level has loaded around it.
    let server = game.options.dedicated.is_some();
    let own = host.hub.guests[i]
        .respawn_elsewhere
        .as_ref()
        .map(RespawnConfig::from_saved);
    let elsewhere = own.filter(|_| server);
    // In the window's world a guest has no level of its own to wait in:
    // its bed is resolved at once when its chunk is there, else it
    // comes back on the bed.
    let in_frame_bed = own.filter(|c| !server && c.dim == crate::game::Dim::Overworld);
    let spawn = in_frame_bed.map_or(spawn, |c| {
        [
            f64::from(c.pos[0]) + 0.5,
            f64::from(c.pos[1]) + 0.6,
            f64::from(c.pos[2]) + 0.5,
        ]
    });
    let level = elsewhere.map_or(crate::game::Dim::Overworld, |c| c.dim);
    let spawn = elsewhere.map_or(spawn, |c| {
        [
            f64::from(c.pos[0]) + 0.5,
            f64::from(c.pos[1]),
            f64::from(c.pos[2]) + 0.5,
        ]
    });
    let forced_spawn = host.hub.guests[i].spawn;
    let point_level = level;
    let (level, spawn, rotation, keep_point) = if let Some((done, _, _)) = &resolved {
        let to = done.to;
        (to.dim, [to.at.x, to.at.y, to.at.z], Some([to.yaw, to.pitch]), done.copy)
    } else {
        // PlayerRespawnPositionEvent: an Overworld forced point needs no
        // block, so it is final now, before the Respawn packet goes out, and
        // a mod's other level or point costs no extra one. A bed or anchor,
        // or the world spawn's column, is final only once its trip arrives
        // (`arrive_server_trips`).
        // The fresh player faces where `hub.respawn` turns it by default,
        // not the way the dead one faced.
        let found = crate::game::respawn_position::Respawn {
            dim: level,
            at: horizon_core::geometry::Vec3::new(spawn[0], spawn[1], spawn[2]),
            yaw: 0.0,
            pitch: 0.0,
        };
        let decision = (server && elsewhere.is_none() && forced_spawn.is_some())
            .then(|| game.respawn_position(conn, found, None))
            .flatten();
        let keep_point = decision.is_none_or(|d| d.copy);
        let (level, spawn) = match decision {
            Some(d) => (d.to.dim, [d.to.at.x, d.to.at.y, d.to.at.z]),
            None => (level, spawn),
        };
        let rotation = decision.map(|d| [d.to.yaw, d.to.pitch]);
        (level, spawn, rotation, keep_point)
    };
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    let back = game.dim;
    let left = crate::game::Dim::from_id(&host.hub.guests[i].dimension);
    let away = server && host.hub.guests[i].dimension != level.id();
    if server {
        game.server_trips.retain(|t| !t.is(conn));
    }
    if away && let Err(e) = game.enter_level(level) {
        log::error!("could not open {}: {e}", level.id());
        return;
    }
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    let (cloned, name) = host.hub.guests.update(i, |g| {
        // restartClientLoadTimerAfterRespawn.
        g.dead = false;
        g.load_timeout = horizon_client::lan::guest::CLIENT_LOADED_TIMEOUT;
        g.loading = true;
        g.death_time = 0;
        g.food = 20;
        g.saturation = 5.0;
        g.sent_health = None;
        // ServerPlayer.restoreFrom(old, false): the base values come back,
        // and the new player has the max health they give.
        if let Some(m) = g.new_body(false) {
            let m = *m;
            g.logs_kept = Some((m.hurt_log, m.attack_log));
        }
        g.health = g.respawn_health(game.motion);
        let mut xp = Experience {
            level: g.xp_level,
            progress: g.xp_progress,
            total: g.xp_total,
            score: g.score,
        };
        let keep_inventory = game
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::KEEP_INVENTORY)
            || g.game_mode == SPECTATOR;
        xp.respawn(keep_inventory);
        g.effects = Default::default();
        (g.xp_level, g.xp_progress, g.xp_total, g.score) =
            (xp.level, xp.progress, xp.total, xp.score);
        // PlayerEvent.Clone, at the end of `restoreFrom`: the data is copied,
        // the new player not yet placed.
        (g.uuid, g.name.clone())
    });
    if let Some(original) = original {
        game.with_original_player(original, |game, original| {
            game.native_player_clone(cloned, &name, true, original);
        });
    }
    // copyRespawnPosition follows Clone. The transition only decides this
    // placement. A copied point still belongs to its original dimension.
    if let Some((done, old, forced)) = &resolved {
        let point = old.or(done.missing);
        let mut cancel = false;
        if keep_point {
            let (dim, pos, force) = match point {
                Some(c) => (c.dim, Some(c.pos), c.forced),
                None => (
                    crate::game::Dim::Overworld,
                    forced.map(|s| s.map(|v| v.floor() as i32)),
                    forced.is_some(),
                ),
            };
            game.native_player_set_spawn(mod_api::__private::PlayerSetSpawnCall {
                player: cloned,
                player_entity_id: entity_id,
                name: &name,
                dimension: dim.id(),
                pos,
                forced: force,
                cancel: &mut cancel,
            });
        }
        if let Some(host) = game.lan.as_mut() {
            host.hub.guests.update(i, |g| {
                let copy = keep_point && !cancel;
                g.respawn_elsewhere = point.filter(|_| copy).map(|c| c.saved());
                g.spawn = forced.filter(|_| copy && point.is_none());
            });
        }
    }
    // sendLevelInfo reads the level's respawn data when it sends, after the
    // Clone hook, which may have moved it.
    let world_spawn = game.world_spawn_position();
    let clock_rate = game.network_clock_rate();
    let ctx = TickCtx {
        world: &mut game.world,
        entities: &[],
        next_entity: &mut game.next_entity,
        // PlayerList.respawn / sendLevelInfo send level respawn data,
        // independently of the personal destination passed to Hub::respawn.
        spawn: world_spawn,
        spawn_angle: game.level.world_spawn_angle,
        spawn_dimension: game.level.spawn_dimension(),
        sea_level: game.end.locator().map_or(63, |terrain| terrain.sea_level()),
        difficulty: i32::from(game.ui.difficulty),
        difficulty_locked: game.level.difficulty_locked,
        clock_rate,
        tick_rate: game.clock.rate(),
        tick_frozen: game.clock.frozen(),
        tick_steps: game.clock.step_state(),
        collision: Some(game.collision),
        border: &game.border,
        streaming: Some(&game.streaming),
    };
    if let Some(host) = game.lan.as_mut() {
        host.hub.respawn(i, spawn, rotation, &ctx);
    }
    game.bind_player_attachments(conn, false);
    // ServerGamePacketListenerImpl.handleClientCommand: a hardcore world's
    // respawned player only watches.
    if game.level.hardcore {
        let (uuid, name, from) = {
            let Some(host) = game.lan.as_ref() else {
                return;
            };
            let g = &host.hub.guests[i];
            (
                g.uuid,
                g.name.clone(),
                crate::game::game_mode::mode_from_id(g.game_mode),
            )
        };
        let (mut cancel, mut to) = (false, GameMode::Spectator);
        if from != GameMode::Spectator {
            game.native_player_game_mode_changed(uuid, &name, from, &mut to, &mut cancel);
            // A redirect to the mode the player has is no change: nothing is sent.
            cancel |= to == from;
        }
        if !cancel && let Some(host) = game.lan.as_mut() {
            host.hub
                .set_game_mode(conn, to.id(), &game.world, Some(game.collision));
        }
        // A spectator respawning stays one: no change, so no cause.
        if !cancel && from != to {
            game.native_player_game_mode_cause(mod_api::__private::PlayerGameModeCauseCall {
                player: uuid,
                name: &name,
                from,
                to,
                cause: "hardcore_death",
            });
        }
    }
    if resolved.is_none() {
        // PlayerList.respawn: `copyRespawnPosition` hands the new player the
        // old point through `setRespawnPosition`: none, or an Overworld forced
        // point (`spawn`). A point with a block is copied once the block is
        // found. A cancel leaves the new player with none; it still comes
        // back here this time, as vanilla placed it before the copy.
        let Some(host) = game.lan.as_mut() else {
            return;
        };
        if !keep_point {
            // copyOriginalSpawnPosition false: the fresh player has none.
            {
                let value = None;
                host.hub.guests.update(i, |guest| guest.spawn = value);
            }
        } else if let Some(point) = copied_respawn_point(own.is_some(), forced_spawn) {
            let g = &host.hub.guests[i];
            let (uuid, id, name) = (g.uuid, g.entity_id, g.name.clone());
            let mut cancel = false;
            game.native_player_set_spawn(mod_api::__private::PlayerSetSpawnCall {
                player: uuid,
                player_entity_id: id,
                name: &name,
                dimension: point_level.id(),
                pos: point,
                forced: point.is_some(),
                cancel: &mut cancel,
            });
            if cancel && let Some(host) = game.lan.as_mut() {
                {
                    let value = None;
                    host.hub.guests.update(i, |guest| guest.spawn = value);
                }
            }
        }
        if let Some(config) = elsewhere {
            game.respawn_trip(conn, config);
        } else if in_frame_bed.is_none() && forced_spawn.is_none() {
            // TeleportTransition.createDefault: no point of its own, so the
            // world spawn's free column once its chunks have loaded.
            game.world_spawn_trip(conn, None);
        }
        if let Some(c) = in_frame_bed
            && game.dim == crate::game::Dim::Overworld
            && game.world.loaded(c.pos[0], c.pos[2])
        {
            let found = game
                .as_guest(conn, |g| g.resolve_server_respawn(c, true))
                .flatten();
            let world = game
                .level
                .world_spawn
                .map_or([0.5, 80.0, 0.5], |[x, y, z]| {
                    [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]
                });
            let Some(host) = game.lan.as_mut() else {
                return;
            };
            let at = found.map_or(world, |(at, yaw, pitch)| {
                {
                    let value = yaw;
                    host.hub.guests.update(i, |guest| {
                        guest.yaw = value;
                        guest.pitch = pitch;
                    });
                }
                [at.x, at.y, at.z]
            });
            if found.is_none() {
                // TeleportTransition.missingRespawnBlock.
                host.hub.missing_respawn_block(conn);
                game.world_spawn_trip(conn, None);
            }
            if let Some(host) = game.lan.as_mut() {
                host.hub.teleport(i, Some(at));
            }
        }
    }
    // PlayerRespawnEvent, at the end of PlayerList.respawn: the player is
    // placed, in their respawn level, with their state swapped in so the
    // helpers reach them (as for native_run_mod_command).
    let Some(host) = game.lan.as_ref() else {
        return;
    };
    let (respawned, name) = (host.hub.guests[i].uuid, host.hub.guests[i].name.clone());
    game.as_guest(conn, |g| g.native_player_respawned(respawned, &name));
    // The player left another level for the respawn point's: placed for
    // good they tell the mods now, else the trip that is still carrying
    // them (a bed or anchor in another level, the world spawn's free
    // column) does when it arrives (`arrive_server_trips`).
    if away {
        if let Some(trip) = game.server_trips.iter_mut().find(|t| t.is(conn)) {
            trip.left = Some(left);
        } else {
            game.tell_mods_changed_dimension(conn, Some(left), level);
        }
    }
    if away && let Err(e) = game.enter_level(back) {
        log::error!("could not reopen {}: {e}", back.id());
    }
}
