// Stock 11cd body with placement checks and an item-first helper handoff.
fn pack_api_use_hand(game: &mut Game<'_>, block_hit: Option<&Hit>) -> Result<bool> {
    crate::game::transactions::pack_placement::run(game, block_hit.is_some(), |game| {
        if game.guest_use.is_none()
            && let Some(hit) = block_hit
        {
            return game.use_target_then_item(hit);
        }
        game.use_failed = false;
        // isSecondaryUseActive with something in either hand keeps blocks
        // from reacting.
        let sneaking = game.keys.held(Mapping::Sneak);
        let hands_full = game.stack_in(game.selected).is_some() || game.offhand.is_some();
        let mut anchor_passed = false;
        // Native mods, where ServerPlayerGameMode.useItemOn starts
        // (RightClickBlock): a cancel answers for the block and the item, and
        // its PASS goes on to Item.use, which a guest's UseItem asks for.
        // A slow tick's line names the phase of a use that took it (#8669): the
        // mods' hook, the block's own use, then the item's.
        use mod_api::InteractionResult as Answer;
        use mod_api::TriState;
        let on_block = matches!(game.guest_use, Some(GuestUse::OnBlock(_)));
        let mut block_hit = block_hit;
        let (mut use_block, mut use_item) = (TriState::Default, TriState::Default);
        let block_phase = horizon_client::spans::guard("use_block");
        if let Some(hit) = block_hit {
            let held = game.held().cloned();
            let answer = horizon_client::spans::time("use_mods", || {
                game.right_click_block(hit, game.hand, held.as_ref())
            });
            match answer {
                native_hooks::BlockClickAnswer::Go {
                    use_block: block,
                    use_item: item,
                } => (use_block, use_item) = (block, item),
                native_hooks::BlockClickAnswer::Canceled(answer)
                    if answer.consumes_action() || answer == Answer::Fail =>
                {
                    if matches!(answer, Answer::Success | Answer::SuccessServer) {
                        game.swing_arm();
                    }
                    game.use_failed = answer == Answer::Fail;
                    return Ok(true);
                }
                native_hooks::BlockClickAnswer::Canceled(_) => {
                    (use_block, use_item) = (TriState::False, TriState::False);
                }
            }
        }
        // ServerPlayerGameMode.useItemOn: the held item's onItemUseFirst, when RightClickBlock didn't deny the item, ahead of the sneak gate and every block behaviour. Any non-PASS answer ends this hand's block interaction.
        if use_item.or(true)
            && let Some(hit) = block_hit
            && let Some(held) = game.held().cloned()
            && let Some(answer) = {
                let (answer, request) = swan_api::assisted::capture(|| {
                    game.item_use_first(hit, game.hand, &held)
                });
                answer.or_else(|| request.and_then(|request| {
                    crate::game::transactions::pack_assisted::place(game, hit, request)
                }))
            }
            && answer != Answer::Pass
        {
            if matches!(answer, Answer::Success | Answer::SuccessServer) {
                game.swing_arm();
            }
            game.use_failed = answer == Answer::Fail;
            return Ok(answer.consumes_action() || answer == Answer::Fail);
        }
        // ServerPlayerGameMode.useItemOn: after the spectator and sneak gates, BlockState.useItemOn first. ITEM_USED_ON_BLOCK sees the stack from before it, whichever phase consumes.
        let held = game.held().cloned();
        let empty = ItemStack::new("minecraft:air", 0);
        let before = held.as_ref().unwrap_or(&empty);
        if use_block.or(!(sneaking && hands_full))
            && let Some(hit) = block_hit
        {
            let state = game.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
            let mut block_answer =
                game.use_item_on_block(hit, game.hand, held.as_ref(), mod_api::UsePhase::Block);
            if block_answer.is_none()
                && mod_api::__private::has_part_hook(mod_api::HookId::UseItemOn)
                && api_values::block_state::block_listens(mod_api::HookId::UseItemOn, state)
                && let Ok(snapshot) = held.try_into_api()
            {
                let click = game.block_click(hit, game.hand, snapshot.as_ref());
                game.native_use_item_on(state, &click, &mut block_answer);
            }
            let mut chains_sign = false;
            if block_answer.is_none() {
                // TntBlock.useItemOn belongs to the block phase, before
                // ItemStack.useOn's adventure can_place_on gate. It reads the
                // hand as the block phase's listeners left it, as
                // `state.useItemOn(player.getItemInHand(hand), ...)` does.
                if let Some(stack) = game.held().cloned()
                    && game.ignite_tnt(&stack)?
                {
                    return Ok(true);
                }
                if game.use_on_cauldron(hit.pos)? {
                    game.swing_arm();
                    return Ok(true);
                }
                if let Some(placed) = game.use_on_campfire(hit.pos)? {
                    if placed {
                        game.swing_arm();
                    }
                    return Ok(true);
                }
                if game.use_lectern(hit.pos, held.as_ref()) {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_sign_applicator(hit.pos, held.as_ref()) {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_golem_statue(hit.pos, held.as_ref()) {
                    game.swing_arm();
                    return Ok(true);
                }
                if let Some(swings) = game.use_shelf(hit) {
                    game.trigger_block("minecraft:item_used_on_block", hit.pos, before);
                    if swings {
                        game.swing_arm();
                    }
                    return Ok(true);
                }
                if game.use_composter(hit.pos, held.as_ref()) {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_vault(hit.pos, held.as_ref())? {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_pumpkin(hit.pos, hit.face, held.as_ref())? {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_beehive(hit.pos, held.as_ref())? {
                    game.swing_arm();
                    return Ok(true);
                }
                if game.use_campfire_douse(hit, held.as_ref())? {
                    game.swing_arm();
                    return Ok(true);
                }
                block_answer = game.use_redstone_ore(hit.pos, held.as_ref())?;
                match game.use_respawn_anchor(hit.pos, held.as_ref())? {
                    respawn_anchor::AnchorUse::Charged => {
                        game.swing_arm();
                        return Ok(true);
                    }
                    // The main hand passes; its item is used, then the off hand's glowstone.
                    respawn_anchor::AnchorUse::Pass => anchor_passed = true,
                    respawn_anchor::AnchorUse::Other => {}
                }
                // Hanging signs chain on ceiling undersides and wall edges unless click commands run.
                chains_sign = game.chains_hanging_sign(hit.pos, hit.face, held.as_ref());
            }
            if block_answer.is_none() {
                use horizon_world::level::UseBranch::ItemOn;
                block_answer = game
                    .use_jukebox(hit.pos, state, held.as_ref(), ItemOn)
                    .or_else(|| game.use_decorated_pot(hit.pos, state, held.as_ref(), ItemOn))
                    .or_else(|| game.use_chiseled_bookshelf(hit, state, held.as_ref(), ItemOn));
            }
            // `ServerPlayerGameMode.useItemOn` runs `BlockState.useItemOn` for
            // either hand; only the main hand follows its TRY_WITH_EMPTY_HAND
            // with `useWithoutItem`.
            if !anchor_passed && !chains_sign {
                let face = match hit.face {
                    [0, 1, 0] => Direction::Up,
                    [0, -1, 0] => Direction::Down,
                    [0, 0, -1] => Direction::North,
                    [0, 0, 1] => Direction::South,
                    [-1, 0, 0] => Direction::West,
                    _ => Direction::East,
                };
                let player = game.use_context();
                let block_hit = horizon_core::geometry::BlockHit {
                    block: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
                    direction: face,
                    location: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
                    inside: hit.inside,
                };
                let item = held.as_ref().map(|s| s.item.to_string());
                let adds_candle = game
                    .with_level(|b, _, _| b.cake_candle_state(state, item.as_deref()).is_some());
                let pots_flower = game
                    .with_level(|b, _, _| b.potted_flower_state(state, item.as_deref()).is_some());
                let sign_consumes = game.sign_consumes_click(hit.pos);
                use horizon_world::level::{InteractionResult, UseBranch};
                let item_result = match block_answer {
                    Some(answer) => native_hooks::block_use_result(answer),
                    None => game.with_level(|b, level, ticks| {
                        b.block_use_item_on(level, ticks, state, block_hit, player, item.as_deref())
                    }),
                };
                let mut empty_template_ran = false;
                let (result, branch) = if let Some(result) = item_result {
                    (result, UseBranch::ItemOn)
                } else if game.hand == Hand::Main {
                    let mut empty_answer = None;
                    if mod_api::__private::has_part_hook(mod_api::HookId::UseWithoutItem)
                        && api_values::block_state::block_listens(
                            mod_api::HookId::UseWithoutItem,
                            state,
                        )
                        && let Ok(snapshot) = game.held().try_into_api()
                    {
                        let click = game.block_click(hit, game.hand, snapshot.as_ref());
                        game.native_use_without_item(state, &click, &mut empty_answer);
                    }
                    if empty_answer.is_none()
                        && game
                            .res
                            .behaviours()
                            .data(state)
                            .is(horizon_world::level::classes::Class::Fence)
                        && game.use_knot(hit.pos, false)
                    {
                        game.trigger_default_block_use(hit.pos);
                        return Ok(true);
                    }
                    let answer = empty_answer.or_else(|| {
                        game.use_jukebox(hit.pos, state, None, UseBranch::WithoutItem)
                            .or_else(|| {
                                game.use_decorated_pot(hit.pos, state, None, UseBranch::WithoutItem)
                            })
                            .or_else(|| {
                                game.use_chiseled_bookshelf(
                                    hit,
                                    state,
                                    None,
                                    UseBranch::WithoutItem,
                                )
                            })
                    });
                    let result = if let Some(answer) = answer {
                        native_hooks::block_use_result(answer).unwrap_or(InteractionResult::Pass)
                    } else {
                        empty_template_ran = true;
                        let player = game.use_context();
                        game.with_block_use_level(|b, level, ticks| {
                            b.use_without_item(level, ticks, state, block_hit, player)
                        })
                    };
                    (result, UseBranch::WithoutItem)
                } else {
                    (InteractionResult::Pass, UseBranch::ItemOn)
                };
                game.process_level_events()?;
                // CakeBlock.useItemOn: the candle is used up and counted.
                if block_answer.is_none()
                    && adds_candle
                    && result == horizon_world::level::InteractionResult::Success
                    && let Some(used) = held.as_ref()
                {
                    game.award_stat("used", &used.item, 1);
                    game.consume_held();
                }
                // FlowerPotBlock.useItemOn: the plant is potted, used up, and counted.
                if block_answer.is_none()
                    && pots_flower
                    && result == horizon_world::level::InteractionResult::Success
                    && let Some(used) = held.as_ref()
                {
                    game.award_stat("used", &used.item, 1);
                    game.award_custom_stat("pot_flower", 1);
                    game.consume_held();
                    if let (Some(player), Some(name)) =
                        (game.lan_acting_uuid, game.lan_acting_name.clone())
                    {
                        game.native_player_flower_pot_manipulate(
                            player, &name, hit.pos, &used.item,
                        );
                    }
                }
                // These effects belong to the vanilla method, not its Part replacement.
                if empty_template_ran && result == horizon_world::level::InteractionResult::Success
                {
                    let name = game
                        .res
                        .facts()
                        .get(game.world.block(hit.pos[0], hit.pos[1], hit.pos[2]))
                        .name
                        .clone();
                    match &*name {
                        "minecraft:note_block" => game.award_custom_stat("tune_noteblock", 1),
                        "minecraft:bell" => game.award_custom_stat("bell_ring", 1),
                        "minecraft:lever" => game.lever_puff(hit.pos),
                        _ => {}
                    }
                }
                let sign_passes = empty_template_ran
                    && branch == UseBranch::WithoutItem
                    && game.res.facts().get(state).sign_form().is_some()
                    && !sign_consumes;
                if result.consumes_action() && !sign_passes {
                    // ServerPlayerGameMode.useItemOn: ITEM_USED_ON_BLOCK with the stack before the use, or DEFAULT_BLOCK_USE.
                    match branch {
                        horizon_world::level::UseBranch::ItemOn => {
                            game.trigger_block("minecraft:item_used_on_block", hit.pos, before);
                        }
                        horizon_world::level::UseBranch::WithoutItem => {
                            game.trigger_default_block_use(hit.pos);
                        }
                    }
                    if result.should_swing() {
                        // SUCCESS swings on the client too; the beds, light, respawn anchor and sign's own uses are SUCCESS_SERVER.
                        if server_only_block_use(game.res.facts().get(state), branch) {
                            game.swing_arm();
                        } else {
                            game.swing_arm_predicted();
                        }
                    }
                    return Ok(true);
                }
            }
        }
        // RightClickBlock's useItem FALSE: no ItemStack.useOn, so only Item.use is left (a guest's UseItem asks for it).
        if !use_item.or(true) {
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        drop(block_phase);
        let _item_phase = horizon_client::spans::guard("use_item");
        let stack = game.held().cloned();
        let info = stack
            .as_ref()
            .and_then(|s| game.items().get(&s.item))
            .cloned();
        if stack.is_some() && info.is_none() {
            return Ok(false);
        }
        // ServerPlayerGameMode.useItem and useItemOn: an item on cooldown is not used (PASS, so the other hand may still act), unless
        // RightClickBlock's useItem TRUE forces a block click's useOn, even with an empty hand (the broadcast phase can still handle it).
        let forced = on_block && use_item == TriState::True;
        if !forced
            && stack
                .as_ref()
                .zip(info.as_ref())
                .is_none_or(|(stack, info)| {
                    game.cooldowns
                        .is_on_cooldown(&horizon_client::cooldowns::group(
                            stack,
                            info.use_cooldown.as_ref(),
                        ))
                })
        {
            return Ok(false);
        }
        // ItemStack.useOn: adventure's predicate selects Item.useOn before its event and Part, not just before the eventual block placement.
        if let Some(hit) = block_hit
            && !game.may_build()
            && !game.can_place_on_in_adventure(hit.pos)
        {
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        // Native mods, where ItemStack.useOn and Item.use start: the block aimed at had its turn, and the item is off cooldown. A guest's
        // UseItemOn reaches only useOn, its UseItem only use.
        if let Some(hit) = block_hit
            && let Some(answer) = game.use_item_on_block(
                hit,
                game.hand,
                stack.as_ref(),
                mod_api::UsePhase::ItemAfterBlock,
            )
        {
            if answer.consumes_action() {
                game.trigger_block("minecraft:item_used_on_block", hit.pos, before);
                if matches!(answer, Answer::Success | Answer::SuccessServer) {
                    game.swing_arm();
                }
                return Ok(true);
            }
            if answer == Answer::Fail {
                game.use_failed = true;
                return Ok(true);
            }
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        // An empty stack has no item Part or vanilla Item.useOn implementation.
        let (Some(stack), Some(info)) = (stack, info) else {
            return Ok(false);
        };
        if let Some(hit) = block_hit
            && let Some(answer) = game.item_on_interaction(hit, game.hand, &stack)
        {
            if game.interaction_consumed(answer) {
                game.trigger_block("minecraft:item_used_on_block", hit.pos, before);
                return Ok(true);
            }
            if answer == Answer::Fail {
                game.use_failed = true;
                return Ok(true);
            }
        }
        if let Some(used) = game.use_item_fallthrough(&stack, on_block) {
            return Ok(used);
        }
        // LeadItem.useOn follows the block and the item's override, including
        // when sneaking bypassed the block's useWithoutItem.
        if block_hit.is_some() && &*stack.item == "minecraft:lead" && game.interact_knot() {
            return Ok(true);
        }
        // ItemStack.useOn: after the block's own useItemOn/useWithoutItem
        // passed, and only where the player may use an item on that block.
        // DebugStickItem.useOn cycles the selected property.
        let may_use_on = block_hit.is_some_and(|hit| game.may_use_on(hit.pos));
        if may_use_on
            && let Some(hit) = block_hit
            && let Some(success) = game.debug_stick_use_on(hit.pos)?
        {
            // `Minecraft.startUseItem`: the stick's client-side `useOn` is
            // SUCCESS, so the actor's hand swings; a remote guest swings in
            // its own client, not on the server.
            if game.lan_acting.is_none() {
                game.swing_arm();
            }
            if success {
                // `ServerPlayerGameMode.useItemOn`: a consuming `useOn` triggers ITEM_USED_ON_BLOCK.
                game.trigger_block("minecraft:item_used_on_block", hit.pos, before);
            } else {
                // DebugStickItem.useOn's FAIL.
                game.use_failed = true;
            }
            return Ok(true);
        }
        if may_use_on && game.use_bone_meal(&stack)? {
            return Ok(true);
        }
        // ShearsItem.useOn: shears crop a growing plant's head to its top age.
        if may_use_on
            && let Some(hit) = block_hit
            && game.shears_crop(hit.pos, &stack)?
        {
            return game.finish_item_block_use(block_hit, before);
        }
        // A guest's UseItemOn stops at ItemStack.useOn: what Item.use does
        // (throw, drink, eat, raise, equip) waits for its UseItem.
        let spawn_egg = stack.item.ends_with("_spawn_egg");
        use horizon_client::first_person::UseResult;
        let swings = game.swings_started;
        match game.use_tool(&stack, block_hit.is_some())? {
            UseResult::Success { swing } => {
                if (UseResult::Success { swing }).should_swing(swings, game.swings_started) {
                    game.swing_arm();
                }
                return game.finish_item_block_use(block_hit, before);
            }
            UseResult::Fail => {
                game.use_failed = true;
                return Ok(true);
            }
            UseResult::Pass => {}
        }
        // PotionItem.useOn comes before PotionItem.use's drink.
        if may_use_on
            && let Some(hit) = block_hit
            && game.use_water_bottle_on_block(hit.pos, hit.face, &stack)?
        {
            return Ok(true);
        }
        // a mod's item used over time: its Item.use, once a block item's
        // useOn had its turn.
        if !on_block && (info.block.is_none() || block_hit.is_none()) && game.start_mod_use(&stack)
        {
            return Ok(true);
        }
        if (!on_block && game.use_potion_item(&stack)?)
            || ((!on_block || (spawn_egg && block_hit.is_some())) && game.throw_item(&stack)?)
        {
            return Ok(true);
        }
        // BrushItem.useOn: brushing starts on the block aimed at (CONSUME).
        if block_hit.is_some() && &*stack.item == "minecraft:brush" {
            game.start_using_item();
            return Ok(true);
        }
        if !on_block
            && (game.raise_shield(game.held_slot())
                || game.use_fishing_rod(&stack)
            || game.use_crossbow(&stack)
            || game.use_trident(&stack)
            || game.use_spear(&stack)
            || game.boost_firework(&stack)
            || game.use_empty_map(&stack)
                || game.use_book(&stack)
                // KnowledgeBookItem.use: the recipes it names become known.
                || game.use_knowledge_book(&stack))
        {
            return Ok(true);
        }
        // Block items (heads, carved pumpkins) aimed at a block are placed
        // first (useItemOn before useItem).
        if !on_block
            && !(info.block.is_some() && block_hit.is_some())
            && let Some(ends) = game.equip_use(&stack)
        {
            return Ok(ends);
        }
        if !on_block && &*stack.item == "minecraft:spyglass" {
            game.use_spyglass();
            return Ok(true);
        }
        // FoodOnAStickItem.use with no boost (not riding its mount, or the
        // mount refused): PASS, but counted as a use of the stick.
        if !on_block
            && matches!(
                &*stack.item,
                "minecraft:carrot_on_a_stick" | "minecraft:warped_fungus_on_a_stick"
            )
        {
            game.award_stat("used", &stack.item, 1);
        }
        // BundleItem.use: startUsingItem, then onUseTick empties it.
        if !on_block && info.bundle {
            game.start_using_item();
            game.swing_arm();
            return Ok(true);
        }
        if !on_block && &*stack.item == "minecraft:goat_horn" {
            game.use_instrument(&stack);
            return Ok(true);
        }
        if !on_block && &*stack.item == "minecraft:bow" {
            // BowItem.use: ArrowNockEvent, then FAIL without ammunition.
            let found_projectile = game.get_projectile(&stack).is_some();
            let has_ammo = found_projectile || game.creative;
            let player = horizon_client::lan::playerdata::ints_uuid(game.acting_player_uuid());
            let name = game.acting_player_name().to_owned();
            let (hand, mut cancel) = (game.hand, false);
            game.native_arrow_nock(player, &name, &stack, hand, has_ammo, &mut cancel);
            if has_ammo && !cancel {
                game.start_using_item();
            }
            return Ok(true);
        }
        // Block foods attempt placement before starting consumption.
        if !on_block && (info.block.is_none() || block_hit.is_none()) && game.start_eating(&info) {
            return Ok(true);
        }
        // BoatItem.use also performs its own fluid/block raycast.
        if !on_block && game.place_boat(&stack) {
            return Ok(true);
        }
        // ItemStack.useOn passes in adventure mode unless the item's
        // can_place_on matches the clicked block; Item.use then runs as usual.
        if let Some(hit) = block_hit
            && game.may_use_on(hit.pos)
            && (game.launch_firework(hit, &stack)
                || game.place_minecart(hit, &stack)
                || game.place_painting(hit, &stack)
                || game.place_item_frame(hit, &stack)
                || game.use_lodestone_compass(hit, &stack, before)
                || game.use_map_on_banner(hit, &stack, before)
                || game.place_armor_stand(hit, &stack)
                || game.place_cushion(hit, &stack))
        {
            return Ok(true);
        }
        // EndCrystalItem.useOn: its FAIL (another block, no free cell above, an
        // entity in the cell) ends the click, so the off hand gets no turn.
        if let Some(hit) = block_hit
            && game.may_use_on(hit.pos)
            && &*stack.item == "minecraft:end_crystal"
        {
            if !game.place_end_crystal(hit, &stack) {
                game.use_failed = true;
            }
            return Ok(true);
        }
        if game.use_ender_eye(&stack, block_hit.is_some())? {
            return Ok(true);
        }
        // PlaceOnWaterBlockItem.use: the lily pad and frogspawn aim at the block
        // or water source the SOURCE_ONLY ray meets and are placed on the
        // position above it.
        let water_placement = matches!(&*stack.item, "minecraft:lily_pad" | "minecraft:frogspawn");
        let water_hit;
        let hit = if water_placement {
            let Some(h) = game.pick_fluid() else {
                return Ok(false);
            };
            water_hit = Hit {
                pos: [h.pos[0], h.pos[1] + 1, h.pos[2]],
                ..h
            };
            &water_hit
        } else {
            let Some(hit) = block_hit else {
                return Ok(false);
            };
            hit
        };
        if info.block.is_none() {
            return Ok(false);
        }
        if !game.may_use_on(hit.pos) {
            // ItemStack.useOn passes in adventure mode; useItem eats.
            return Ok(!on_block && game.start_eating(&info));
        }
        let face = match hit.face {
            [0, 1, 0] => Direction::Up,
            [0, -1, 0] => Direction::Down,
            [0, 0, -1] => Direction::North,
            [0, 0, 1] => Direction::South,
            [-1, 0, 0] => Direction::West,
            _ => Direction::East,
        };
        // BlockItem.place through the vanilla placement rules.
        let ctx = PlaceContext {
            clicked_pos: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
            face,
            hit: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
            inside: hit.inside,
            yaw: game.yaw,
            pitch: game.pitch,
            sneaking: game.keys.held(Mapping::Sneak),
            item: stack.item.to_string(),
            can_use_game_master_blocks: game.can_use_game_master_blocks(),
        };
        use crate::game::transactions::pack_placement as placement;
        let mut ctx = ctx;
        // Journaled placements own a single transaction and cannot be redirected.
        let owner = if swan_api::placement::active() {
            None
        } else {
            swan_api::placement::__retry(&ctx.item)
        };
        let first = owner.and_then(|owner| placement::context(game, &ctx).map(|c| (owner, c)));
        let outcome = if game.player_place_canceled(&ctx) || placement::arm(game, &ctx) {
            PlaceOutcome::Failed
        } else {
            let outcome = game.with_level(|b, level, ticks| b.place_block(level, ticks, &ctx));
            if outcome == PlaceOutcome::Failed
                && let Some((owner, original)) = first
                && game.with_level(|_, level, _| (owner.retry)(level, &original))
            {
                ctx = placement::adjacent(&ctx, &original);
                let p = ctx.clicked_pos;
                // Adventure can_place_on was checked against the actual click.
                // The synthetic hit is not another ItemStack.useOn.
                if game.may_interact_at(p)
                    && let Some(next) = placement::context(game, &ctx)
                    && (next.pos == p || game.may_interact_at(next.pos))
                    && !game.player_place_canceled(&ctx)
                {
                    game.with_level(|b, level, ticks| b.place_block(level, ticks, &ctx))
                } else {
                    PlaceOutcome::Failed
                }
            } else {
                outcome
            }
        };
        let PlaceOutcome::Placed { pos, state } = outcome else {
            game.process_level_events()?;
            // BlockItem.useOn: a consumable that could not be placed is used,
            // which ItemStack.useOn counts as a use of the item.
            if game.start_eating(&info) {
                game.award_stat("used", &stack.item, 1);
            } else {
                // BlockItem.place's FAIL.
                game.use_failed = true;
            }
            return Ok(true);
        };
        let target = [pos.x, pos.y, pos.z];
        let game_master = game.can_use_game_master_blocks();
        let state = game.lectern_placed(target, state, &stack, game_master)?;
        let state = game.apply_item_block_state(target, state, &stack)?;
        let key = (target[0], target[1], target[2]);
        if !game.world.block_entities.stateful_entity(state.0)
            && let Some(entity) = game.new_block_entity_for_state(state)
        {
            game.world.block_entities.insert(key, entity);
        }
        game.apply_placed_item(target, &stack, game_master);
        // Block.setPlacedBy.
        match game.world.block_entities.get(&key) {
            Some(BlockEntity::CommandBlock(_)) => {
                let data = stack.data().is_some_and(|d| {
                    d.other(horizon_client::block_entity_item::BLOCK_ENTITY_DATA)
                        .is_some()
                });
                game.command_block_placed(key, !data);
            }
            Some(BlockEntity::StructureBlock(_)) => game.structure_block_placed(key),
            Some(BlockEntity::TestBlock(_)) => game.test_block_placed(key),
            Some(BlockEntity::Jukebox(_)) => game.jukebox_placed(target, &stack),
            Some(BlockEntity::Sign(sign)) if !sign.waxed && sign.front.has_editable_text() => {
                game.open_text_edit(key, true)
            }
            _ => {}
        }
        let placer = game.native_acting_player();
        game.block_item_placed(&stack, placer, pos, &ctx);
        if crate::game::transactions::pack_placement::after_notice(game) { return Ok(true); }
        // BlockItem.place's SUCCESS: the client swings with its own prediction.
        game.swing_arm_predicted();
        // BlockItem.place's sound is among the level events;
        // SolidBucketItem.getPlaceSound replaces it with the bucket's own.
        let solid_bucket = &*stack.item == "minecraft:powder_snow_bucket";
        if solid_bucket {
            for event in &mut game.level_events {
                if let LevelEvent::Sound { pos: at, sound, .. } = event
                    && *at == pos
                {
                    *sound = "minecraft:item.bucket.empty_powder_snow".into();
                }
            }
        }
        game.process_level_events()?;
        // BlockItem.place: the used statistic and the placed_block trigger.
        game.award_stat("used", &stack.item, 1);
        game.trigger_block("minecraft:placed_block", target, &stack);
        game.check_wither_spawn(target)?;
        game.check_golem_spawn(target)?;
        game.consume_held();
        // SolidBucketItem.useOn: BucketItem.getEmptySuccessItem in hand.
        if solid_bucket && !game.creative {
            *game.held_mut() = Some(ItemStack::new("minecraft:bucket", 1));
        }
        // ItemStack.useOn applies the pre-use stack's component side effects
        // after the successful placement and its hand replacement.
        game.apply_use_cooldown(&stack);
        Ok(true)
    
    })
}
