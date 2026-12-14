fn after_random_tick_hooks(
    returned: (),
    level: &mut GameLevel<'_>,
    ticks: &mut Ticks,
    pos: BlockPos,
    state: &mut BlockStateId,
    handled: &mut bool,
) -> () {
    use crate::game::{api_values::TryIntoApi, mod_api_host::LevelTicks};

    // before_random_tick has already refreshed state after listener writes.
    if *handled || !level.native_authoritative || !level.behaviours.is_randomly_ticking(*state) {
        return returned;
    }
    let original = *state;
    let Some(crop) = swan_api::growth::owner(&level.facts.get(original).name) else {
        return returned;
    };
    let Ok(source) = original.try_into_api() else { return returned };
    let at = [pos.x, pos.y, pos.z];
    // The owner takes the tick even for an ineligible plant or a denied roll.
    *handled = true;
    let mut host = LevelTicks { level, ticks };
    let Some(roll) = (crop.roll)(&mut host, at, source) else { return returned };
    if LevelAccess::crop_grow_pre(host.level, pos, original, roll) {
        (crop.grow)(&mut host, at, source);
        // LevelAccess re-reads the base after every write and neighbor callback.
        LevelAccess::crop_grow_post(host.level, pos, original);
    }
    returned
}
