//! Core utility types ported from `com.almostreliable.morejs.util` and `IntRange`.

use std::collections::HashSet;

/// Inclusive integer range (`min..=max`), mirroring MoreJS's `IntRange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntRange {
    pub min: i32,
    pub max: i32,
}

impl IntRange {
    pub const fn new(min: i32, max: i32) -> Self {
        if min <= max {
            Self { min, max }
        } else {
            Self { min: max, max: min }
        }
    }

    pub const fn exact(value: i32) -> Self {
        Self {
            min: value,
            max: value,
        }
    }

    pub const fn all() -> Self {
        Self {
            min: i32::MIN,
            max: i32::MAX,
        }
    }

    pub const fn contains(&self, value: i32) -> bool {
        value >= self.min && value <= self.max
    }

    pub const fn clamp(&self, value: i32) -> i32 {
        if value < self.min {
            self.min
        } else if value > self.max {
            self.max
        } else {
            value
        }
    }

    /// Deterministic sample in `[min, max]` from an arbitrary seed.
    pub const fn sample(&self, seed: u64) -> i32 {
        if self.min == self.max {
            return self.min;
        }
        let span = (self.max as i64 - self.min as i64) as u64 + 1;
        let offset = (seed % span) as i64;
        (self.min as i64 + offset) as i32
    }
}

impl Default for IntRange {
    fn default() -> Self {
        Self::exact(1)
    }
}

/// Resource identifier or `#tag` selector, mirroring `com.almostreliable.morejs.util.ResourceOrTag`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceOrTag {
    Resource(String),
    Tag(String),
}

impl ResourceOrTag {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Some(tag) = trimmed.strip_prefix('#') {
            Self::Tag(normalize_id(tag))
        } else {
            Self::Resource(normalize_id(trimmed))
        }
    }

    pub fn is_tag(&self) -> bool {
        matches!(self, Self::Tag(_))
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Resource(id) | Self::Tag(id) => id,
        }
    }

    /// Matches a normalized resource ID against this selector, consulting `tag_members`
    /// when this selector is a tag.
    pub fn matches(&self, candidate: &str, tag_members: Option<&HashSet<String>>) -> bool {
        let norm = normalize_id(candidate);
        match self {
            Self::Resource(id) => id == &norm,
            Self::Tag(_) => tag_members.is_some_and(|members| members.contains(&norm)),
        }
    }
}

/// Flexible item / resource matcher supporting exact IDs, `#tag`, `@modid`, or `*`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ItemPredicate {
    Any,
    Exact(String),
    Tag(String),
    Mod(String),
}

impl ItemPredicate {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "*" {
            Self::Any
        } else if let Some(tag) = trimmed.strip_prefix('#') {
            Self::Tag(normalize_id(tag))
        } else if let Some(namespace) = trimmed.strip_prefix('@') {
            Self::Mod(namespace.trim().to_ascii_lowercase())
        } else {
            Self::Exact(normalize_id(trimmed))
        }
    }

    pub fn matches<F>(&self, item_id: &str, mut tag_lookup: F) -> bool
    where
        F: FnMut(&str, &str) -> bool,
    {
        let norm = normalize_id(item_id);
        match self {
            Self::Any => true,
            Self::Exact(id) => id == &norm,
            Self::Tag(tag) => tag_lookup(tag, &norm),
            Self::Mod(namespace) => norm
                .split_once(':')
                .is_some_and(|(ns, _)| ns == namespace.as_str()),
        }
    }
}

/// Weighted entry inside a [`WeightedList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeightedEntry<T> {
    pub weight: u32,
    pub value: T,
}

/// Weighted selection list, mirroring `com.almostreliable.morejs.util.WeightedList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeightedList<T> {
    entries: Vec<WeightedEntry<T>>,
    total_weight: u64,
}

impl<T> Default for WeightedList<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            total_weight: 0,
        }
    }
}

impl<T> WeightedList<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, weight: u32, value: T) {
        if weight == 0 {
            return;
        }
        self.total_weight += u64::from(weight);
        self.entries.push(WeightedEntry { weight, value });
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn total_weight(&self) -> u64 {
        self.total_weight
    }

    pub fn entries(&self) -> &[WeightedEntry<T>] {
        &self.entries
    }

    /// Deterministically pick an entry using `seed`.
    pub fn pick(&self, seed: u64) -> Option<&T> {
        if self.total_weight == 0 {
            return None;
        }
        let mut cursor = seed % self.total_weight;
        for entry in &self.entries {
            let w = u64::from(entry.weight);
            if cursor < w {
                return Some(&entry.value);
            }
            cursor -= w;
        }
        self.entries.last().map(|e| &e.value)
    }
}

/// Normalizes a Minecraft-style identifier (`foo` -> `minecraft:foo`).
pub fn normalize_id(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.contains(':') {
        trimmed
    } else {
        format!("minecraft:{trimmed}")
    }
}
