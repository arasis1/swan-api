fn camera_hand_during_gui_post(
    game: &Game<'_>,
    draw: &mut HudBatch,
    corners: &mut Corners,
    original: impl FnOnce(&Game<'_>, &mut HudBatch, &mut Corners) -> (),
) {
    use horizon_gameplay::api_values::TryIntoApi;

    // SetEquipment keeps the tracked stack on the mob or armor stand.
    // None here means no usable snapshot, distinct from a known empty slot.
    let snapshot = game.remote_camera_id().and_then(|id| {
        let entity = game.camera_entity().filter(|e| e.id() == id)?;
        let slot = mod_api::EquipmentSlot::MainHand as usize;
        let stack = if let Some(mob) = game.camera_mob() {
            mob.equipment_stacks().get(slot).map(|s| s.try_into_api()).transpose().ok()?
        } else {
            let stand = game.armor_stands.iter().find(|stand| stand.id == id)?;
            stand.equipment.get(slot).map(|s| s.try_into_api()).transpose().ok()?
        };
        Some((entity, stack))
    });
    renderjs::with_camera_hand(snapshot, || original(game, draw, corners));
}
