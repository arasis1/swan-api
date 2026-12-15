// Horizon 11cd4438 scans the whole target for WRAP_OPERATION, including
// ambiguous macros. Keep the pinned staging order and both KubeJS sites together.
fn kubejs_stage_world_tables(
    game: &mut Game<'_>,
    stack: &functions::PackStack,
    reload: bool,
    root: &std::path::Path,
) -> Result<(
    Option<WorldTables>,
    horizon_client::health::HealthResources,
    Option<mod_api::DatapackRegistrySet>,
)> {
    fn registry_members(game: &Game<'_>, root: &std::path::Path, key: &str,
        candidate: Option<&mod_api::DatapackCandidate>) -> Result<Option<Vec<String>>> {
        use horizon_protocol::registry::Builtin;
        let members = match key {
            "minecraft:entity_type" => game.entity_type_keys().into_iter()
                .map(|id| game.entity_type_key_id(id)).collect(),
            "minecraft:worldgen/biome" => game.world_biomes.as_ref()
                .unwrap_or_else(|| game.res.biomes()).registry_order().into_iter().map(str::to_owned).collect(),
            "minecraft:block_entity_type" => horizon_client::block_entity_types::current()
                .ok_or("block entity type registry unavailable")?.names().map(str::to_owned).collect(),
            "minecraft:painting_variant" => game.painting_variants.all.iter().map(|v| v.id.to_string()).collect(),
            "minecraft:point_of_interest_type" => {
                let builtin = Builtin::load(&Builtin::find(root).ok_or("registries.json not found")?)?;
                builtin.get(key).ok_or("point of interest registry unavailable")?.names.iter()
                    .filter(|id| !id.is_empty()).cloned().collect()
            }
            _ => {
                if !mod_api::__private::datapack_registry_declarations().iter().any(|d| d.key == key) {
                    return Ok(None);
                }
                candidate.ok_or("missing datapack registry candidate")?.entries(key)
                    .map_err(|e| format!("{key} tag registry: {e:?}"))?
                    .into_iter().map(str::to_owned).collect()
            }
        };
        Ok(Some(members))
    }

    fn item_tag_layers(
        game: &Game<'_>,
        root: &std::path::Path,
        stack: &functions::PackStack,
        candidate: Option<&mod_api::DatapackCandidate>,
        mut files: Vec<(String, Vec<Vec<u8>>)>,
    ) -> Result<Vec<(String, Vec<Vec<u8>>)>> {
        use kubejs::recipes::item_tags::Registry;
        let items = game.items();
        let events = kubejs::level_calls::registry_events();
        let empty = HashMap::new();
        for kind in [Registry::Item, Registry::Block, Registry::Fluid].into_iter()
            .chain(events.keys().map(Registry::Named)) {
            let edits = if let Registry::Named(key) = kind {
                let ids = registry_members(game, root, key, candidate)?;
                events.resolve(key, ids.as_deref(), |msg| eprintln!("[KubeJS] WARN {msg}"))?.into()
            } else {
                kubejs::level_calls::tag_operations(kind)
            };
            if edits.is_empty() { continue; }
            let bound = match kind {
                Registry::Item => &items.item_tags,
                Registry::Block => &items.block_tags,
                Registry::Fluid => &items.fluid_tags,
                Registry::Named(_) => &empty, // getTags() is an item-stack operation only.
            };
            kubejs::recipes::item_tags::apply_registry(
                kind, &edits, &mut files, bound, |id| match kind {
                    Registry::Item => items.get(id).is_some(),
                    Registry::Block => game.block_key(id).is_some(),
                    Registry::Fluid => game.fluid_key(id).is_some(),
                    Registry::Named(_) => true, // resolve already checked the candidate's IDs.
                },
                |visit| {
                    // Match load_tag_lists, including files with no previously bound members.
                    // The native loader propagates I/O and decoding failures during staging.
                    for ns in horizon_items::content_namespaces::tag_namespaces(root) {
                        let dir = root.join(format!("data/{ns}/tags/{}", kind.path()));
                        if !dir.exists() { continue; }
                        let Ok(folder) = horizon_world::json_folder::read(&dir) else { continue };
                        for file in &folder.files {
                            if let Ok(bytes) = file.bytes() { visit(&ns, &file.name, bytes); }
                        }
                    }
                },
            );
        }
        // Native contributions and higher-priority packs have now joined the
        // same overlay. Reuse Horizon's pack selection and load conditions.
        let result = (|| -> std::result::Result<(), String> {
            let Some(plan) = kubejs::level_calls::output_plan() else { return Ok(()) };
            let inventory = horizon_mod_package::enabled::EnabledMods::read(root)
                .map_err(|e| e.to_string())?;
            let conditions = game.registered_load_conditions(&inventory, stack)?;
            let overlay = horizon_world::loot::PackOverlay { conditions: &conditions, files: &files };
            let rows = horizon_items::recipe_sources::sources(root, &overlay).map_err(|e| e.to_string())?;
            // Use the edited stack of this load. items.item_tags still belongs
            // to the previous tables and cannot answer Ingredient.of here.
            let tags = if plan.needs_item_tags() {
                Some(horizon_items::items::load_tags(root, "item", &overlay).map_err(|e| e.to_string())?)
            } else { None };
            conditions.check_errors().map_err(|e| e.to_string())?;
            // sources() already ran native filters. Don't silently apply a second
            // swap or removal when the engine reads the edited layer again.
            let filters = plan.has_replacements().then(||
                horizon_items::recipe_filters::RecipeFilters::load(root, &overlay));
            plan.apply_to_layers_with_tags(rows, tags.as_ref(), |id| items.get(id).is_some(),
                |message| eprintln!("[KubeJS] WARN {message}"), &mut files, |id, mut entry| {
                    if let Some(filters) = filters.as_ref().filter(|f| !f.is_empty()) {
                        let expected = entry.clone();
                        if !filters.apply(id, &mut entry) || entry != expected {
                            return Err(format!("recipe edit conflicts with native filters for {id}"));
                        }
                    }
                    Ok(())
                }, Some(&items.registry_order), |files| {
                    // Output-only plans load lazily from the same edited layers.
                    let current = horizon_world::loot::PackOverlay { conditions: &conditions, files };
                    let tags = horizon_items::items::load_tags(root, "item", &current)
                        .map_err(|e| e.to_string())?;
                    conditions.check_errors().map_err(|e| e.to_string())?;
                    Ok(tags)
                })
        })();
        kubejs::recipe_providers::stage_filter_result(result);
        Ok(files)
    }

    let phase = game.mod_phase.clone();
    let _reload = phase
        .reloading()
        .expect("server tables on their owning thread");
    // The ask of this load, both here and on `/reload`: a native mod
    // recomputes the pack files it contributes every time.
    let mut contributed = Vec::new();
    game.native_data_pack_files(&mut contributed);
    let files = functions::overlay_files(stack, contributed);
    let inventory = horizon_mod_package::enabled::EnabledMods::read(root)?;
    let conditions = game.registered_load_conditions(&inventory, stack)?;
    let mut datapack_candidate = game.datapack_candidate(stack, &conditions)?;
    let files = item_tag_layers(game, root, stack, datapack_candidate.as_ref(), files)?;
    kubejs::recipe_providers::check_filter_result()?;
    let overlay = horizon_world::loot::PackOverlay {
        conditions: &conditions,
        files: &files,
    };
    let mut data_map_types = Vec::new();
    game.native_data_map_types(&mut data_map_types);
    let base = if reload {
        &game.health_resources
    } else {
        &game.res.motion().health
    };
    let health = base.with_packs(root, &overlay, reload)?;
    // With no pack, `res` holds the tables, unless content mods switched
    // live since it was loaded: their data is in the new root.
    let mut items = Items::load(
        root,
        game.pack.assets.registry,
        game.res.facts(),
        &overlay,
        game.res.item_defaults(),
    )?;
    class_tags::install(&mut items, game.res.facts());
    api_values::resolve_enchantment_registry(&items)?;
    // Item damage predicates use the same frozen registry as player hurt.
    Arc::make_mut(&mut items.enchantments).bind_damage_catalog(&health.damage);
    items.bind_component_damage_catalog(&health.damage);
    // The recipe tables, the stations and the recipe book read one folder:
    // hold its files so it is read once.
    let _recipe_files = horizon_client::json_folder::read(&root.join("data/minecraft/recipe"));
    let sources = if reload {
        lan::sync::prepare_server_sources(root, &game.res.core.item_data, &overlay)?
    } else {
        lan::sync::load_sources(
            root,
            &game.res.core.item_data,
            game.options.execution_role.data_load_origin(),
            &overlay,
        )?
    };
    let recipes = Recipes::from_resolved(root, &items, &overlay, &sources)?;
    let mut stations = horizon_client::stations::StationData::from_sources(
        root,
        &items,
        &overlay,
        game.res.item_defaults(),
        (&sources, &recipes),
    );
    game.prepare_professions(root, &items, &mut stations)?;
    // The world's loaded datapack registries are a mod-declared registry's
    // authority for the data maps' id checks, as the command ids are for
    // the registries they list.
    // Resolve membership against the very generation that will be published.
    // In particular, generation exhaustion refuses preparation before any state changes.
    if let Some(candidate) = &mut datapack_candidate {
        native_registry_entries::bind_datapack_tags(root, &overlay, candidate)?;
    }
    let datapack_registries = datapack_candidate
        .map(
            |candidate| match game.mods.datapack_registries.as_ref().filter(|_| reload) {
                Some(old) => old
                    .reload(candidate)
                    .map_err(|error| format!("datapack registry reload: {error:?}")),
                None => Ok(mod_api::DatapackRegistrySet::first(
                    candidate,
                    horizon_client::datapack_net::next_session(),
                )),
            },
        )
        .transpose()?;
    let received = horizon_client::datapack_net::received();
    let datapack_set = if game.is_logical_server() {
        datapack_registries.as_ref()
    } else {
        received.as_deref()
    };
    let registries = native_data_maps::WorldRegistries::new(
        game.ui
            .registries
            .by_registry
            .iter()
            .map(|(registry, entries)| (registry.as_str(), entries.ids.as_slice())),
        datapack_set,
        &items,
        root,
        &overlay,
    );
    let causes_suffocation = items
        .block_tags
        .get("minecraft:causes_suffocation")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let suffocation = horizon_client::mobs::suffocation::bind(
        game.res.core.collision.clone(),
        &causes_suffocation,
    )?;
    // A registry whose pack tags don't load keeps the game's own tags
    // (`in_tag` falls back to them), rather than matching no tag at all.
    let mut pack_tags: HashMap<_, _> = WorldTables::PACK_TAG_REGISTRIES
        .into_iter()
        .chain(horizon_client::neoforge_mob_maps::MAPS.map(|definition| definition.directory))
        .filter(|directory| *directory != "item")
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|registry| {
            match horizon_client::items::load_tags(root, registry, &overlay) {
                Ok(tags) => Some((registry, tags)),
                Err(e) => {
                    log::warn!("Horizon: the world's {registry} tags are not applied: {e}");
                    None
                }
            }
        })
        .collect();
    // Host::registry_entry_in_tag consults WorldTables for these built-in registries.
    let events = kubejs::level_calls::registry_events();
    for directory in ["block_entity_type", "painting_variant", "point_of_interest_type"] {
        if events.keys().any(|key| key.strip_prefix("minecraft:") == Some(directory)) {
            pack_tags.insert(directory, horizon_client::items::load_tags(root, directory, &overlay)?);
        }
    }
    // Items already decoded the root's command export. Block-state-only
    // command metadata is not the registry universe, and professions and
    // biomes belong to the live world candidate rather than that export.
    for registry in ["minecraft:sound_event", "minecraft:game_event"] {
        if items.component_registry.ids(registry).is_empty() {
            return Err(format!(
                "builtin data maps require {registry} in command-registries.json"
            )
            .into());
        }
    }
    let builtin = neoforge_mob_maps::load(
        &overlay,
        |directory| {
            if directory == "item" {
                Some(&items.item_tags)
            } else {
                pack_tags.get(directory)
            }
        },
        |registry, id| match registry {
            "minecraft:item" => items.items.contains_key(id),
            "minecraft:villager_profession" => stations.professions.resolve(id).is_some(),
            "minecraft:worldgen/biome" => game
                .world_biomes
                .as_ref()
                .unwrap_or_else(|| game.res.biomes())
                .contains(id),
            "minecraft:entity_type" => {
                game.res.mob_types().contains_key(id)
                    || items
                        .component_registry
                        .ids(registry)
                        .binary_search_by(|known| known.as_str().cmp(id))
                        .is_ok()
            }
            _ => items
                .component_registry
                .ids(registry)
                .binary_search_by(|known| known.as_str().cmp(id))
                .is_ok(),
        },
    )?;
    let data_maps = native_data_maps::DataMaps::load(&data_map_types, &overlay, &registries)
        .with_builtins(builtin)
        .with_biome_keys(mod_api::__private::BiomeKeys::new(
            horizon_client::datapack_net::next_session(),
            game.world_biomes
                .as_ref()
                .unwrap_or_else(|| game.res.biomes())
                .registry_order(),
        ));
    drop(registries);
    conditions.check_errors()?;
    Ok((
        Some(WorldTables {
            conditions,
            suffocation,
            files,
            items: Arc::new(items),
            recipes,
            stations,
            reload_sources: reload.then_some(sources),
            data_maps,
            pack_tags,
        }),
        health,
        datapack_registries,
    ))
}
