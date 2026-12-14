//! KubeJS added recipes only. The schema constructor trace and log_added_recipes
//! have separate call sites in the original and are not emitted here.
use mod_api::{HostSide, TagsUpdateCause, TagsUpdatedEvent};
use std::{collections::BTreeSet, path::Path};

#[derive(Clone, Copy, Default)]
pub(crate) struct RecipeLog {
    debug: bool,
}

impl RecipeLog {
    /// Call at DevProperties initialization or explicit config refresh.
    /// The shared BaseProperties reader owns Gson leniency, getAsBoolean,
    /// missing/null defaults and parse diagnostics. Never probe both dev files.
    pub(crate) fn load<E>(
        instance: &Path,
        mut read_bool: impl FnMut(&Path, &str, bool) -> Result<bool, E>,
    ) -> Result<Self, E> {
        let config = instance.join("kubejs/config");
        let in_config = read_bool(
            &config.join("common.json"),
            "save_dev_properties_in_config",
            false,
        )?;
        let dev = if in_config {
            config.join("dev.json")
        } else {
            instance.join("local/kubejs/dev.json")
        };
        Ok(Self { debug: read_bool(&dev, "log_recipe_debug", false)? })
    }

    /// Pass only this load's KubeJS contributions, not the merged pack list.
    /// tags_updated enters Reloading: the sink must not call WorldOnly services.
    pub(crate) fn tags_updated(
        &self,
        host: HostSide<'_>,
        event: &TagsUpdatedEvent,
        files: &[(String, &[u8])],
        mut emit: impl FnMut(&str),
    ) {
        let (HostSide::Server(server), TagsUpdateCause::ServerDataLoad { reload }) =
            (host, event.cause)
        else {
            return;
        };
        let added = files.iter().filter_map(|(key, bytes)| {
            key.strip_prefix("recipe/").map(|id| (id, bytes))
        });
        let count = added.clone().count();
        if count == 0 {
            return;
        }
        // RecipesKubeEvent.finishEvent counts additions, not successful decodes.
        emit(&format!("Added {count} recipes"));
        if !self.debug {
            return;
        }

        emit("======== Debug output of all added recipes ========");
        let mut missing = BTreeSet::new();
        for (id, bytes) in added {
            // RecipeFiles stores the compiler's UTF-8 JSON verbatim.
            emit(&format!("{id}: {}", String::from_utf8_lossy(bytes)));
            missing.insert(id);
        }

        // Serializer names can differ from the published kinds. Check IDs
        // across the server's actual kinds without assuming an owning mod.
        let total = missing.len();
        for kind in server.recipe_types().iter() {
            for row in server.recipes_of_type(kind).iter() {
                missing.remove(row.id.as_str());
            }
            if missing.is_empty() {
                break;
            }
        }
        // An overriding pack can supply the same ID with different JSON.
        emit(&format!(
            "ServerDataLoad reload={reload}: {}/{total} added recipe IDs present in server table",
            total - missing.len()
        ));
        for id in missing {
            emit(&format!("ServerDataLoad missing recipe ID: {id}"));
        }
    }
}
