fn bounded_integer_parser(
    kind: &str,
) -> std::ops::ControlFlow<Option<(&'static str, Value, ArgType)>> {
    use std::ops::ControlFlow;
    let Some((min, max)) = swan_api::command::integer_bounds(kind) else {
        return ControlFlow::Continue(());
    };
    ControlFlow::Break(Some((
        "brigadier:integer",
        json!({"min": min, "max": max}),
        ArgType::Integer { min, max },
    )))
}
