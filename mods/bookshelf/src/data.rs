//! Load conditions, ingredient predicates, and data/command helpers for `bookshelf`.

use std::collections::{BTreeMap, BTreeSet};

use swan_api::toml_config::TomlDoc;

pub const DEFAULT_BOOKSHELF_CONFIG_TOML: &str = r#"[General Settings]
EnableDebugCommands = false
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookshelfConfig {
    pub enable_debug_commands: bool,
    pub loaded_mods: BTreeSet<String>,
    pub platform_name: String,
    pub known_blocks: BTreeSet<String>,
    pub known_items: BTreeSet<String>,
    pub known_entities: BTreeSet<String>,
    pub known_block_entities: BTreeSet<String>,
}

impl Default for BookshelfConfig {
    fn default() -> Self {
        Self::from_toml_str(DEFAULT_BOOKSHELF_CONFIG_TOML)
    }
}

impl BookshelfConfig {
    pub fn from_toml_doc(doc: &TomlDoc) -> Self {
        Self {
            enable_debug_commands: doc
                .get_bool("General Settings", "EnableDebugCommands", false),
            loaded_mods: BTreeSet::new(),
            platform_name: "horizon".to_owned(),
            known_blocks: BTreeSet::new(),
            known_items: BTreeSet::new(),
            known_entities: BTreeSet::new(),
            known_block_entities: BTreeSet::new(),
        }
    }

    pub fn from_toml_str(toml_text: &str) -> Self {
        Self::from_toml_doc(&TomlDoc::parse(toml_text))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadCondition {
    And(Vec<LoadCondition>),
    Or(Vec<LoadCondition>),
    Not(Vec<LoadCondition>),
    OnPlatform(String),
    ModLoaded(Vec<String>),
    BlockExists(Vec<String>),
    ItemExists(Vec<String>),
    EntityExists(Vec<String>),
    BlockEntityExists(Vec<String>),
}

impl LoadCondition {
    pub fn allow_loading(&self, env: &BookshelfConfig) -> bool {
        match self {
            Self::And(conditions) => conditions.iter().all(|c| c.allow_loading(env)),
            Self::Or(conditions) => conditions.iter().any(|c| c.allow_loading(env)),
            Self::Not(conditions) => !conditions.iter().any(|c| c.allow_loading(env)),
            Self::OnPlatform(platform) => env.platform_name.eq_ignore_ascii_case(platform),
            Self::ModLoaded(mods) => mods.iter().all(|m| env.loaded_mods.contains(m)),
            Self::BlockExists(ids) => ids.iter().all(|id| env.known_blocks.contains(id)),
            Self::ItemExists(ids) => ids.iter().all(|id| env.known_items.contains(id)),
            Self::EntityExists(ids) => ids.iter().all(|id| env.known_entities.contains(id)),
            Self::BlockEntityExists(ids) => ids.iter().all(|id| env.known_block_entities.contains(id)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackSample {
    pub item_id: String,
    pub display_name: String,
    pub is_empty: bool,
    pub tags: BTreeSet<String>,
}

impl StackSample {
    pub fn namespace(&self) -> Option<&str> {
        self.item_id.split_once(':').map(|(ns, _)| ns)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngredientSpec {
    False,
    All(Vec<IngredientSpec>),
    Either(Vec<IngredientSpec>),
    ModId(Vec<String>),
    BlockTag(Vec<String>),
}

impl IngredientSpec {
    pub fn test_stack(
        &self,
        stack: &StackSample,
        block_tags: &BTreeMap<String, Vec<String>>,
    ) -> bool {
        if stack.is_empty {
            return false;
        }
        match self {
            Self::False => false,
            Self::All(items) => items.iter().all(|i| i.test_stack(stack, block_tags)),
            Self::Either(items) => items.iter().any(|i| i.test_stack(stack, block_tags)),
            Self::ModId(mods) => stack
                .namespace()
                .is_some_and(|ns| mods.iter().any(|m| m == ns)),
            Self::BlockTag(tags) => tags.iter().any(|tag| {
                block_tags
                    .get(tag)
                    .is_some_and(|blocks| blocks.iter().any(|b| b == &stack.item_id))
            }),
        }
    }
}

pub fn matches_namespace_predicate(stack: &StackSample, expected_namespace: &str) -> bool {
    !stack.is_empty && stack.namespace() == Some(expected_namespace)
}

pub fn map_block_tag_to_items(
    block_ids: &[String],
    item_to_block: &BTreeMap<String, String>,
) -> Vec<String> {
    let block_set: BTreeSet<&str> = block_ids.iter().map(String::as_str).collect();
    let mut out: Vec<String> = item_to_block
        .iter()
        .filter_map(|(item_id, block_id)| {
            if block_set.contains(block_id.as_str()) {
                Some(item_id.clone())
            } else {
                None
            }
        })
        .collect();
    out.sort();
    out
}

pub fn format_hand_summary(mode: &str, stack: Option<&StackSample>) -> Result<String, &'static str> {
    let Some(sample) = stack else {
        return Err("commands.bookshelf.hand.error.not_air");
    };
    if sample.is_empty {
        return Err("commands.bookshelf.hand.error.not_air");
    }
    match mode {
        "id" => Ok(sample.item_id.clone()),
        "string" => Ok(format!("{} [{}]", sample.display_name, sample.item_id)),
        "tags" => {
            let mut tags: Vec<&str> = sample.tags.iter().map(String::as_str).collect();
            tags.sort_unstable();
            Ok(tags.join("\n"))
        }
        "ingredient" | "stack_json" | "stack_nbt" | "components" => {
            Ok(format!("{mode}:{}", sample.item_id))
        }
        _ => Err("commands.bookshelf.hand.error.internal"),
    }
}

pub fn filter_structures_at_pos(
    structures: &[(String, (i32, i32, i32), (i32, i32, i32))],
    pos: (i32, i32, i32),
) -> Vec<String> {
    let mut found: Vec<String> = structures
        .iter()
        .filter_map(|(id, min_b, max_b)| {
            let inside = pos.0 >= min_b.0
                && pos.0 <= max_b.0
                && pos.1 >= min_b.1
                && pos.1 <= max_b.1
                && pos.2 >= min_b.2
                && pos.2 <= max_b.2;
            if inside { Some(id.clone()) } else { None }
        })
        .collect();
    found.sort();
    found.dedup();
    found
}