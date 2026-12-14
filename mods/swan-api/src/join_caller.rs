fn pack_join_caller(
    game: &mut Game<'_>,
    conn: u32,
    entities: &[EntityState],
    spawn: [f64; 3],
) {
    crate::game::lan::pack_join::caller(game, conn, entities, spawn)
}
