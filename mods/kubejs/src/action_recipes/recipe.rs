//! build.381 ShapedKubeJSRecipe, ShapelessKubeJSRecipe and SlotFilter.
//! Decode once without a registry, then bind the same document to published keys.
use mod_api::{Identifier, serde_json::Value};
use std::collections::{HashMap, HashSet};

pub(super) const SHAPED: &str = "kubejs:shaped";
pub(super) const SHAPELESS: &str = "kubejs:shapeless";
const ACTIONS: &str = "kubejs:ingredient_actions";

#[derive(Debug, PartialEq)]
pub(super) enum Action<S> {
    Keep,
    Consume,
    Damage(i32),
    Replace(S),
}

struct Holder<K, S> {
    index: i32,
    filter: Option<Vec<K>>,
    action: Action<S>,
}

pub(super) struct Recipe<K, S> {
    // Shaped positions include internal spaces. Shapeless entries stay separate
    // even when several ingredient lists have exactly the same members.
    inputs: Vec<Option<Vec<K>>>,
    width: Option<usize>,
    mirror: bool,
    actions: Vec<Holder<K, S>>,
    pub result: S,
}

fn integer(value: &Value) -> Result<i32, String> {
    value.as_i64().and_then(|n| n.try_into().ok()).ok_or_else(|| "expected signed int".into())
}

fn id(text: &str) -> Result<String, String> {
    let id = if text.contains(':') { text.to_owned() } else { format!("minecraft:{text}") };
    Identifier::parse(&id).map_err(|_| format!("invalid resource id {id}"))?;
    Ok(id)
}

fn stack(value: &Value) -> Result<(), String> {
    let name = id(value["id"].as_str().ok_or("expected ItemStack.id")?)?;
    if name == "minecraft:air" || value.get("count").is_some_and(|n|
        !n.as_u64().is_some_and(|n| (1..=99).contains(&n)))
        || value.get("components").is_some_and(|v| !v.is_object())
    {
        return Err(format!("invalid stack {name}"));
    }
    Ok(())
}

fn ingredient<K>(v: &Value, resolve: &mut impl FnMut(&str) -> Result<Vec<K>, String>)
    -> Result<Vec<K>, String>
{
    let choices = v.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(v));
    if choices.is_empty() { return Err("empty ingredient".into()) }
    let mut keys = Vec::new();
    for choice in choices {
        let name = match choice {
            Value::String(s) => s.as_str(),
            Value::Object(o) if o.len() == 1 && choice["type"] == "kubejs:wildcard" => {
                keys.extend(resolve("*")?);
                continue;
            }
            Value::Object(o) if o.len() == 1 && o.contains_key("tag") => {
                let tag = id(choice["tag"].as_str().ok_or("expected ingredient tag")?)?;
                keys.extend(resolve(&format!("#{tag}"))?);
                continue;
            }
            Value::Object(o) if o.len() == 1 => choice["item"].as_str()
                .filter(|s| !s.starts_with('#')).ok_or("unsupported ingredient type")?,
            _ => return Err(format!("unsupported ingredient {choice}")),
        };
        let key = if let Some(tag) = name.strip_prefix('#') {
            format!("#{}", id(tag)?)
        } else {
            id(name)?
        };
        if key == "minecraft:air" { return Err("air ingredient".into()) }
        keys.extend(resolve(&key)?);
    }
    Ok(keys)
}

// Vanilla ShapedRecipePattern removes the outer blank rows and columns.
fn pattern<K: Clone>(body: &Value, resolve: &mut impl FnMut(&str) -> Result<Vec<K>, String>)
    -> Result<(usize, Vec<Option<Vec<K>>>), String>
{
    let rows = body["pattern"].as_array().ok_or("missing pattern")?;
    if !(1..=3).contains(&rows.len()) { return Err("invalid pattern height".into()) }
    let mut table = HashMap::new();
    for (symbol, entry) in body["key"].as_object().ok_or("missing key")? {
        if symbol.encode_utf16().count() != 1 || symbol == " " {
            return Err("expected one non-space pattern symbol".into());
        }
        table.insert(symbol.encode_utf16().next().unwrap(), ingredient(entry, resolve)?);
    }
    let mut cells = Vec::new();
    let mut width = 0;
    let mut used = HashSet::new();
    for row in rows {
        let text = row.as_str().ok_or("pattern row must be a string")?;
        let size = text.encode_utf16().count();
        if !(1..=3).contains(&size) || width != 0 && size != width {
            return Err("invalid pattern width".into());
        }
        width = size;
        for ch in text.encode_utf16() {
            if ch == 32 {
                cells.push(None);
            } else {
                used.insert(ch);
                cells.push(Some(table.get(&ch).ok_or("undefined pattern key")?.clone()));
            }
        }
    }
    if used.len() != table.len() { return Err("unused pattern key".into()) }
    let area = Area::of(&cells, width).ok_or("empty pattern")?;
    Ok((area.width, area.indices(width).map(|i| cells[i].clone()).collect()))
}

impl<K: Clone + Eq, S> Recipe<K, S> {
    pub fn parse(kind: &str, body: &Value,
                 mut resolve: impl FnMut(&str) -> Result<Vec<K>, String>,
                 mut output: impl FnMut(&Value) -> Result<S, String>) -> Result<Self, String> {
        if body.get("kubejs:modify_result").is_some_and(|v| v != "") {
            return Err("kubejs:modify_result requires its server event".into());
        }
        let (width, inputs, mirror) = match kind {
            SHAPED => {
                let (width, inputs) = pattern(body, &mut resolve)?;
                let mirror = match body.get("kubejs:mirror") {
                    Some(v) => v.as_bool().ok_or("expected boolean mirror")?,
                    None => true,
                };
                (Some(width), inputs, mirror)
            }
            SHAPELESS => {
                let list = body["ingredients"].as_array().ok_or("missing ingredients")?;
                if !(1..=9).contains(&list.len()) { return Err("expected 1..9 ingredients".into()) }
                let mut inputs = Vec::new();
                for v in list { inputs.push(Some(ingredient(v, &mut resolve)?)); }
                (None, inputs, false)
            }
            _ => return Err("unknown crafting kind".into()),
        };
        stack(&body["result"])?;
        let result = output(&body["result"])?;
        let mut actions = Vec::new();
        if let Some(list) = body.get(ACTIONS) {
            for entry in list.as_array().ok_or("expected ingredient action list")? {
                if entry.get("filter").is_some_and(|v| v.as_object().is_none_or(|fields|
                    fields.keys().any(|k| !matches!(k.as_str(), "index" | "item")))) {
                    return Err("invalid slot filter".into());
                }
                let filter = &entry["filter"];
                let index = filter.get("index").map(integer).transpose()?.unwrap_or(-1);
                let filter = match filter.get("item") {
                    None => None,
                    Some(Value::Array(a)) if a.is_empty() => None,
                    Some(v) => Some(ingredient(v, &mut resolve)?),
                };
                let a = &entry["action"];
                let action = match a["type"].as_str() {
                    Some("kubejs:keep") => Action::Keep,
                    Some("kubejs:consume") => Action::Consume,
                    Some("kubejs:damage") => Action::Damage(integer(&a["damage"])?),
                    Some("kubejs:replace") => {
                        stack(&a["item"])?;
                        Action::Replace(output(&a["item"])?)
                    }
                    Some("kubejs:custom") => return Err("custom ingredient action requires its server event".into()),
                    _ => return Err(format!("unsupported ingredient action {}", a["type"])),
                };
                actions.push(Holder { index, filter, action });
            }
        }
        Ok(Self { width, inputs, mirror, actions, result })
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.inputs.iter().flatten().flatten()
    }

    pub fn matches(&self, cells: &[Option<K>], stride: usize) -> bool {
        if !(1..=3).contains(&stride) || cells.len() > stride * 3 || cells.len() % stride != 0 {
            return false;
        }
        if let Some(width) = self.width {
            let Some(area) = Area::of(cells, stride) else { return false };
            if area.width != width || width * area.height != self.inputs.len() { return false }
            let fits = |flip: bool| area.indices(stride).enumerate().all(|(i, at)| {
                let slot = if flip { i / width * width + width - 1 - i % width } else { i };
                match (&self.inputs[slot], &cells[at]) {
                    (None, None) => true,
                    (Some(choices), Some(key)) => choices.contains(key),
                    _ => false,
                }
            });
            fits(false) || self.mirror && fits(true)
        } else {
            if cells.iter().flatten().count() != self.inputs.len() { return false }
            // An overlapping tag may need to give a cell back to a narrower
            // ingredient. A greedy first match cannot decide shapeless recipes.
            let mut owners = [None; 9];
            (0..self.inputs.len()).all(|i| self.assign(i, cells, &mut owners, &mut [false; 9]))
        }
    }

    fn assign(&self, i: usize, cells: &[Option<K>], owners: &mut [Option<usize>; 9],
              visited: &mut [bool; 9]) -> bool {
        for (at, cell) in cells.iter().enumerate() {
            let Some(key) = cell else { continue };
            if visited[at] || !self.inputs[i].as_ref().unwrap().contains(key) { continue }
            visited[at] = true;
            if owners[at].is_none_or(|other| self.assign(other, cells, owners, visited)) {
                owners[at] = Some(i);
                return true;
            }
        }
        false
    }

    fn action(&self, index: usize, key: &K) -> Option<&Action<S>> {
        self.actions.iter().find(|h| (h.index == -1 || h.index == index as i32)
            && h.filter.as_ref().is_none_or(|keys| keys.contains(key))).map(|h| &h.action)
    }

    /// The original CraftingInput trims blank borders. Its row-major index
    /// still includes internal gaps; Horizon wants the untrimmed output slots.
    pub fn returns(&self, cells: &[Option<K>], stride: usize,
                   mut durability: impl FnMut(usize) -> (u32, u32)) -> Option<Vec<Return<'_, S>>> {
        let area = Area::of(cells, stride)?;
        let mut result = Vec::with_capacity(cells.len());
        result.resize_with(cells.len(), || Return::Empty);
        let mut changed = false;
        for (index, slot) in area.indices(stride).enumerate() {
            let Some(key) = &cells[slot] else { continue };
            let Some(action) = self.action(index, key) else {
                result[slot] = Return::Default;
                continue;
            };
            changed = true;
            result[slot] = match action {
                Action::Consume => Return::Empty,
                Action::Keep => Return::KeepOne,
                Action::Replace(item) => Return::Replace(item),
                Action::Damage(delta) => {
                    let (old, limit) = durability(slot);
                    let next = (old as i32).wrapping_add(*delta).max(0) as u32;
                    if next < limit { Return::Damaged(next) } else { Return::Empty }
                }
            };
        }
        changed.then_some(result)
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Return<'a, S> {
    Default,
    Empty,
    KeepOne,
    Damaged(u32),
    Replace(&'a S),
}

struct Area {
    start: usize,
    width: usize,
    height: usize,
}

impl Area {
    pub fn of<T>(cells: &[Option<T>], stride: usize) -> Option<Self> {
        let mut occupied = cells.iter().enumerate().filter_map(|(i, v)| v.as_ref().map(|_| i));
        let first = occupied.next()?;
        let (mut left, mut right, mut bottom) = (first % stride, first % stride, first / stride);
        for i in occupied {
            left = left.min(i % stride);
            right = right.max(i % stride);
            bottom = i / stride;
        }
        let top = first / stride;
        Some(Self { start: top * stride + left, width: right - left + 1, height: bottom - top + 1 })
    }

    pub fn indices(&self, stride: usize) -> impl Iterator<Item = usize> + '_ {
        (0..self.height * self.width).map(move |i| self.start + i / self.width * stride + i % self.width)
    }
}
