fn placement_click(
    game: &mut Game<'_>,
    hand: Hand,
    original: impl FnOnce(&mut Game<'_>, Hand) -> bool,
) -> bool {
    swan_api::placement::__client_click(|| original(game, hand))
}
