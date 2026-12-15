//! Curios 9.6.1 CuriosSlotManager.fromJson and CuriosEntityManager.parse*.
//! Call once per winning resource in pack encounter order, using the converter's
//! namespace and path (no directory prefix or extension). The caller evaluates
//! conditions on the complete JSON object and resolves registered entity types.
//! Collect every returned file, even with diagnostics, for slots::merge_slots
//! or slots::merge_entities. IMC, Common settings and tag membership enter there.
//! Log diagnostics with the source ID. An Err stops this generation.

use super::slots::{DropRule, EntityFile, Size, SlotFields, SlotFile};
use mod_api::{Identifier, serde_json::{self, Value}};
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq)]
pub struct Decoded<T> {
    pub file: Option<T>,
    pub diagnostics: Vec<String>,
}

impl<T> Decoded<T> {
    fn skipped() -> Self {
        Self { file: None, diagnostics: Vec::new() }
    }

    fn rejected(reason: String) -> Self {
        Self { file: None, diagnostics: vec![reason] }
    }
}

// SimpleJsonResourceReloadListener reads each document before manager dispatch.
fn document(bytes: &[u8]) -> Result<Value, String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    serde_json::from_slice(bytes).map_err(|e| e.to_string())
}

// GsonHelper.getAsString/getAsBoolean accept JSON primitives. getAsInt
// requires a number, truncates fractions and keeps the low Java int bits.
fn primitive(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn string(root: &Value, key: &str, default: &str) -> Result<String, String> {
    match root.get(key) {
        None => Ok(default.into()),
        Some(v) => primitive(v).ok_or_else(|| format!("{key}: expected primitive")),
    }
}

fn boolean(root: &Value, key: &str) -> Result<Option<bool>, String> {
    root.get(key).map(|v| {
        primitive(v).map(|s| s.eq_ignore_ascii_case("true"))
            .ok_or_else(|| format!("{key}: expected primitive"))
    }).transpose()
}

fn integer(root: &Value, key: &str) -> Result<Option<i32>, String> {
    root.get(key).map(|v| {
        if let Some(n) = v.as_i64() {
            return Ok(n as i32);
        }
        if let Some(n) = v.as_u64() {
            return Ok(n as i32);
        }
        v.as_f64().map(|n| (n.trunc() % 4294967296.0) as i64 as i32)
            .ok_or_else(|| format!("{key}: expected number"))
    }).transpose()
}

fn array<'a>(root: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match root.get(key) {
        None => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        _ => Err(format!("{key}: expected array")),
    }
}

// Array entries use JsonElement.getAsString directly. Invalid entries and
// ResourceLocationException escape the managers' per-file catch blocks.
fn entry(mut value: &Value, field: &str) -> Result<String, String> {
    while let Value::Array(values) = value {
        let [only] = values.as_slice() else {
            return Err(format!("{field}: expected one element"));
        };
        value = only;
    }
    primitive(value).ok_or_else(|| format!("{field}: expected primitive entry"))
}

fn canonical(value: &str, field: &str) -> Result<String, String> {
    Identifier::parse(value).map(|id| id.to_string())
        .map_err(|_| format!("{field}: invalid resource location {value:?}"))
}

fn slot_fields(root: &Value) -> Result<(SlotFields, bool, &[Value]), String> {
    let amount = integer(root, "size")?;
    if amount.is_some_and(|n| n < 0) {
        return Err("size: cannot be negative".into());
    }
    let size = match string(root, "operation", "SET")?.as_str() {
        "SET" => amount.map(Size::Set),
        "ADD" => amount.map(Size::Add),
        "REMOVE" => amount.map(Size::Remove),
        op => return Err(format!("operation: invalid value {op:?}")),
    };
    let drop_rule = match string(root, "drop_rule", "")?.as_str() {
        "" => None,
        "DEFAULT" => Some(DropRule::Default),
        "ALWAYS_DROP" => Some(DropRule::AlwaysDrop),
        "ALWAYS_KEEP" => Some(DropRule::AlwaysKeep),
        "DESTROY" => Some(DropRule::Destroy),
        rule => return Err(format!("drop_rule: invalid value {rule:?}")),
    };
    let replace = boolean(root, "replace")?.unwrap_or(false);
    let order = integer(root, "order")?;
    let icon = string(root, "icon", "")?;
    let fields = SlotFields {
        size, order, icon: (!icon.is_empty()).then_some(icon), drop_rule,
        render_toggle: boolean(root, "render_toggle")?,
        add_cosmetic: boolean(root, "add_cosmetic")?,
        use_native_gui: boolean(root, "use_native_gui")?,
    };
    Ok((fields, replace, array(root, "validators")?))
}

/// Conditions run before builder creation. Return Ok(false) for a failed
/// condition and Err for an evaluator failure that must prevent publication.
pub fn decode_slot(
    namespace: &str,
    path: &str,
    bytes: &[u8],
    matches: impl FnOnce(&Value) -> Result<bool, String>,
) -> Result<Decoded<SlotFile>, String> {
    let root = match document(bytes) {
        Ok(root) => root,
        Err(e) => return Ok(Decoded::rejected(e)),
    };
    if namespace != "curios" && path.starts_with('_') {
        return Ok(Decoded::skipped());
    }
    if !root.is_object() {
        return Err("slot: expected object before condition evaluation".into());
    }
    if !matches(&root)? {
        return Ok(Decoded::skipped());
    }
    let mut file = SlotFile {
        namespace: namespace.into(), path: path.into(), replace: false,
        fields: SlotFields::default(), validators: Vec::new(),
    };
    // computeIfAbsent precedes fromJson. A caught field error leaves a new
    // default builder present, or leaves the previous builder unchanged.
    let (mut fields, replace, validators) = match slot_fields(&root) {
        Ok(values) => values,
        Err(e) => return Ok(Decoded { file: Some(file), diagnostics: vec![e] }),
    };
    fields.icon = fields.icon.as_deref().map(|s| canonical(s, "icon")).transpose()?;
    file.fields = fields;
    file.replace = replace;
    for value in validators {
        file.validators.push(canonical(&entry(value, "validators")?, "validators")?);
    }
    Ok(Decoded { file: Some(file), diagnostics: Vec::new() })
}

/// Entity registry lookup receives canonical IDs. Tags bypass lookup and stay
/// separate from direct assignments. Slot IDs remain bare, including unknown
/// slots which merge_entities reports after the definitions become available.
pub fn decode_entities(
    path: &str,
    bytes: &[u8],
    matches: impl FnOnce(&Value) -> Result<bool, String>,
    registered: impl Fn(&str) -> bool,
) -> Result<Decoded<EntityFile>, String> {
    let root = match document(bytes) {
        Ok(root) => root,
        Err(e) => return Ok(Decoded::rejected(e)),
    };
    if path.starts_with('_') {
        return Ok(Decoded::skipped());
    }
    if !root.is_object() {
        return Ok(Decoded::rejected("entity assignment: expected object".into()));
    }
    if !matches(&root)? {
        return Ok(Decoded::skipped());
    }
    let values = match array(&root, "slots") {
        Ok(values) => values,
        Err(e) => return Ok(Decoded::rejected(e)),
    };
    let slots = values.iter().map(|v| entry(v, "slots")).collect::<Result<BTreeSet<_>, _>>()?;
    let values = match array(&root, "entities") {
        Ok(values) => values,
        Err(e) => return Ok(Decoded::rejected(e)),
    };
    let mut entities = BTreeSet::new();
    let mut tags = BTreeSet::new();
    let mut diagnostics = Vec::new();
    for value in values {
        let raw = entry(value, "entities")?;
        if let Some(tag) = raw.strip_prefix('#') {
            tags.insert(canonical(tag, "entities")?);
        } else {
            let id = canonical(&raw, "entities")?;
            if registered(&id) {
                entities.insert(id);
            } else {
                diagnostics.push(format!("unregistered entity type: {raw}"));
            }
        }
    }
    let replace = match boolean(&root, "replace") {
        Ok(value) => value.unwrap_or(false),
        Err(e) => {
            diagnostics.push(e);
            return Ok(Decoded { file: None, diagnostics });
        }
    };
    let file = EntityFile {
        path: path.into(), replace, entities: entities.into_iter().collect(),
        tags: tags.into_iter().collect(), slots: slots.into_iter().collect(),
    };
    Ok(Decoded { file: Some(file), diagnostics })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::slots::merge_slots;

    fn accept(_: &Value) -> Result<bool, String> { Ok(true) }

    #[test]
    fn condition_precedes_validation_and_preserves_external_errors() {
        let bytes = br#"{"neoforge:conditions":[{"type":"neoforge:false"}],"size":-1}"#;
        let skipped = decode_slot("ftb", "stick", bytes, |root| {
            assert_eq!(root["neoforge:conditions"][0]["type"], "neoforge:false");
            Ok(false)
        }).unwrap();
        assert!(skipped.file.is_none() && skipped.diagnostics.is_empty());
        assert!(decode_slot("ftb", "stick", bytes, |_| Err("condition unavailable".into())).is_err());
        assert!(decode_entities("_unused", b"{}", |_| panic!(), |_| panic!()).unwrap().file.is_none());
    }

    #[test]
    fn omitted_explicit_and_invalid_fields_are_distinct() {
        let decode = |bytes: &[u8]| decode_slot("ftb", "stick", bytes, accept).unwrap();
        let empty = decode(b"{}").file.unwrap();
        assert_eq!(empty.fields, SlotFields::default());
        let file = decode(br#"{"operation":"REMOVE","size":0,"replace":"true",
            "order":-4,"drop_rule":"DEFAULT","render_toggle":false,"icon":"slot/stick",
            "validators":["curios:tag","test"],"use_native_gui":true}"#).file.unwrap();
        assert_eq!(file.fields.size, Some(Size::Remove(0)));
        assert_eq!(file.fields.order, Some(-4));
        assert_eq!(file.fields.drop_rule, Some(DropRule::Default));
        assert_eq!(file.fields.render_toggle, Some(false));
        assert_eq!(file.fields.icon.as_deref(), Some("minecraft:slot/stick"));
        assert_eq!(file.validators, ["curios:tag", "minecraft:test"]);
        assert!(file.replace);
        for bad in [r#"{"size":-1}"#, r#"{"size":"2"}"#, r#"{"operation":"set"}"#,
                    r#"{"drop_rule":"keep"}"#, r#"{"order":4,"validators":null}"#] {
            let rejected = decode(bad.as_bytes());
            assert_eq!(rejected.diagnostics.len(), 1);
            assert_eq!(rejected.file.as_ref(), Some(&empty));
        }
        assert_eq!(merge_slots(&[empty], &[], &[]).slots[0].size, 1);
        assert!(decode(b"{").file.is_none());
        assert!(decode_slot("ftb", "stick", br#"{"icon":"Bad ID"}"#, accept).is_err());
    }

    #[test]
    fn entity_registry_checks_only_direct_targets() {
        let decoded = decode_entities("slots", br##"{
            "entities":["player","minecraft:player","#skeletons","missing:mob"],
            "slots":["ring","ring","belt"],"replace":true
        }"##, accept, |id| {
            assert_ne!(id, "minecraft:skeletons");
            id == "minecraft:player"
        }).unwrap();
        let file = decoded.file.unwrap();
        assert_eq!(decoded.diagnostics.len(), 1);
        assert_eq!(file.entities, ["minecraft:player"]);
        assert_eq!(file.tags, ["minecraft:skeletons"]);
        assert_eq!(file.slots, ["belt", "ring"]);
        assert!(file.replace);
        let invalid = decode_entities("slots", br#"{"slots":false}"#, accept, |_| panic!()).unwrap();
        assert!(invalid.file.is_none() && !invalid.diagnostics.is_empty());
        let empty = decode_entities("slots", b"{}", accept, |_| panic!()).unwrap().file.unwrap();
        assert!(empty.entities.is_empty() && empty.slots.is_empty() && !empty.replace);
    }
}
