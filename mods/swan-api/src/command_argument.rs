fn bounded_integer_argument(node: &Value) -> std::ops::ControlFlow<ArgType> {
    use std::ops::ControlFlow;
    if node["parser"] == "brigadier:integer" {
        let properties = &node["properties"];
        let bound = |key: &str| i32::try_from(properties[key].as_i64()?).ok();
        if let (Some(min), Some(max)) = (bound("min"), bound("max")) {
            return ControlFlow::Break(ArgType::Integer { min, max });
        }
    }
    ControlFlow::Continue(())
}
