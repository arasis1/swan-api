fn pack_join_send(
    game: &mut Game<'_>,
    player: PlayerRef,
    id: &PayloadId,
    bytes: PayloadBytes,
) -> Result<PayloadAccepted, PayloadSendError> {
    if let Some((sender, epoch)) = crate::game::lan::pack_join::recipient(game, player, id) {
        return game.queue_payload(Endpoint::server(sender), epoch, id, bytes);
    }
    let sender = game.online_player_record(player)
        .ok_or(PayloadSendError::StaleEpoch)?.sender.clone();
    game.queue_current_payload(Endpoint::server(sender), id, bytes)
}
