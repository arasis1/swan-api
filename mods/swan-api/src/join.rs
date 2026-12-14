// Horizon 11cd4438: keep the native join HEAD, then dispatch the recipient's
// datapack selection between SetHeldSlot and UpdateRecipes (NeoForge 21.1.268).
use crate::game::Game;
use horizon_client::{
    lan::{PlayerSender, entity::{EntityState, States}, hub::{Hub, TickCtx}, playerdata},
    raw_payloads::{Transport, connection::Epoch},
};
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::sync::Arc;
use horizon_protocol::{ids::play::clientbound as ids, payload_negotiation::Phase, text::literal};
use mod_api::{PayloadId, PlayerRef};
use std::{cell::RefCell, ops::ControlFlow, sync::atomic::Ordering};

#[derive(Clone)]
struct Join {
    game: usize,
    conn: u32,
    player: PlayerRef,
    transport: Arc<Transport>,
    epoch: Arc<Epoch>,
}

impl Join {
    fn capture(game: &Game<'_>, conn: u32) -> Option<Self> {
        // An existing root owns publication. Never move a send past its commit.
        if game.transaction_current().is_some() {
            return None;
        }
        let guest = game.lan.as_ref()?.hub.guest(conn)?;
        let transport = guest.sender.payload_transport().clone();
        let join = Self {
            game: std::ptr::from_ref(game).addr(),
            conn,
            player: transport.player()?,
            epoch: transport.epoch()?,
            transport,
        };
        join.sender(game)?;
        Some(join)
    }

    fn sender(&self, game: &Game<'_>) -> Option<PlayerSender> {
        let guest = game.lan.as_ref()?.hub.guest(self.conn)?;
        let transport = guest.sender.payload_transport();
        (self.game == std::ptr::from_ref(game).addr()
            && !guest.placed && guest.participates_online()
            && game.native_lifecycle.epoch()? == self.player.entity().epoch()
            && guest.uuid == self.player.uuid()
            && guest.entity_id as u32 == self.player.entity().id()
            && Arc::ptr_eq(transport, &self.transport)
            && !transport.closed() && transport.player()? == self.player
            && Arc::ptr_eq(&transport.epoch()?, &self.epoch)
            && self.epoch.phase == Phase::Play && self.epoch.active())
            .then(|| guest.sender.clone())
    }
}

// No queued bytes or UUID lookup across calls. Restore the enclosing scope on unwind.
enum Scope {
    Prepare(usize, u32),
    Dispatch(Join),
}
thread_local! {
    static CURRENT: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

fn scoped(scope: Option<Scope>, run: impl FnOnce()) {
    struct Restore(Option<Scope>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.replace(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(scope));
    run();
}

pub fn gate(game: &mut Game<'_>, conn: u32) -> ControlFlow<()> {
    CURRENT.with_borrow_mut(|scope| {
        if let Some(Scope::Prepare(addr, target)) = scope.as_ref()
            && *addr == std::ptr::from_ref(game).addr() && *target == conn
        {
            *scope = None;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })
}

pub fn recipient(
    game: &Game<'_>,
    player: PlayerRef,
    id: &PayloadId,
) -> Option<(PlayerSender, Arc<Epoch>)> {
    let call = mod_api::content::crash::current_native_call()?;
    if call.hook != "datapack_sync" || id.0.split_once(':')?.0 != call.id {
        return None;
    }
    CURRENT.with_borrow(|scope| {
        let Scope::Dispatch(join) = scope.as_ref()? else { return None };
        if player != join.player {
            return None;
        }
        Some((join.sender(game)?, join.epoch.clone()))
    })
}

pub fn caller(
    game: &mut Game<'_>,
    conn: u32,
    entities: &[EntityState],
    spawn: [f64; 3],
) {
    // The player's stacks are built against this world's item prototypes.
    let prototypes = game.items().component_defaults.clone();
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    let default_mode = host.hub.config.default_game_mode;
    let force = host.hub.config.force_game_mode;
    let root = game.world_root.clone();
    let in_place = host.hub.config.dimension.clone();
    let levels = host.hub.config.levels;
    let owner = host.owner.as_mut();
    let Some((known, uuid, name)) = host.hub.update_guest(conn, |g| {
        // PlayerList.loadPlayerData: the owner gets the world's player file,
        // everyone else their own.
        let known = match owner.filter(|o| o.uuid == g.uuid) {
            Some(o) => playerdata::load_owner(g, &root, o.saved.take().as_deref(), &prototypes),
            None => playerdata::load(g, &root, &prototypes),
        };
        // `PlayerList.placeNewPlayer`: a saved level the world no longer has is the Overworld.
        if !levels.has(&g.dimension) {
            g.dimension = "minecraft:overworld".to_owned();
        }
        // PlayerEvent.LoadFromFile: the player's data is read and applied,
        // the player not yet placed.
        (known, g.uuid, g.name.clone())
    }) else {
        return;
    };
    game.initialize_server_player(uuid, conn);
    game.native_player_load_from_file(uuid, &name, &playerdata::directory(&root));
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    if host
        .hub
        .update_guest(conn, |g| {
            // PrepareSpawnTask: with no saved rotation the player faces the world
            // spawn's angle (`/setworldspawn ... <angle>`).
            playerdata::face_world_spawn(g, known, game.level.world_spawn_angle);
            if !known || force {
                g.game_mode = default_mode;
                // ServerPlayerGameMode.setGameModeForPlayer: the abilities of the mode chosen.
                g.abilities.update_for_mode(default_mode);
            }
        })
        .is_none()
    {
        return;
    }
    if !known {
        // ServerPlayer.adjustSpawnLocation: a player new to the world
        // stands where PlayerSpawnFinder puts them, not all on one spot
        // (it reads the loaded level, which holds the spawn when it is
        // the overworld).
        let feet = if game.dim == crate::game::Dim::Overworld {
            game.server_player_spawn(spawn)
        } else {
            spawn
        };
        let Some(host) = game.lan.as_mut() else {
            return;
        };
        if host
            .hub
            .update_guest(conn, |g| {
                g.position = feet;
                g.previous_position = feet;
                // Ready.spawn uses the world spawn's yaw and pitch.
                [g.yaw, g.pitch] = game.level.world_spawn_angle;
                g.head_yaw = g.yaw;
                g.health = 20.0;
                g.food = 20;
                g.dimension = crate::game::Dim::Overworld.id().to_owned();
            })
            .is_none()
        {
            return;
        }
    }
    game.mods_place_joining_player(conn);
    // A server places each player in their own level (`PlayerList.placeNewPlayer`).
    let Some(host) = game.lan.as_mut() else {
        return;
    };
    let back = game.dim;
    let Some((level, mut elsewhere)) = host.hub.update_guest(conn, |g| {
        let level = crate::game::Dim::from_id(&g.dimension);
        let elsewhere = level != back;
        if !elsewhere {
            g.dimension = in_place;
        }
        (level, elsewhere)
    }) else {
        return;
    };
    game.load_guest_records(conn);
    // Run other HEAD injections in their original position, once.
    let join = Join::capture(game, conn);
    let gate = join.as_ref().map(|j| Scope::Prepare(j.game, conn));
    scoped(gate, || game.prepare_recipe_join(conn));
    // A level that will not open, its generator gone with a mod, is one the
    // world no longer has: left in it, the player would fail the next tick.
    if elsewhere && let Err(e) = game.enter_level(level) {
        log::error!("could not open {}: {e}", level.id());
        let overworld = crate::game::Dim::Overworld;
        let moved = game.lan.as_mut().and_then(|host| {
            host.hub
                .update_guest(conn, |g| g.dimension = overworld.id().to_owned())
        });
        elsewhere = back != overworld;
        if moved.is_none() || (elsewhere && game.enter_level(overworld).is_err()) {
            return;
        }
    }
    let mut theirs = States::default();
    let entities = if elsewhere {
        // A dedicated server has no host player.
        game.lan_entities(&mut theirs, false, 0, None);
        game.lan_hook_states(&mut theirs);
        game.lan_entity_uuids(&mut theirs);
        theirs.as_slice()
    } else {
        entities
    };
    if place(game, conn, entities, spawn, join).is_some() {
        game.bind_player_attachments(conn, false);
    }
    if elsewhere && let Err(e) = game.enter_level(back) {
        log::error!("could not reopen {}: {e}", back.id());
    }
}

fn place(
    game: &mut Game<'_>,
    conn: u32,
    entities: &[EntityState],
    spawn: [f64; 3],
    join: Option<Join>,
) -> Option<()> {
    let sea_level = game.end.locator().map_or(63, |terrain| terrain.sea_level());
    if let Some(join) = &join {
        join.sender(game)?;
        let host = game.lan.as_mut()?;
        let hub = &mut host.hub;
        let i = hub.guests.iter().position(|g| g.conn == conn)?;
        // A player whose login used up a proxy's expectation (`arrivals`, as the
        // login started) is held: it gets the whole join sequence, so it can build
        // its picture of the world, but no one else is told about it.
        if hub.guests[i].expected {
            hub.guests.update(i, |g| {
                g.held = true;
                g.held_since = hub.ticks;
            });
        }
        let levels = hub.level_keys();
        hub.guests
            .update(i, |g| g.viewed.logged_in_with(levels.clone()));
        let g = &hub.guests[i];
        g.send(&C::Login(play::Login {
            player_id: g.entity_id,
            hardcore: hub.config.hardcore,
            levels,
            max_players: i32::try_from(hub.lan.shared.max_players()).unwrap_or(i32::MAX),
            chunk_radius: hub.chunk_radius(),
            simulation_distance: hub.config.simulation_distance,
            reduced_debug_info: hub.reduced_debug_info,
            show_death_screen: !hub.immediate_respawn,
            limited_crafting: hub.limited_crafting,
            spawn: play::SpawnInfo {
                dimension_type: hub.dimension_type,
                dimension: hub.config.dimension.clone(),
                seed: horizon_core::biome::obfuscate_seed(
                    hub.config
                        .level_seeds
                        .get(&hub.config.dimension)
                        .copied()
                        .unwrap_or(hub.config.seed),
                ),
                game_type: g.game_mode,
                previous_game_type: None,
                debug: hub.debug_world,
                flat: hub.flat_world,
                // Player.getLastDeathLocation.
                last_death: g
                    .last_death
                    .as_ref()
                    .map(|(dimension, pos)| play::GlobalPos {
                        dimension: dimension.clone(),
                        pos: *pos,
                    }),
                portal_cooldown: 0,
                sea_level,
            },
            // MinecraftServer.usesAuthentication, enforceSecureProfile.
            online_mode: hub.lan.shared.config.online.is_some(),
            enforces_secure_chat: hub.enforces_secure_chat(),
        }));
        g.send(&C::ChangeDifficulty(play::ChangeDifficulty {
            difficulty: i32::from(game.ui.difficulty),
            locked: game.level.difficulty_locked,
        }));
        g.send(&g.abilities_packet());
        g.send(&C::SetHeldSlot(play::SetHeldSlot {
            slot: g.selected as i32,
        }));

        // End the Hub borrow before invoking listeners. Do not retain a guest index.
        scoped(Some(Scope::Dispatch(join.clone())), || game.ask_recipe_for_conn(conn));
        join.sender(game)?;
        game.native_filter_commands(Some(conn));
        join.sender(game)?;
    }
    let clock_rate = game.network_clock_rate();
    let mut ctx = TickCtx {
        sea_level,
        world: &mut game.world,
        entities,
        next_entity: &mut game.next_entity,
        spawn,
        spawn_angle: game.level.world_spawn_angle,
        spawn_dimension: game.level.spawn_dimension(),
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
    let host = game.lan.as_mut()?;
    let hub = &mut host.hub;
    if join.is_none() {
        hub.place_new_player(conn, &mut ctx);
        return Some(());
    }
    let i = hub.guests.iter().position(|g| g.conn == conn)?;
    let g = &hub.guests[i];
    let (name, uuid, mode, held) = (g.name.clone(), g.uuid, g.game_mode, g.held);
    // PlayerList.placeNewPlayer: ClientboundUpdateRecipesPacket.
    g.send(&C::Unknown(ids::UPDATE_RECIPES, hub.sync.recipes.clone()));
    // OnDatapackSyncEvent.sendRecipes: the recipes the native mods asked
    // for, to a Horizon client only.
    if g.brand == "horizon" {
        horizon_client::lan::recipes::send_content(g);
        horizon_client::lan::recipes::advertise_viewer_channels(g);
    }
    // PlayerList.sendPlayerPermissionLevel, then the recipe book.
    hub.send_permission_level(i);
    hub.send_initial_recipe_book(i);
    // PlayerList.placeNewPlayer broadcasts the join line before
    // players.add: the others read it, the newcomer doesn't (nor those
    // a native mod hides it from). A held player is not announced, and
    // not placed.
    if !held {
        let joined = C::SystemChat(play::SystemChat {
            content: hub.joined_line(uuid, &name),
            overlay: false,
        })
        .encode();
        for g in hub
            .guests
            .iter()
            .filter(|g| g.placed && g.conn != conn && g.participates_online())
        {
            if hub.sees(g.permission, uuid) {
                g.sender.send(joined.clone());
            }
        }
        {
            let value = true;
            hub.guests.update(i, |guest| guest.placed = value);
        }
    }
    hub.resend_teleport(i, None);
    let g = &hub.guests[i];
    g.send(&C::ServerData(play::ServerData {
        motd: literal(&hub.lan.shared.motd()),
        icon: hub.lan.shared.config.favicon.clone(),
    }));
    // The player list: everyone already here, then the newcomer to all.
    let mut entries = Vec::new();
    // Players a native mod hid from the newcomer stay out of its list,
    // and a hidden newcomer out of theirs.
    let permission = hub.guests[i].permission;
    let mut hidden = Vec::new();
    for o in hub
        .guests
        .iter()
        .filter(|o| o.conn != conn && o.placed && o.participates_online())
    {
        if !hub.sees(permission, o.uuid) {
            hidden.push(o.uuid);
            continue;
        }
        entries.push(hub.player_info(
            o.uuid,
            &o.name,
            o.game_mode,
            o.latency.load(Ordering::Relaxed),
        ));
    }
    hub.guests.update(i, |g| g.tab_hidden.extend(hidden));
    hub.send_player_list(i, entries);
    let newcomer = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
        actions: Hub::INFO_ACTIONS,
        entries: vec![hub.player_info(uuid, &name, mode, 0)],
    })
    .encode();
    if held {
        // Its own list has itself in it; the others' lists do not.
        hub.guests[i].sender.send(newcomer);
    } else {
        let level = hub.hidden.get(&uuid).copied();
        // A held player is shown the entities around it, so it must know the players
        // who join meanwhile, or its client drops their entity (`ClientPacketListener`
        // adds a player only with its list entry).
        hub.guests.update_all(|g| {
            if (g.placed || g.held) && g.participates_online() {
                if level.is_some_and(|l| g.permission < l) {
                    g.tab_hidden.insert(uuid);
                } else {
                    g.sender.send(newcomer.clone());
                }
            }
        });
    }
    hub.send_level_info(i, &ctx, true);
    // ServerLevel.addNewPlayer: the chunk tracking starts at the player (or a mod's view
    // centre, kept through a placement in the same level).
    hub.guests.update(i, |g| {
        let (cx, cz) = g.view_chunk();
        g.send(&C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: cx,
            z: cz,
        }));
        g.center_sent = Some((cx, cz));
        g.placed_at = hub.ticks;
        g.level_entered = hub.ticks;
        g.last_reported = (g.position, [g.yaw, g.pitch]);
    });
    hub.send_active_effects(i);
    // ServerPlayer.sendPostEffects and initInventoryMenu.
    hub.send_post_effects(i);
    hub.send_inventory(i);
    Some(())
}
