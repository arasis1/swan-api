//! KubeJS 2101.7.2-build.381 RecipeFilter.wrap and RecipesKubeEvent.forEachRecipe.
//! The caller resolves JS values and supplies the original-recipe view for this event.
//! No mutation, file overlay or inference of component roles from arbitrary JSON.
use mod_api::serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// ConditionalOps succeeded and the schema or its fallback accepted the recipe.
    Original,
    Added,
    Removed,
    ConditionsFailed,
    Skipped,
    /// The caller cannot establish provenance, load conditions or decoder acceptance.
    Unresolved,
}

pub struct Candidate<'a> {
    pub state: State,
    /// originalRecipes map key, retained even when a script changes the ID.
    pub original_id: &'a str,
    pub id: &'a str,
    /// Resolved KubeRecipe.type.serializerKey, not the Horizon recipe kind.
    pub serializer: &'a str,
    pub json: &'a Value,
}

/// Bind the whole selector before scanning candidates, including all alternatives.
/// Missing registry entries and unsupported component semantics must return Err.
pub trait Provider {
    type Selector;
    fn bind(&self, role: Role, value: &Value) -> Result<Self::Selector, String>;
    fn matches(
        &self,
        recipe: &Candidate<'_>,
        role: Role,
        selector: &Self::Selector,
    ) -> Result<bool, String>;
}

/// Metadata-only callers can use &() without silently dropping a role test.
impl Provider for () {
    type Selector = std::convert::Infallible;

    fn bind(&self, _: Role, _: &Value) -> Result<Self::Selector, String> {
        Err("a recipe component provider is required".into())
    }

    fn matches(&self, _: &Candidate<'_>, _: Role, selector: &Self::Selector) -> Result<bool, String> {
        match *selector {}
    }
}

pub struct Filter<M>(Test<M>);

enum Test<M> {
    Constant(bool),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    Id(String),
    Pattern(IdPattern),
    Serializer(String),
    Group(String),
    Namespace(String),
    Component(Role, M),
}

pub(crate) fn resource(text: &str) -> Result<String, String> {
    let id = match text.split_once(':') {
        None => format!("minecraft:{text}"),
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => text.to_owned(),
    };
    if super::event::resource_id(&id) {
        Ok(id)
    } else {
        Err(format!("invalid recipe filter resource location {text:?}"))
    }
}

// RegExpKJS + RegexIDFilter use Pattern.find(). Support the pack's literal
// prefix/search, one .* gap and literal suffix alternatives. Reject other syntax.
pub(super) struct IdPattern {
    anchored: bool,
    end: bool,
    head: String,
    tails: Vec<String>,
}

impl IdPattern {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let unsupported = || format!("unsupported KubeJS recipe ID regex {text:?}");
        let body = text.strip_prefix('/').and_then(|s| s.strip_suffix('/'))
            .ok_or_else(unsupported)?;
        if body.ends_with('\\') || body.replace("\\/", "").contains('/') {
            return Err(unsupported());
        }
        let anchored = body.starts_with('^');
        let body = body.strip_prefix('^').unwrap_or(body);
        let literal = |s: &str| {
            let mut literal = String::new();
            let mut chars = s.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '\\' => literal.push(chars.next().filter(|c| "/[]".contains(*c)).ok_or_else(unsupported)?),
                    c if c.is_ascii_alphanumeric() || "_-:=".contains(c) => literal.push(c),
                    _ => return Err(unsupported()),
                }
            }
            Ok(literal)
        };
        let end = body.ends_with('$');
        let body = body.strip_suffix('$').unwrap_or(body);
        let (head, tail) = match body.split_once(".*") {
            Some(parts) => parts,
            None if end && !anchored => ("", body),
            None => (body, ""),
        };
        let tails = if let Some(group) = tail.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            group.split('|').map(literal).collect::<Result<Vec<_>, _>>()?
        } else {
            vec![literal(tail)?]
        };
        if end && anchored && !body.contains(".*") {
            return Err(unsupported());
        }
        Ok(Self { anchored, end, head: literal(head)?, tails })
    }

    pub(super) fn matches(&self, id: &str) -> bool {
        let rest = if self.anchored {
            id.strip_prefix(&self.head)
        } else {
            id.split_once(&self.head).map(|(_, rest)| rest)
        };
        rest.is_some_and(|s| self.tails.iter().any(|tail| {
            if self.end { s.ends_with(tail) } else { s.contains(tail) }
        }))
    }
}

impl<M> Filter<M> {
    /// RecipesKubeEvent.forEachRecipe looks this up directly in originalRecipes.
    pub(super) fn original_key(&self) -> Option<&str> {
        match &self.0 {
            Test::Id(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn any_component(&self, predicate: impl Fn(Role, &M) -> bool) -> bool {
        self.0.any_component(&predicate)
    }

    pub fn parse(value: &Value, provider: &impl Provider<Selector = M>) -> Result<Self, String> {
        Test::wrap(value, provider).map(Self)
    }

    pub fn matches(
        &self,
        recipe: &Candidate<'_>,
        provider: &impl Provider<Selector = M>,
    ) -> Result<bool, String> {
        match recipe.state {
            State::Added | State::Removed | State::ConditionsFailed | State::Skipped => return Ok(false),
            _ => {}
        }
        let Some((_, path)) = recipe.original_id.split_once(':') else {
            return Err(format!("unqualified original recipe ID {}", recipe.original_id));
        };
        if path.starts_with('_') || recipe.json.get("type").is_none() {
            return Ok(false);
        }
        if recipe.state == State::Unresolved {
            return Err(format!("{}: unresolved original recipe or conditions", recipe.original_id));
        }
        if ![recipe.original_id, recipe.id, recipe.serializer]
            .into_iter().all(super::event::resource_id)
        {
            return Err(format!("{}: expected qualified recipe and serializer IDs", recipe.original_id));
        }
        // ID-only lookups use the original map. Nested tests see getOrCreateId().
        match &self.0 {
            Test::Id(id) => Ok(id == recipe.original_id),
            Test::Any(list) if list.iter().all(|p| matches!(p, Test::Id(_))) => {
                Ok(list.iter().any(|p| matches!(p, Test::Id(id) if id == recipe.original_id)))
            }
            test => test.test(recipe, provider),
        }
    }
}

impl<M> Test<M> {
    fn id(text: &str) -> Result<Self, String> {
        if text.starts_with('/') && text.len() >= 3 {
            IdPattern::parse(text).map(Self::Pattern)
        } else {
            resource(text).map(Self::Id)
        }
    }

    fn wrap(value: &Value, provider: &impl Provider<Selector = M>) -> Result<Self, String> {
        let map = match value {
            Value::Null => return Ok(Self::Constant(true)),
            Value::String(s) => return match s.as_str() {
                "*" => Ok(Self::Constant(true)),
                "-" => Ok(Self::Constant(false)),
                _ => Self::id(s),
            },
            Value::Array(list) if list.len() != 1 => {
                let mut any = Vec::new();
                for item in list {
                    match Self::wrap(item, provider)? {
                        Self::Constant(true) => return Ok(Self::Constant(true)),
                        Self::Constant(false) => {}
                        test => any.push(test),
                    }
                }
                return Ok(match any.len() {
                    0 => Self::Constant(false),
                    1 => any.pop().unwrap(),
                    _ => Self::Any(any),
                });
            }
            // RecipeFilter.wrap uses optionalMapOf(list.getFirst()) for one entry.
            Value::Array(list) => match list[0].as_object() {
                Some(map) => map,
                None => return Ok(Self::Constant(true)),
            },
            Value::Object(map) => map,
            _ => return Err(format!("unsupported KubeJS filter value {value}")),
        };
        if map.is_empty() {
            return Ok(Self::Constant(true));
        }
        const KEYS: [&str; 8] = ["or", "not", "id", "type", "group", "mod", "input", "output"];
        if let Some(key) = map.keys().find(|k| !KEYS.contains(&k.as_str())) {
            return Err(format!("unsupported RecipeFilterParseEvent key {key:?}"));
        }
        let mut all = Vec::new();
        for key in KEYS {
            let Some(v) = map.get(key).filter(|v| !v.is_null()) else { continue };
            let text = || v.as_str().ok_or_else(|| format!("unsupported {key} selector {v}"));
            all.push(match key {
                "or" => Self::wrap(v, provider)?,
                "not" => Self::Not(Box::new(Self::wrap(v, provider)?)),
                "id" => Self::id(text()?)?,
                "type" => Self::Serializer(resource(text()?)?),
                "group" => Self::Group(text()?.into()),
                "mod" => Self::Namespace(text()?.into()),
                "input" | "output" => {
                    let role = if key == "input" { Role::Input } else { Role::Output };
                    Self::Component(role, provider.bind(role, v).map_err(|e| format!("{key}: {e}"))?)
                }
                _ => unreachable!(),
            });
        }
        match all.len() {
            0 => Err("no usable KubeJS recipe filter fields".into()),
            1 => Ok(all.pop().unwrap()),
            _ => Ok(Self::All(all)),
        }
    }

    fn test(&self, r: &Candidate<'_>, provider: &impl Provider<Selector = M>) -> Result<bool, String> {
        Ok(match self {
            Self::Constant(value) => *value,
            Self::All(list) | Self::Any(list) => {
                let all = matches!(self, Self::All(_));
                for part in list {
                    if part.test(r, provider)? != all {
                        return Ok(!all);
                    }
                }
                all
            }
            Self::Not(part) => !part.test(r, provider)?,
            Self::Id(id) => id == r.id,
            Self::Pattern(pattern) => pattern.matches(r.id),
            Self::Serializer(id) => id == r.serializer,
            Self::Namespace(ns) => r.id.split_once(':').is_some_and(|(name, _)| name == ns),
            Self::Group(group) => match r.json.get("group") {
                Some(Value::String(s)) => group == s,
                Some(v @ (Value::Number(_) | Value::Bool(_))) => group == &v.to_string(),
                _ => group.is_empty(),
            },
            Self::Component(role, selector) => provider.matches(r, *role, selector)
                .map_err(|e| format!("{} {role:?}: {e}", r.id))?,
        })
    }

    fn any_component(&self, predicate: &impl Fn(Role, &M) -> bool) -> bool {
        match self {
            Self::All(list) | Self::Any(list) => list.iter().any(|part| part.any_component(predicate)),
            Self::Not(part) => part.any_component(predicate),
            Self::Component(role, selector) => predicate(*role, selector),
            Self::Constant(_)
            | Self::Id(_)
            | Self::Pattern(_)
            | Self::Serializer(_)
            | Self::Group(_)
            | Self::Namespace(_) => false,
        }
    }
}
