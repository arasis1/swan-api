// Injected into game::transactions by the official 11cd4438 support module.
use super::*;
use crate::game::*;
use crate::game::api_values::TryIntoEngine;
use swan_api::assisted::{self, Request};
use mod_api::InteractionResult;

/// Post a single placement after the caller's write and updates. The snapshot
/// and placed-against state both refer to the block now at pos. Some(true)
/// reports cancellation only. The caller owns all subsequent effects.
pub fn post_place_canceled(
    game: &mut Game<'_>,
    player: mod_api::PlayerRef,
    pos: [i32; 3],
) -> Option<bool> {
    let [x, y, z] = pos;
    if !game.is_logical_server()
        || game.player_level(player)? != game.level(game.dim.id())?
        || !game.world.is_loaded_at(x, y, z)
    {
        return None;
    }
    let current = game.world.block(x, y, z);
    let mut canceled = false;
    assisted::without_helper(|| {
        game.native_entity_place(
            Some(player.entity()), BlockPos::new(x, y, z), current, current,
            mod_api::Placement::Single, &mut canceled,
        );
    });
    Some(canceled)
}

/// The item already chose the destination from the original hit. Never redirect
/// that hit or re-enter BlockItem.place. None lets the original click continue.
pub fn place(game: &mut Game<'_>, hit: &Hit, request: Request) -> Option<InteractionResult> {
    let _ = hit;
    let Request { pos, before, state } = request;
    let [x, y, z] = pos;
    let at = BlockPos::new(x, y, z);
    let old: BlockStateId = before.try_into_engine(&()).ok()?;
    if !game.world.is_loaded_at(x, y, z)
        || game.world.block(x, y, z) != old
        || game.block_state_replaceable(old) != Some(true)
    {
        return None;
    }
    // PlacementOffset.placeInWorld predicts success before server mayInteract.
    if !game.is_logical_server() {
        return Some(InteractionResult::Success);
    }
    let hand = game.hand;
    let used = game.held()?.clone();
    if !game.may_interact_at(at) {
        return None;
    }
    let target: BlockStateId = state.try_into_engine(&()).ok()?;
    let level = game.level(game.dim.id())?;
    let air = game.pack.assets.registry.default_state("minecraft:air")?;
    let (_, actor) = game.native_clicker();
    let placer = game.entity(actor.cast_unsigned())?;

    // NeoForgeHooksHelper.playerPlaceSingleBlock posts after setBlockAndUpdate.
    // Its return value is discarded; the event sees the actual current state.
    let saved = game.block_entity_nbt(pos);
    game.native_set_block(level.dimension_id(), pos, target, 3);
    let current = game.world.block(x, y, z);
    let mut canceled = false;
    if mod_api::__private::listened(mod_api::HookId::EntityPlace) {
        // The separate scope preserves IPlacementHelper.ID's identity for
        // listeners which must distinguish it from an ordinary air state.
        assisted::during_place(pos, || {
            game.native_entity_place(
                Some(placer), at, current, air, mod_api::Placement::Single, &mut canceled,
            );
        });
    }
    if canceled {
        // BlockSnapshot.restore(2) does not undo neighbour or listener effects.
        // Only a successful restore write sends the extra update and reloads NBT.
        if game.native_set_block(level.dimension_id(), pos, old, 2) {
            game.level_send_block_updated(level, pos);
            if let Some(tag) = saved {
                game.load_block_entity_tag(pos, tag);
                if let Some(entity) = game.block_entity(level, pos) {
                    let _ = game.block_entity_set_changed(entity);
                }
            }
        }
        return Some(InteractionResult::Fail);
    }

    // A listener can change both the block and the stack. The statistic uses
    // the original item, the advancement and shrink read the acting hand again.
    let placed = game.world.block(x, y, z);
    let sounds = game.res.behaviours().data(placed).sounds.clone();
    game.level_play_sound(
        level, &sounds.place, pos.map(|v| f64::from(v) + 0.5),
        mod_api::SoundSource::Blocks, (sounds.volume + 1.0) / 2.0, sounds.pitch * 0.8,
    );
    game.post_block_game_event(
        "minecraft:block_place", pos, Some(horizon_client::mobs::Who::Player), Some(placed),
    );
    game.award_stat("used", &used.item, 1);
    game.with_level(|b, level, ticks| b.set_placed_by_state(level, ticks, at, placed));
    let _ = game.process_level_events();
    game.with_hand(hand, |game| {
        let stack = game.held().cloned().unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
        game.trigger_block("minecraft:placed_block", pos, &stack);
        game.consume_held();
    });
    Some(InteractionResult::Success)
}
