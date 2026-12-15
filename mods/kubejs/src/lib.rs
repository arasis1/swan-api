//! Native KubeJS providers and static recipe scripts. No script VM.
pub mod data_pack;
pub mod server_data;
pub mod server_events;
pub mod recipes;
pub mod level_calls;
pub mod entity_data;
pub mod persistent_data;
pub mod chest_menu;
pub mod native_events;
pub mod bindings;
mod level_ops;
mod action_recipes;

// native_tags_updated dispatches synchronously on the owning thread. Consume the
// snapshot once inside the Reloading phase, including an empty generation.
thread_local! {
    static PUBLISHED_ACTIONS: std::cell::Cell<Vec<(String, String, String)>> =
        const { std::cell::Cell::new(Vec::new()) };
}

#[doc(hidden)]
pub fn stage_action_recipes(rows: Vec<(String, String, String)>) {
    PUBLISHED_ACTIONS.set(rows);
}

mod recipe_files;
pub use recipe_files::item_name_languages;
pub use recipe_files::scripts::{ScriptKind, ScriptSource, ScriptSources};
mod item_modification;
mod startup_content;
mod block_content;
#[doc(hidden)]
pub use block_content::route_startup_blocks;
pub use recipes::startup_blocks::{BlockKind, StartupBlock};
#[doc(hidden)]
pub use startup_content::route_startup_items;
#[doc(hidden)]
pub use recipes::startup_items::ownership as item_ownership;
pub use item_modification::{ItemModificationAction, register_item_modification_operation};
pub mod recipe_providers;
mod recipe_log;
mod properties;
pub mod client;
pub mod viewer;
#[cfg(feature = "jei")]
mod jei_plugin;
mod codec;
mod lifecycle;
pub mod stage_clock;
pub mod stages;
mod wire;

use mod_api::*;
use recipes::startup_fluids::Fluid;
pub use recipes::startup_items::{StartupItem, register_item_builder_operation};

// Parsed on first items access, after all providers register. The package reader
// uses this same snapshot after native declarations and static files are known.
static ITEMS: std::sync::OnceLock<Vec<StartupItem>> = std::sync::OnceLock::new();

/// Inspect startup inputs for a package in its own Hooks::items. Food callbacks
/// require the owner's full implementation and cannot become plain item drafts.
pub fn startup_items_for<'a>(ctx: &'a RegistrationContext, owner: &'a str)
    -> impl Iterator<Item = &'static StartupItem> + 'a
{
    recipe_files::RecipeFiles::item_rows(ctx).iter().filter(move |row| {
        row.owned_by(owner, ctx.mods().get(owner).into_iter().flat_map(|m| m.namespaces()))
    })
}

// Both the package reader and client resource reload use this same startup snapshot.
static FLUIDS: std::sync::OnceLock<Result<Vec<Fluid>, String>> = std::sync::OnceLock::new();

pub fn startup_fluids() -> &'static [Fluid] {
    FLUIDS.get().and_then(|v| v.as_deref().ok()).unwrap_or_default()
}

#[derive(Default)]
struct Mod {
    client_scripts: std::sync::OnceLock<(ScriptSources, Vec<String>)>,
    builders: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static StartupItem>>,
    modifications: std::sync::OnceLock<item_modification::Changes>,
    lifecycle: lifecycle::Lifecycle,
    recipe_files: recipe_files::RecipeFiles,
}

fn apply_startup_item(row: Option<&StartupItem>, changes: &item_modification::Changes,
    id: &str, components: &mut mod_api::serde_json::Map<String, mod_api::serde_json::Value>) {
    if let Some(row) = row { row.publish(); }
    changes.apply(id, components);
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, ctx: &RegistrationContext) {
        wire::register(registrar);
        action_recipes::register(registrar);
        self.recipe_files.register(ctx);
        if ctx.dist() == Dist::Client {
            self.client_scripts.get_or_init(|| (ScriptSources::new(ctx),
                ctx.mods().ids().map(str::to_owned).collect()));
        }
        #[cfg(feature = "jei")]
        if ctx.mods().get("jei").is_some() && ctx.mods().get("emi").is_none() {
            jei_plugin::register(&self.recipe_files);
        }
    }

    fn items(&self, ctx: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        // All providers have registered. Finish startup before the first content overlay.
        let mut builders = std::collections::HashMap::new();
        for row in startup_items_for(ctx, "kubejs") {
            match row.declaration() {
                Ok(item) => {
                    event.items.push(item);
                    if row.has_actions() { builders.insert(row.id.as_str(), row); }
                }
                Err(reason) => eprintln!("[KubeJS] {reason}"),
            }
        }
        self.modifications.get_or_init(|| self.recipe_files.finish_startup());
        self.builders.get_or_init(|| builders);
    }

    fn modify_default_components(&self, _: &dyn DataLoadContext, event: &mut ModifyDefaultComponentsEvent<'_>) {
        if let Some(changes) = self.modifications.get() {
            let row = self.builders.get().and_then(|rows| rows.get(event.item)).copied()
                .or_else(|| startup_content::builder(event.item));
            apply_startup_item(row, changes, event.item, event.components);
        }
    }

    fn client_setup(&self, _: &mut dyn ClientHost, _: &mut ClientSetupEvent) {
        if let Some((files, order)) = self.client_scripts.get() {
            files.reload_client(order);
        }
    }

    fn client_resources_reloaded(&self, _: &mut dyn ClientHost, _: &mut ClientResourcesReloadedEvent) {
        if let Some((files, order)) = self.client_scripts.get() {
            files.reload_client(order);
        }
        #[cfg(feature = "jei")]
        jei_plugin::reload(&self.recipe_files);
    }

    fn register_fluid_models(&self, _: &RegistrationContext, event: &mut RegisterFluidModelsEvent<'_>) {
        for fluid in startup_fluids() {
            let mut model = FluidModel::default();
            model.fluid = fluid.id.clone();
            model.flowing = Some(fluid.flowing.clone());
            event.models.push(model);
        }
    }

    fn add_server_reload_listeners(&self, host: &dyn Host, e: &mut AddServerReloadListenersEvent<'_>) {
        server_data::clear();
        if host.on("kubejs") {
            self.recipe_files.load_server_data();
            self.recipe_files.listeners(host, e);
        }
    }

    fn data_pack_files(&self, host: &mut dyn ServerHost, e: &mut DataPackFilesEvent<'_>) {
        if host.on("kubejs") {
            block_content::contribute(e);
            self.recipe_files.contribute(e);
        }
    }

    fn tags_updated(&self, host: HostSide<'_>, e: &mut TagsUpdatedEvent) {
        if matches!(e.cause, TagsUpdateCause::ServerDataLoad { .. }) {
            server_data::clear();
            if let HostSide::Server(server) = &host {
                action_recipes::bind_published(&**server, PUBLISHED_ACTIONS.take());
            }
        }
        self.recipe_files.report(host, e);
    }

    #[listener(priority = 1)]
    fn datapack_sync(&self, host: &mut dyn ServerHost, e: &mut DatapackSyncEvent<'_>) {
        wire::send_server_data(host, e.player);
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        self.lifecycle.login(host, event.player);
    }

    #[listener(priority = -1)]
    fn entity_travel_to_dimension(&self, host: &mut dyn ServerHost, event: &mut EntityTravelToDimensionEvent<'_>) -> Flow {
        self.lifecycle.travel(host, event)
    }

    fn player_clone(&self, host: &mut dyn ServerHost, event: &mut PlayerCloneEvent<'_>) {
        self.lifecycle.clone_player(host, event);
    }

    fn player_respawned(&self, host: &mut dyn ServerHost, event: &mut PlayerRespawnedEvent<'_>) {
        self.lifecycle.respawn(host, event.player);
    }

    fn player_changed_dimension(&self, host: &mut dyn ServerHost, event: &mut PlayerChangedDimensionEvent<'_>) {
        self.lifecycle.changed(host, event);
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            stage_clock::post_tick(host);
            chest_menu::post_tick(host);
        }
    }

    fn menu_closed(&self, host: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
        chest_menu::closed(host, event.uuid, event.window);
    }

    // Ordinary player_logged_out runs after removal. player_leaving still
    // has the live inventory that will be saved.
    fn player_leaving(&self, host: &mut dyn ServerHost, event: &mut PlayerLeavingEvent<'_>) {
        if let Err(error) = persistent_data::restore_captured_inventory(
            host, event.player, persistent_data::RestoreEvent::LoggedOut,
        ) {
            eprintln!("[kubejs] captured inventory retained on logout: {error}");
        }
    }

    fn player_logged_out(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        chest_menu::removed(host, event.player);
        self.lifecycle.logout(event.player);
    }

    fn mob_effect_expired(&self, host: &dyn Host, event: &mut MobEffectExpiredEvent) -> Flow {
        level_calls::effect_expired(host, event);
        Flow::Continue
    }

    fn server_about_to_start(&self, _: &mut dyn ServerHost, _: &mut ServerAboutToStartEvent) {
        persistent_data::start();
    }

    fn level_save(&self, _: &mut dyn ServerHost, event: &mut LevelSaveEvent<'_>) {
        persistent_data::save(event.dimension);
    }

    fn server_stopped(&self, _: &mut dyn ServerHost, _: &mut ServerStoppedEvent) {
        stage_clock::reset();
        chest_menu::reset();
        persistent_data::stop();
        PUBLISHED_ACTIONS.take();
        action_recipes::clear();
        server_data::clear();
        crate::level_calls::publish(None);
        self.lifecycle.reset();
    }

    fn client_player_clone(&self, _: &mut dyn ClientHost, _: &mut ClientPlayerCloneEvent) {
        client::reset_local();
    }

    fn client_player_logging_out(&self, _: &mut dyn ClientHost, _: &mut ClientPlayerLoggingOutEvent) {
        viewer::disconnect();
        client::reset();
    }

    fn client_level_unload(&self, _: &mut dyn ClientHost, _: &mut ClientLevelUnloadEvent<'_>) {
        client::reset();
    }

    fn client_disconnecting(&self, _: &dyn ClientHost, _: &mut ClientDisconnectingEvent) {
        viewer::disconnect();
        client::reset();
    }
}
