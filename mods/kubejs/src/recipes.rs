//! Static ServerEvents.recipes source compiled directly to ordered recipe data.
//! Do not evaluate unknown code or return a prefix of a rejected script.
#[path = "recipes/lex.rs"]
mod lex;
#[path = "recipes/startup_fluids.rs"]
pub mod startup_fluids;
pub(crate) mod startup_blocks;
pub(crate) mod startup_items;
#[path = "recipes/arrays.rs"]
mod arrays;
#[path = "recipes/globals.rs"]
mod globals;
mod startup_lists;
mod lookup;
mod ingredient_ids;
pub use globals::Globals;
#[path = "recipes/function_decls.rs"]
mod function_decls;
#[path = "recipes/listeners.rs"]
pub mod listeners;
pub mod calls;
pub mod callback;
#[path = "recipes/item_tags.rs"]
pub mod item_tags;
pub mod viewer_entries;
#[path = "recipes/locals.rs"]
mod locals;
#[path = "recipes/literal.rs"]
mod literal;
#[path = "recipes/event.rs"]
mod event;
#[path = "recipes/crafting.rs"]
mod crafting;
pub(crate) use crafting::vanilla_slots;
#[path = "recipes/stacks.rs"]
mod stacks;
pub use stacks::{component_assignments, component_tag_assignments};
mod cooking;
#[path = "recipes/filter.rs"]
pub mod filter;
#[path = "recipes/replacement.rs"]
pub(crate) mod replacement;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputReplacement {
    pub kind: Option<String>,
    pub id: Option<String>,
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputReplacement {
    pub kind: Option<String>,
    pub id: Option<String>,
    pub from: String,
    pub to: String,
}

#[path = "recipes/remove.rs"]
mod remove;
pub use remove::{Edit, compile_with_originals};
#[path = "recipes/schema.rs"]
mod schema;
#[path = "recipes/ids.rs"]
mod ids;
pub use ids::{CreateId, ProviderIdCounters, ServerRecipeIds};
pub(crate) use ids::available_id;
pub use schema::{BuilderStep, SchemaCall, SchemaProvider, compile_with_schemas, compile_with_console};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipe {
    pub id: String,
    pub serializer: String,
    pub json: String,
    pub line: usize,
}

/// A late test against the current reload, after its item tag edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardedRecipe {
    pub recipe: Recipe,
    pub key: String,
    pub is_tag: bool,
    pub warning: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: usize,
    pub message: String,
}

struct Cursor<'a> {
    source: &'a str,
    pos: usize,
    binding: Option<arrays::Bindings>,
    item_ids: Option<&'a [String]>,
    globals: std::sync::Arc<arrays::Bindings>,
    copied_bytes: usize,
    // Only descendants sharing the same immutable function environment may
    // reuse evaluated loop results. No entries survive a script evaluation.
    pure_cache: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<String, arrays::Element>>>,
    thrown: Option<arrays::Element>,
    aliases: std::collections::HashMap<String, String>,
    used_global_fluid: bool,
    prefixes: std::collections::HashMap<String, (String, bool)>,
}

impl<'a> Cursor<'a> {
    fn new(source: &'a str) -> Self {
        Self { source, pos: 0, binding: None, item_ids: None, globals: Default::default(), copied_bytes: 0,
            aliases: Default::default(), used_global_fluid: false, prefixes: Default::default(),
            pure_cache: Default::default(), thrown: None }
    }

    fn remaining(&self) -> &'a str {
        &self.source[self.pos..]
    }

    fn line(&self) -> usize {
        let prefix = &self.source[..self.pos];
        1 + prefix.matches(['\n', '\r', '\u{2028}', '\u{2029}']).count()
            - prefix.matches("\r\n").count()
    }

    fn error(&self, msg: impl Into<String>) -> Error {
        Error { line: self.line(), message: msg.into() }
    }
}

pub fn compile(source: &str) -> Result<Vec<Recipe>, Error> {
    let mut cursor = Cursor::new(source.trim_start_matches('\u{feff}'));
    cursor.events()
}
