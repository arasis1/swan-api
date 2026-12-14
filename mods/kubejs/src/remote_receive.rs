fn remote_receive(
    game: &mut Game<'_>,
    endpoint: Endpoint,
    incoming: &mut Incoming,
    operation: impl FnOnce(&mut Game<'_>, Endpoint, &mut Incoming) -> bool,
) -> bool {
    let target = crate::game::remote::kubejs_remote::visible_target(game, &endpoint, incoming);
    let run = || operation(game, endpoint, incoming);
    match target {
        Some((uuid, entity)) => kubejs::client::with_visible(uuid, entity, run),
        None => run(),
    }
}
