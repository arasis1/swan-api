fn jei_mod_screen(game: &mut Game<'_>, batch: &mut HudBatch) {
    if game.mod_screen().is_some() && !game.prompt_open() {
        jei_overlay::draw(game, batch);
    }
}
