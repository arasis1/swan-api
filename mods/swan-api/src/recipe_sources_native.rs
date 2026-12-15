// Support module inside game::lan::sync. Only server cache misses own a
// shared build. Reload candidates remain private until world_entry commits.
use super::{ItemData, ResolvedSources, SOURCES, ServerSources, data_load_context,
    overlay_key, server_data_load};
use horizon_world::{loot::PackOverlay, native_load_context::DataLoadOrigin};
use std::{io, ops::ControlFlow, path::Path, sync::Arc};

pub(super) enum Load {
    Initial,
    Server,
    Reload,
    Other(DataLoadOrigin),
}

pub(super) fn intercept(
    root: &Path,
    items: &ItemData,
    overlay: &PackOverlay,
    load: Load,
) -> ControlFlow<io::Result<Arc<ResolvedSources>>> {
    let result = swan_api::recipe_sources::__with_handlers(|handlers| {
        let shared = match load {
            Load::Initial => items.context().origin() == DataLoadOrigin::ServerDataLoad,
            Load::Server => true,
            _ => false,
        };
        let mut cache = None;
        if shared {
            let generation = items.defaults().generation();
            let key = overlay_key(overlay);
            let slot = SOURCES.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = slot.as_ref()
                && hit.root == root && hit.generation == generation && hit.overlay == key
            {
                return Ok(hit.sources.clone());
            }
            cache = Some((slot, generation, key));
        }

        let context = match load {
            Load::Initial => items.context().clone(),
            Load::Server | Load::Reload => server_data_load(root, items)?,
            Load::Other(origin) => data_load_context(root, items, origin)?,
        };
        fn error(e: impl std::fmt::Display) -> io::Error {
            io::Error::other(e.to_string())
        }
        let tags = horizon_items::items::fluid_tag_list(root, overlay).map_err(error)?;
        let context = context.with_fluid_tags(tags);
        let mut rows = horizon_items::recipe_sources::sources(root, overlay).map_err(error)?;
        for handler in handlers {
            handler(&mut rows);
        }
        let sources = Arc::new(ResolvedSources::resolve(rows, &context).map_err(error)?);
        if let Some((mut slot, generation, overlay)) = cache {
            *slot = Some(ServerSources {
                root: root.to_owned(), generation, overlay, sources: sources.clone(),
            });
        }
        Ok(sources)
    });
    match result {
        Some(result) => ControlFlow::Break(result),
        None => ControlFlow::Continue(()),
    }
}
