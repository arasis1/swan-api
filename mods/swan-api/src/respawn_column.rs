use super::*;
use crate::game::*;

// The resolver owns the level switch.
pub(super) fn prepare_column(
    game: &mut Game<'_>,
    chunk: (i32, i32),
    lit: bool,
) -> std::result::Result<(), String> {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    std::thread_local! {
        static PUMP: RefCell<()> = const { RefCell::new(()) };
    }

    // Streaming::begin_plan_update skips its unload sweep while retirement is
    // deferred. Never publish a deferral owned by an enclosing transaction.
    struct Request<'a, 'g> {
        game: &'a mut Game<'g>,
        areas: usize,
        owns_deferral: bool,
    }
    impl Drop for Request<'_, '_> {
        fn drop(&mut self) {
            self.game.streaming.extra.truncate(self.areas);
            if self.owns_deferral {
                self.game.world.block_entities.publish_retirement();
            }
        }
    }

    PUMP.with(|pump| {
        let _active = pump
            .try_borrow_mut()
            .map_err(|_| format!("recursive respawn chunk request {chunk:?}"))?;
        if !game.is_logical_server() || game.streaming.remote || game.streaming.paused {
            return Err(format!("server streaming unavailable for respawn chunk {chunk:?}"));
        }
        // Same horizontal bounds as spread_spawn_y, before computing neighbours.
        if chunk.0.unsigned_abs().max(chunk.1.unsigned_abs()) > 2_097_061 {
            return Err(format!("respawn chunk outside world bounds: {chunk:?}"));
        }
        let ready = |game: &Game<'_>| {
            game.world.chunks.contains_key(&chunk)
                && (!lit || game.streaming.is_lit(chunk.0, chunk.1))
        };
        if ready(game) {
            return Ok(());
        }

        // load_full_chunk has no deadline. Use its temporary request and the
        // same plan/finish pair via update. Radius 0 keeps the light job's 3x3.
        let deadline = Instant::now() + Duration::from_secs(30);
        let request = Request {
            areas: game.streaming.extra.len(),
            owns_deferral: !game.world.block_entities.defers_retirement(),
            game,
        };
        let game = &mut *request.game;
        if request.owns_deferral {
            game.world.block_entities.defer_retirement();
        }
        game.streaming.rank_full_task(chunk.0, chunk.1);
        game.streaming.extra.push((chunk, if lit { 0 } else { -1 }));

        while Instant::now() < deadline {
            let (meshes, unloaded) = game.streaming.update(&mut game.world);
            game.streaming.free(meshes);
            debug_assert!(unloaded.is_empty());
            if lit {
                // Only the level owner can answer dynamic_light. Leave the
                // loaded-chunk queue and lifecycle hooks for the normal tick.
                for z in chunk.1 - 1..=chunk.1 + 1 {
                    for x in chunk.0 - 1..=chunk.0 + 1 {
                        let key = (x, z);
                        if game.world.chunks.get(&key).is_some_and(|c| c.dynamic_pending) {
                            game.ask_chunk_light_emission(key);
                        }
                    }
                }
            }
            if ready(game) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            game.streaming.wait(remaining.min(Duration::from_millis(5)));
        }
        Err(format!("timed out preparing respawn chunk {chunk:?} (lit={lit})"))
    })
}
