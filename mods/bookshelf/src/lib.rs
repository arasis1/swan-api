//! Horizon 26.3 mod entrypoint and unit test suite for `bookshelf` (21.1.81).

pub mod data;
pub mod ids;

use mod_api::{Hooks, Registrar, RegistrationContext};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, _r: &mut dyn Registrar, _cx: &RegistrationContext) {}
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use swan_api::command::{Feedback, Reply, handle, integer};

    use crate::data::{
        BookshelfConfig, IngredientSpec, LoadCondition, StackSample, filter_structures_at_pos,
        format_hand_summary, map_block_tag_to_items, matches_namespace_predicate,
    };
    use crate::ids;

    #[test]
    fn ids_and_config_defaults_match_upstream() {
        assert_eq!(ids::MOD_ID, "bookshelf");
        assert!(ids::BLOCKS.is_empty());
        assert!(ids::ITEMS.is_empty());
        assert!(ids::TAGS.contains(&"bookshelf:fake_player"));
        assert!(ids::TAGS.contains(&"bookshelf:creative_tab/minecraft/building_blocks"));
        assert!(integer(0, 10).starts_with("integer:0:10"));
        let _ = handle(|| Reply {
            result: 1,
            feedback: vec![Feedback::Success {
                message: mod_api::Text::literal("bookshelf command helper check"),
                broadcast: false,
            }],
        });

        let cfg = BookshelfConfig::default();
        assert!(!cfg.enable_debug_commands);
        assert_eq!(cfg.platform_name, "horizon");

        let overridden = BookshelfConfig::from_toml_str(
            "[General Settings]\nEnableDebugCommands = true\n",
        );
        assert!(overridden.enable_debug_commands);
    }

    #[test]
    fn load_conditions_evaluate_boolean_and_registry_predicates() {
        let mut env = BookshelfConfig::default();
        env.platform_name = "horizon".to_owned();
        env.loaded_mods.insert("bookshelf".to_owned());
        env.known_blocks.insert("minecraft:stone".to_owned());
        env.known_items.insert("minecraft:diamond".to_owned());

        let cond = LoadCondition::And(vec![
            LoadCondition::OnPlatform("HORIZON".to_owned()),
            LoadCondition::ModLoaded(vec!["bookshelf".to_owned()]),
            LoadCondition::Or(vec![
                LoadCondition::BlockExists(vec!["minecraft:missing_block".to_owned()]),
                LoadCondition::ItemExists(vec!["minecraft:diamond".to_owned()]),
            ]),
            LoadCondition::Not(vec![LoadCondition::BlockExists(vec![
                "minecraft:missing_block".to_owned(),
            ])]),
        ]);

        assert!(cond.allow_loading(&env));

        let failed = LoadCondition::And(vec![
            cond,
            LoadCondition::ModLoaded(vec!["missing_mod".to_owned()]),
        ]);
        assert!(!failed.allow_loading(&env));
    }

    #[test]
    fn ingredients_namespace_and_command_helpers_work() {
        let mut block_tags = BTreeMap::new();
        block_tags.insert(
            "minecraft:planks".to_owned(),
            vec!["minecraft:oak_planks".to_owned()],
        );

        let planks = StackSample {
            item_id: "minecraft:oak_planks".to_owned(),
            display_name: "Oak Planks".to_owned(),
            is_empty: false,
            tags: ["minecraft:planks".to_owned()].into_iter().collect(),
        };

        let all_ing = IngredientSpec::All(vec![
            IngredientSpec::ModId(vec!["minecraft".to_owned()]),
            IngredientSpec::BlockTag(vec!["minecraft:planks".to_owned()]),
        ]);
        assert!(all_ing.test_stack(&planks, &block_tags));
        assert!(!IngredientSpec::False.test_stack(&planks, &block_tags));
        assert!(matches_namespace_predicate(&planks, "minecraft"));
        assert!(!matches_namespace_predicate(&planks, "bookshelf"));

        let empty = StackSample {
            item_id: "minecraft:air".to_owned(),
            display_name: "Air".to_owned(),
            is_empty: true,
            tags: Default::default(),
        };
        assert_eq!(
            format_hand_summary("id", None),
            Err("commands.bookshelf.hand.error.not_air")
        );
        assert_eq!(
            format_hand_summary("id", Some(&empty)),
            Err("commands.bookshelf.hand.error.not_air")
        );
        assert_eq!(
            format_hand_summary("id", Some(&planks)),
            Ok("minecraft:oak_planks".to_owned())
        );

        let mut item_to_block = BTreeMap::new();
        item_to_block.insert("minecraft:oak_planks".to_owned(), "minecraft:oak_planks".to_owned());
        item_to_block.insert("minecraft:stone".to_owned(), "minecraft:stone".to_owned());
        assert_eq!(
            map_block_tag_to_items(&["minecraft:oak_planks".to_owned()], &item_to_block),
            vec!["minecraft:oak_planks".to_owned()]
        );

        let structures = vec![
            ("minecraft:village_plains".to_owned(), (0, 60, 0), (32, 90, 32)),
            ("minecraft:stronghold".to_owned(), (100, 0, 100), (150, 60, 150)),
        ];
        assert_eq!(
            filter_structures_at_pos(&structures, (16, 70, 16)),
            vec!["minecraft:village_plains".to_owned()]
        );
    }
}
