fn placement_client(
    game: &mut Game<'_>,
    hit: &super::Hit,
    stack: &ItemStack,
) -> ::core::ops::ControlFlow<Option<DryPlace>> {
    use ::core::ops::ControlFlow;
    use crate::game::transactions::pack_placement as placement;
    use horizon_core::{geometry::{Direction, Vec3}, position::BlockPos};
    use horizon_gameplay::api_values::{TryIntoApi, TryIntoEngine};
    use horizon_world::level::{LevelAccess, PlaceContext, PlaceOutcome, Ticks};

    let Some(owner) = swan_api::placement::__client_retry(&stack.item) else {
        return ControlFlow::Continue(());
    };
    if !game.may_build() && !game.stack_can_place_on_in_adventure(stack, hit.pos) {
        return ControlFlow::Break(None);
    }
    let ctx = PlaceContext {
        clicked_pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
        face: Direction::ALL[face_direction(hit.face) as usize],
        hit: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
        inside: hit.inside, yaw: game.yaw, pitch: game.pitch,
        sneaking: game.remote_shift_down(), item: stack.item.to_string(),
        can_use_game_master_blocks: game.can_use_game_master_blocks(),
    };
    let Some(first) = placement::context(game, &ctx) else {
        return ControlFlow::Break(None);
    };

    // DryLevel does not invoke server-only state_for_placement. Delegate its
    // storage and collision checks, supplying just this item's state decision.
    struct Preview<'a> {
        dry: DryLevel<'a>,
        host: &'a dyn mod_api::LevelHost,
        replaceable: &'a dyn Fn([i32; 3]) -> bool,
        owner: swan_api::placement::Retry,
    }
    impl horizon_world::level::BlockEntityNeighbors for Preview<'_> {}
    impl LevelAccess for Preview<'_> {
        fn before_state_for_placement(
            &self, state: BlockStateId, c: &horizon_world::level::PlacementContext,
            _: horizon_world::fluid::FluidState, answer: &mut Option<Option<BlockStateId>>,
        ) {
            *answer = Some((|| {
                let selected = (self.owner.client_state)(
                    self.host, &c.try_into_api().ok()?, state.try_into_api().ok()?, self.replaceable,
                )?;
                selected.try_into_engine(&()).ok()
            })());
        }
        fn block_state(&self, p: BlockPos) -> BlockStateId { self.dry.block_state(p) }
        fn set_raw(&mut self, p: BlockPos, s: BlockStateId) -> Option<BlockStateId> { self.dry.set_raw(p, s) }
        fn is_loaded(&self, p: BlockPos) -> bool { self.dry.is_loaded(p) }
        fn is_client_side(&self) -> bool { self.dry.is_client_side() }
        fn is_unobstructed(&self, p: BlockPos, s: BlockStateId) -> bool { self.dry.is_unobstructed(p, s) }
        fn min_y(&self) -> i32 { self.dry.min_y() }
        fn max_y(&self) -> i32 { self.dry.max_y() }
        fn block_light(&self, p: BlockPos) -> i32 { self.dry.block_light(p) }
        fn sky_light(&self, p: BlockPos) -> i32 { self.dry.sky_light(p) }
        fn sky_darken(&self) -> i32 { self.dry.sky_darken() }
        fn game_time(&self) -> i64 { self.dry.game_time() }
        fn random(&mut self) -> &mut horizon_core::random::LegacyRandom { self.dry.random() }
        fn template_suppressed(&self, s: BlockStateId) -> bool { self.dry.template_suppressed(s) }
        fn shulker_is_closed(&self, p: BlockPos) -> Option<bool> { self.dry.shulker_is_closed(p) }
        fn shulker_lid_progress(&self, p: BlockPos) -> Option<f32> { self.dry.shulker_lid_progress(p) }
        fn emit(&mut self, e: horizon_world::level::LevelEvent) { self.dry.emit(e); }
    }
    let attempt = |game: &mut Game<'_>, input: &PlaceContext| {
        game.with_level(|b, level, _| {
            let replaceable = |[x, y, z]: [i32; 3]| {
                let state = LevelAccess::block_state(level, BlockPos::new(x, y, z));
                level.facts.get(state).replaceable
            };
            let mut preview = Preview { dry: DryLevel::new(level), host: level, replaceable: &replaceable, owner };
            match b.place_block(&mut preview, &mut Ticks::default(), input) {
                PlaceOutcome::Placed { pos, .. } => Some((pos, preview.dry.changed.into_iter().collect())),
                PlaceOutcome::Failed => None,
            }
        })
    };
    if let Some(placed) = attempt(game, &ctx) {
        return ControlFlow::Break(Some(placed));
    }
    if game.with_level(|_, level, _| (owner.retry)(level, &first)) {
        let next = placement::adjacent(&ctx, &first);
        if let Some(placed) = attempt(game, &next) {
            return ControlFlow::Break(Some(placed));
        }
    }
    game.with_level(|_, level, _| (owner.client_failed)(level, &first));
    ControlFlow::Break(None)
}
