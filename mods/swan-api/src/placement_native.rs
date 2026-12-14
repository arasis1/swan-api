// Only compiled inside the official game's transactions mirror.
use super::*;
use crate::game::*;
use std::{cell::RefCell, panic::{catch_unwind, AssertUnwindSafe, resume_unwind}};
use swan_api::placement as outcome;

struct Frame { seal: Option<mod_api::TransactionSeal>, events: usize, pos: Option<Pos>, block: Option<&'static str> }
thread_local! { static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) }; }

struct Scope { depth: usize, _outcome: outcome::CallGuard }
impl Drop for Scope {
    fn drop(&mut self) { FRAMES.with_borrow_mut(|s| s.truncate(self.depth)); }
}

pub fn run(game: &mut Game<'_>, has_hit: bool, body: impl FnOnce(&mut Game<'_>) -> Result<bool>) -> Result<bool> {
    let selection = if game.is_logical_server() && has_hit {
        (|| {
            let Some(stack) = game.held() else { return Ok(None); };
            let snapshot = stack.try_into_api().map_err(|_| outcome::SelectError::InvalidStack)?;
            outcome::__select(&stack.item, &snapshot)
        })()
    } else { Ok(None) };
    let provider = match selection {
        Ok(provider) => provider,
        Err(_) => {
            // Normal failed-use result, before body callbacks or any world/item writes.
            game.use_failed = true;
            return Ok(true);
        }
    };
    let policy = outcome::__enter(provider);
    let depth = FRAMES.with_borrow_mut(|s| {
        let depth = s.len();
        s.push(Frame { seal: None, events: 0, pos: None, block: provider.map(|p| p.block) });
        depth
    });
    let _scope = Scope { depth, _outcome: policy };
    match catch_unwind(AssertUnwindSafe(|| body(game))) {
        Ok(value) => { finish(game, value.is_ok()); value }
        Err(payload) => { abort(game); resume_unwind(payload) }
    }
}

/// Resolve getClickedPos even when the destination cannot accept the item.
/// A placement_preview would lose that position on failure and fire state hooks.
pub fn context(game: &mut Game<'_>, input: &PlaceContext) -> Option<mod_api::PlacementContext> {
    use horizon_gameplay::api_values::TryIntoApi;
    let replace_clicked = game.with_level(|b, level, ticks| {
        b.directional_can_place(level, ticks, input)
    });
    let [x, y, z] = input.face.normal();
    let pos = if replace_clicked { input.clicked_pos } else { input.clicked_pos.offset(x, y, z) };
    horizon_world::level::PlacementContext {
        pos, hit_pos: input.clicked_pos, face: input.face, hit: input.hit,
        inside: input.inside, yaw: input.yaw, pitch: input.pitch, sneaking: input.sneaking,
        item: input.item.clone(), replace_clicked,
    }.try_into_api().ok()
}

/// BlockPlaceContext.at: the new hit is the centre of the outward face.
/// The normal placement code still decides whether that cell is replaceable.
pub fn adjacent(input: &PlaceContext, first: &mod_api::PlacementContext) -> PlaceContext {
    let [x, y, z] = input.face.normal();
    let p = first.pos.offset(x, y, z);
    let centre = |n: i32, d: i32| f64::from(n) + 0.5 + 0.5 * f64::from(d);
    PlaceContext {
        clicked_pos: p,
        hit: horizon_core::geometry::Vec3::new(centre(p.x, x), centre(p.y, y), centre(p.z, z)),
        inside: false,
        ..input.clone()
    }
}

/// Invoked only after the original player_place_canceled permits the attempt.
pub fn arm(game: &mut Game<'_>, ctx: &PlaceContext) -> bool {
    if !outcome::active() { return false; }
    let Some(preview) = game.with_level(|b, level, ticks| b.placement_preview(level, ticks, ctx)) else { return true; };
    let block = FRAMES.with_borrow(|s| s.last().and_then(|s| s.block));
    if preview.companion.is_some() || block != Some(game.res.facts().get(preview.state).name.as_ref()) { return true; }
    let pos = (preview.pos.x, preview.pos.y, preview.pos.z);
    let old = game.world.block(pos.0, pos.1, pos.2);
    let seal = game.transaction_open();
    // Record the seal before any further fallible/panicking operation.
    FRAMES.with_borrow_mut(|s| {
        let frame = s.last_mut().unwrap();
        frame.seal = Some(seal); frame.events = game.level_events.len(); frame.pos = Some(pos);
    });
    game.journal_block_entity(pos);
    let actor = game.native_acting_id();
    game.journal_player(actor);
    game.transactions.last_mut().unwrap().blocks.entry(pos).or_insert(old);
    game.transactions.last_mut().unwrap().removed_block_entities.insert(pos);
    outcome::arm();
    false
}

pub fn after_notice(game: &mut Game<'_>) -> bool {
    if !outcome::active() || outcome::succeeded() { return false; }
    abort(game); game.use_failed = true; true
}

fn abort(game: &mut Game<'_>) {
    let saved = FRAMES.with_borrow_mut(|s| s.last_mut().map(|s| (s.seal.take(), s.events, s.pos)));
    if let Some((Some(seal), events, pos)) = saved {
        if let Some(pos) = pos {
            for level in game.transactions.iter_mut() {
                if level.token == mod_api::__private::transaction_token(seal.transaction()) { level.unjournaled_blocks.remove(&pos); }
            }
        }
        game.transaction_close(&seal, false);
        game.level_events.truncate(events);
    }
}

fn finish(game: &mut Game<'_>, success: bool) {
    if !success || !outcome::succeeded() { abort(game); } else {
        let seal = FRAMES.with_borrow_mut(|s| s.last_mut().and_then(|s| s.seal.take()));
        if let Some(seal) = seal { game.transaction_close(&seal, true); }
    }
}
