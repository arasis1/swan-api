use super::{
    Cursor, Error, InputReplacement, OutputReplacement, Recipe,
    event::{Arrays, Call},
    filter::{Candidate, Filter, Provider, State},
};
use mod_api::serde_json::{self, Value};
use std::collections::{HashMap, HashSet};

/// Keep the operation order and the two original KubeJS collections distinct.
/// A removal refers only to keys in originalRecipes, even if an addition reuses a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Remove { line: usize, original_ids: Vec<String>, metadata: Option<Value> },
    ReplaceInput(InputReplacement),
    ReplaceOutput(OutputReplacement),
    /// Resolve at publication against current tags and winning original recipes.
    RenameInput { line: usize, input: String, suffix: String },
    /// Resolve at publication against surviving original recipes in script order.
    /// One object or an ordered array of objects sharing a single selection.
    Merge { line: usize, filter: Value, patch: Value },
    Add(Recipe),
    Guarded(super::GuardedRecipe),
    /// An automatic ID base. Resolve takeId against the condition-approved
    /// overlay, including recipes that the current script is about to remove.
    PendingJson { base: String, json: String, line: usize },
}

/// The caller supplies the surviving originals at this script's position in pack order.
/// Nothing is published unless every statement, selector and candidate succeeds.
pub fn compile_with_originals(
    source: &str,
    originals: &[Candidate<'_>],
    provider: &impl Provider,
) -> Result<Vec<Edit>, Error> {
    resolve(&mut Cursor::new(source), originals, provider, None, |line, _| Err(Error::missing_console(line)), None)
}

pub(super) fn resolve(
    cursor: &mut Cursor<'_>,
    originals: &[Candidate<'_>],
    provider: &impl Provider,
    schemas: Option<&dyn super::SchemaProvider>,
    mut info: impl FnMut(usize, &str) -> Result<(), Error>,
    mut ids: Option<&mut super::ids::Allocation<'_>>,
) -> Result<Vec<Edit>, Error> {
    let calls = cursor.calls_with_schemas(true, schemas)?;
    let mut removed = HashSet::new();
    let mut index = None;
    let mut edits = Vec::with_capacity(calls.len());
    for call in calls {
        match call {
            Call::Info { line, message } => info(line, &message)?,
            Call::Add(recipe) => edits.push(Edit::Add(recipe)),
            Call::ReplaceInput(replacement) => edits.push(Edit::ReplaceInput(replacement)),
            Call::ReplaceOutput(replacement) => {
                if let Some(scope) = ids.as_deref_mut() { scope.outputs_edited = true; }
                edits.push(Edit::ReplaceOutput(replacement));
            }
            Call::Rename { line, filter, suffix } => {
                let error = |message: String| Error { line, message };
                let text = filter.as_object().filter(|m| m.len() == 1)
                    .and_then(|m| m.get("input")).and_then(Value::as_str)
                    .ok_or_else(|| error("findRecipes requires a single literal input".into()))?;
                let input = match text.strip_prefix('#') {
                    Some(tag) => format!("#{}", super::filter::resource(tag).map_err(error)?),
                    None => super::filter::resource(text).map_err(error)?,
                };
                if text.trim_start_matches('#').starts_with('/') || !super::event::resource_id(&format!("a:b{suffix}")) {
                    return Err(error("unsupported findRecipes input pattern or recipe ID suffix".into()));
                }
                edits.push(Edit::RenameInput { line, input, suffix });
            }
            Call::Merge { line, filter, mut patches } => {
                let error = |message: String| Error { line, message };
                Filter::parse(&filter, provider).map_err(error)?;
                for patch in &patches {
                    let Some(object) = patch.as_object() else {
                        return Err(error("forEachRecipe merge patch must be a JSON object".into()));
                    };
                    if object.contains_key("type") {
                        return Err(error("forEachRecipe merge cannot replace recipe type".into()));
                    }
                }
                patches.retain(|p| !p.as_object().unwrap().is_empty());
                let patch = match patches.len() {
                    0 => continue,
                    1 => patches.pop().unwrap(),
                    _ => Value::Array(patches),
                };
                if let Some(scope) = ids.as_deref_mut() { scope.outputs_edited = true; }
                edits.push(Edit::Merge { line, filter, patch });
            }
            Call::Guarded(guard) => edits.push(Edit::Guarded(guard)),
            Call::AutoCrafting { line, serializer, json } => {
                let ids = ids.as_deref_mut().ok_or_else(|| Error { line, message: "missing reload ID scope".into() })?;
                edits.push(ids.crafting(serializer, json, line).map_err(|message| Error { line, message })?);
            }
            Call::AutoJson { line, serializer, json } => {
                let error = |message: String| Error { line, message: format!("unverified custom recipe ID schema for {serializer}: {message}") };
                let schemas = schemas.ok_or_else(|| error("missing provider".into()))?;
                let ids = ids.as_deref_mut().ok_or_else(|| Error { line, message: "missing reload ID scope".into() })?;
                edits.push(ids.custom(schemas, &serializer, json, line).map_err(error)?);
            }
            Call::Schema(call) => {
                let schemas = schemas.ok_or_else(|| call.no_provider())?;
                edits.push(call.resolve(schemas, ids.as_deref_mut())?);
            }
            Call::Remove { line, value } => {
                let error = |message| Error { line, message };
                // The live overlay owns the current output, including edits from earlier scripts.
                if value.get("output").is_some() && ids.as_ref().is_some_and(|s| s.outputs_edited) {
                    edits.push(Edit::Remove { line, original_ids: Vec::new(), metadata: Some(value) });
                    continue;
                }
                // Nested tests and regexes see getOrCreateId at the point of
                // the call. Do not fold them into the original-ID lookup set.
                let deferred = schemas.is_some() && (value.get("id").and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with('/'))
                    || ["mod", "not", "or", "group"].iter().any(|key| value.get(*key).is_some()));
                if let Some(schemas) = schemas.filter(|_| !deferred) {
                    schemas.check_removal(&value).map_err(error)?;
                }
                let filter = Filter::parse(&value, provider).map_err(error)?;
                let mut original_ids = Vec::new();
                if index.is_none() {
                    let mut by_id = HashMap::new();
                    for r in originals {
                        if matches!(r.state, State::Original | State::Unresolved)
                            && by_id.insert(r.original_id, r).is_some()
                        {
                            return Err(error(format!("ambiguous original recipe {}", r.original_id)));
                        }
                    }
                    index = Some(by_id);
                }
                // Do not consult unrelated load conditions for a direct ID.
                let candidates = if let (Some(key), Some(by_id)) = (filter.original_key(), &index) {
                    by_id.get(key).copied().map_or(&[][..], std::slice::from_ref)
                } else {
                    originals
                };
                for candidate in candidates {
                    if !removed.contains(candidate.original_id)
                        && filter.matches(candidate, provider).map_err(error)?
                    {
                        removed.insert(candidate.original_id);
                        original_ids.push(candidate.original_id.to_owned());
                    }
                }
                edits.push(Edit::Remove { line, original_ids, metadata: deferred.then_some(value) });
            }
        }
    }
    Ok(edits)
}

impl Cursor<'_> {
    pub(super) fn filter_value(&mut self, arrays: &Arrays) -> Result<(Value, usize), Error> {
        let mut json = String::new();
        self.literal_value(&mut json, 0, super::literal::Mode::Filter(arrays))?;
        let value = serde_json::from_str(&json)
            .map_err(|e| self.error(format!("invalid static recipe selector: {e}")))?;
        Ok((value, json.len()))
    }

    /// Keep escaped slashes intact for RegExpKJS semantics. The filter checks the
    /// supported pattern forms; flags and arbitrary expressions cannot be dropped.
    pub(super) fn filter_regex(&mut self) -> Result<String, Error> {
        let start = self.pos;
        self.expect("/")?;
        let mut escaped = false;
        for c in self.source[self.pos..].chars() {
            if matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                break;
            }
            self.pos += c.len_utf8();
            if c == '/' && !escaped {
                if self.remaining().starts_with(|c: char| c.is_ascii_alphabetic()) {
                    return Err(self.error("unsupported recipe filter regex flags"));
                }
                return Ok(self.source[start..self.pos].to_owned());
            }
            escaped = c == '\\' && !escaped;
        }
        Err(self.error("unterminated recipe filter regex"))
    }
}
