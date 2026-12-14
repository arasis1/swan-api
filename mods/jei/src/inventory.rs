fn jei_inventory(game: &mut Game<'_>, batch: &mut HudBatch, original: impl FnOnce(&mut Game<'_>, &mut HudBatch) -> ()) {
    original(game, batch);
    jei_overlay::draw(game, batch);
}
