use mod_api::serde_json::{self, Value};
use std::{fs, io, path::Path};

/// Read one KubeJS BaseProperties boolean without writing defaults back to disk.
pub(crate) fn read_bool(path: &Path, key: &str, default: bool) -> Result<bool, String> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(default),
        Err(e) => return Err(format!("{} ({key}): {e}", path.display())),
    };
    parse_bool(&source, key, default).map_err(|e| format!("{} ({key}): {e}", path.display()))
}

fn parse_bool(source: &str, key: &str, default: bool) -> Result<bool, String> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let root: Value = serde_json::from_str(source).map_err(|e| {
        format!("expected standard JSON; Gson lenient syntax is unsupported: {e}")
    })?;
    let object = root.as_object().ok_or("expected a JSON object")?;
    // BaseProperties substitutes the default only for the property itself.
    let mut value = match object.get(key) {
        None | Some(Value::Null) => return Ok(default),
        Some(value) => value,
    };
    // Gson 2.10.1 JsonArray delegates to its sole element. JsonPrimitive
    // parses non-booleans with Boolean.parseBoolean, without trimming.
    while let Value::Array(items) = value {
        let [only] = items.as_slice() else {
            return Err(format!("expected one array element, got {}", items.len()));
        };
        value = only;
    }
    match value {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => Ok(s.eq_ignore_ascii_case("true")),
        Value::Number(_) => Ok(false),
        _ => Err("cannot convert this value to a Gson boolean".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_defaults_and_gson_conversions() {
        for default in [false, true] {
            for source in [r#"{"other":true}"#, r#"{"x":null}"#] {
                assert_eq!(parse_bool(source, "x", default), Ok(default));
            }
        }
        for (value, expected) in [
            ("true", true), ("false", false), ("1", false),
            (r#""TrUe""#, true), (r#"" true""#, false),
            ("[[true]]", true), (r#"["false"]"#, false),
        ] {
            let source = format!("\u{feff}{{\"x\":{value}}}");
            assert_eq!(parse_bool(&source, "x", !expected), Ok(expected), "{value}");
        }
    }

    #[test]
    fn rejects_unsupported_syntax_and_invalid_conversions() {
        for input in ["{x:true}", "{'x':true}", "{// comment\n\"x\":true}"] {
            let error = parse_bool(input, "x", false).unwrap_err();
            assert!(error.contains("lenient") && error.contains("line"));
        }
        for value in ["[]", "[true,false]", "[null]", "{}"] {
            assert!(parse_bool(&format!("{{\"x\":{value}}}"), "x", false).is_err());
        }
        assert!(parse_bool("null", "x", true).is_err());
    }
}
