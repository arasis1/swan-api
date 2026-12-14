fn command_result(
    game: &mut Game<'_>,
    id: &str,
    context: &Context,
    original: impl FnOnce(&mut Game<'_>, &str, &Context) -> R<i32>,
) -> R<i32> {
    use horizon_gameplay::api_values::TryIntoEngine;
    use swan_api::command::{dispatch, Feedback};

    // run_leaf consumes the result for execute store immediately after this call.
    if id != "native_mod_command" {
        return original(game, id, context);
    }
    let (result, messages) = dispatch(|| original(game, id, context))?;
    if !messages.is_empty() {
        // Match native_feedback's origin after execute in/at. Keep the
        // caller's silence, block/cart tracking and admin broadcast rules.
        let source = game.command_source.unwrap_or_else(|| game.player_source());
        game.with_source(Source {
            dimension: source.origin_dimension,
            ..source
        }, |game| -> R<()> {
            for feedback in messages {
                let (message, broadcast) = match feedback {
                    Feedback::Success { message, broadcast } => (message, Some(broadcast)),
                    Feedback::Failure(message) => (message, None),
                };
                let text = message.try_into_engine(&()).map_err(|_| err("command.failed", &[]))?;
                match broadcast {
                    Some(true) => game.feedback(text),
                    Some(false) => game.feedback_unbroadcast(text),
                    None => game.command_failure(text),
                }
            }
            Ok(())
        })?;
    }
    Ok(result)
}
