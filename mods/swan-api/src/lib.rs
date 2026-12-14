//! Mod-owned services for the official, unmodified 11cd game.
pub mod assisted;
pub mod command;
pub mod crafting;
pub mod energy;
pub mod growth;
pub mod health;
pub mod load_conditions;
pub mod placement;
pub mod potions;
pub mod respawn;
pub mod stack_query;

#[derive(Default)]
struct PackApi;

#[mod_api::horizon_mod]
impl mod_api::Hooks for PackApi {}
