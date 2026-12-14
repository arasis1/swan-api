fn pack_join_prepare(game: &mut Game<'_>, conn: u32) -> ::core::ops::ControlFlow<()> {
    crate::game::lan::pack_join::gate(game, conn)
}
