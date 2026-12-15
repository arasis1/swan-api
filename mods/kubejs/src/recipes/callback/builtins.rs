use super::{Builtin, Error, Host, Value, Visit};

pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Text { .. } | Value::Handle(_) => true,
    }
}

pub(super) fn iterate(
    receiver: Value,
    filter: bool,
    line: usize,
    visit: &mut Visit<'_>,
) -> Result<Value, Error> {
    let Value::Array(items) = receiver else {
        let method = if filter { "filter" } else { "forEach" };
        return Err(Error {
            line,
            message: format!("{method} requires an array"),
        });
    };
    if filter {
        let mut kept = Vec::new();
        for item in items {
            if truthy(&visit(item.clone())?) {
                kept.push(item);
            }
        }
        Ok(Value::Array(kept))
    } else {
        for item in items {
            visit(item)?;
        }
        Ok(Value::Undefined)
    }
}

fn includes(items: &[Value], needle: &Value) -> Result<bool, String> {
    for item in items {
        // SameValueZero. Only host handles carry object identity across slot reads.
        let equal = match (item, needle) {
            (Value::Number(a), Value::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Value::Array(_), Value::Array(_)) | (Value::Text { .. }, Value::Text { .. }) => {
                return Err("includes requires object identity for array or Text elements".into());
            }
            _ => item == needle,
        };
        if equal {
            return Ok(true);
        }
    }
    Ok(false)
}

fn append_string(out: &mut String, value: &Value) -> Result<(), String> {
    match value {
        Value::Undefined => out.push_str("undefined"),
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::String(s) => out.push_str(s),
        Value::Number(n) if *n == 0.0 => out.push('0'),
        Value::Number(n) if n.is_infinite() => {
            out.push_str(if *n < 0.0 { "-Infinity" } else { "Infinity" });
        }
        Value::Number(n) if n.abs() >= 1e21 || n.abs() < 1e-6 => {
            let scientific = format!("{n:e}");
            if n.abs() >= 1e21 {
                out.push_str(&scientific.replace('e', "e+"));
            } else {
                out.push_str(&scientific);
            }
        }
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                if !matches!(item, Value::Undefined | Value::Null) {
                    append_string(out, item)?;
                }
            }
        }
        Value::Handle(_) | Value::Text { .. } => {
            return Err("cannot stringify host objects or Text without a host conversion".into());
        }
    }
    Ok(())
}

pub(super) fn apply(
    builtin: Builtin,
    args: &[Value],
    host: &mut dyn Host,
) -> Result<Value, String> {
    use Builtin::*;
    match (builtin, args) {
        (Includes, [Value::Array(items), needle]) => Ok(Value::Bool(includes(items, needle)?)),
        (Includes, [Value::String(s), needle]) => {
            let mut search = String::new();
            append_string(&mut search, needle)?;
            Ok(Value::Bool(s.contains(&search)))
        }
        (Length, [Value::Array(items)]) => Ok(Value::Number(items.len() as f64)),
        (Length, [Value::String(s)]) => Ok(Value::Number(s.encode_utf16().count() as f64)),
        (Template, pieces) => {
            let mut text = String::new();
            for piece in pieces {
                append_string(&mut text, piece)?;
            }
            Ok(Value::String(text))
        }
        (Translate, [Value::String(key)]) => Ok(Value::Text {
            key: key.clone(),
            red: false,
        }),
        (Red, [Value::Text { key, .. }]) => Ok(Value::Text {
            key: key.clone(),
            red: true,
        }),
        (Log, [value]) => {
            let mut message = String::new();
            append_string(&mut message, value)?;
            host.log(&message);
            Ok(Value::Undefined)
        }
        (Includes, _) => Err("includes requires an array or string and one search value".into()),
        (Length, _) => Err("length requires an array or string".into()),
        (Translate, _) => Err("Text.translate requires one string key".into()),
        (Red, _) => Err("red requires a Text receiver".into()),
        (Log, _) => Err("console.log requires one value".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::*;

    #[derive(Default)]
    struct Console(Vec<std::string::String>);

    impl Host for Console {
        fn get(&mut self, _: u32, _: &str) -> Result<Value, std::string::String> {
            unreachable!()
        }

        fn call(&mut self, _: u32, _: &str, _: &[Value]) -> Result<Value, std::string::String> {
            unreachable!()
        }

        fn log(&mut self, message: &str) {
            self.0.push(message.into());
        }
    }

    #[test]
    fn filter_keeps_originals_and_for_each_ignores_returns() {
        let input = Array(vec![Handle(2), Handle(0), Handle(2)]);
        let kept = iterate(input, true, 4, &mut |item| {
            Ok(if item == Handle(0) {
                Number(f64::NAN)
            } else {
                Array(vec![])
            })
        })
        .unwrap();
        let mut seen = Vec::new();
        let result = iterate(kept, false, 5, &mut |item| {
            seen.push(item);
            Ok(Bool(false))
        });
        assert_eq!(result.unwrap(), Undefined);
        assert_eq!(seen, [Handle(2), Handle(2)]);
        assert!(truthy(&Handle(0)));
        for v in [Undefined, Null, Bool(false), Number(-0.0), String("".into())] {
            assert!(!truthy(&v));
        }
    }

    #[test]
    fn callback_error_stops_both_methods_at_inner_line() {
        for filter in [false, true] {
            let mut count = 0;
            let mut visit = |_| {
                count += 1;
                Err(Error {
                    line: 12,
                    message: "inner".into(),
                })
            };
            let err = iterate(Null, filter, 8, &mut visit).unwrap_err();
            assert_eq!(err.line, 8);
            let err = iterate(Array(vec![Null, Null]), filter, 8, &mut visit).unwrap_err();
            assert_eq!(count, 1);
            assert_eq!((err.line, err.message.as_str()), (12, "inner"));
        }
    }

    #[test]
    fn membership_and_utf16_length() {
        let mut host = Console::default();
        let items = Array(vec![Number(f64::NAN), Number(-0.0), Handle(1)]);
        for (needle, expected) in [
            (Number(f64::NAN), true),
            (Number(0.0), true),
            (String("0".into()), false),
            (Handle(1), true),
            (Handle(2), false),
        ] {
            let result = apply(Builtin::Includes, &[items.clone(), needle], &mut host);
            assert_eq!(result.unwrap(), Bool(expected));
        }
        let s = String("𐐀42".into());
        let len = apply(Builtin::Length, std::slice::from_ref(&s), &mut host);
        assert_eq!(len.unwrap(), Number(4.0));
        let found = apply(Builtin::Includes, &[s, Number(42.0)], &mut host);
        assert_eq!(found.unwrap(), Bool(true));
    }

    #[test]
    fn formatted_log_and_styled_translation() {
        let mut host = Console::default();
        let pieces = [
            String("result=".into()),
            Array(vec![Number(-0.0), Null, Number(1e21), Number(1e-7)]),
            String("/".into()),
            Undefined,
            String("".into()),
        ];
        let message = apply(Builtin::Template, &pieces, &mut host).unwrap();
        assert_eq!(apply(Builtin::Log, &[message], &mut host).unwrap(), Undefined);
        assert!(apply(Builtin::Log, &[Handle(1)], &mut host).is_err());
        assert_eq!(host.0, ["result=0,,1e+21,1e-7/undefined"]);
        let key = String("example.key".into());
        assert!(apply(Builtin::Red, std::slice::from_ref(&key), &mut host).is_err());
        let text = apply(Builtin::Translate, &[key], &mut host).unwrap();
        assert_eq!(
            apply(Builtin::Red, &[text], &mut host).unwrap(),
            Text {
                key: "example.key".into(),
                red: true
            }
        );
    }
}
