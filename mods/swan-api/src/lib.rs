//! Mod-owned services for the official, unmodified 11cd game.
pub mod aliases;
pub mod assisted;
pub mod command;
pub mod crafting;
pub mod energy;
pub mod fe_bridge;
pub mod growth;
pub mod health;
pub mod load_conditions;
pub mod placement;
pub mod potions;
pub mod recipe_sources;
pub mod respawn;
pub mod stack_query;
pub mod toml_config;

#[derive(Default)]
struct PackApi;

#[mod_api::horizon_mod]
impl mod_api::Hooks for PackApi {}
