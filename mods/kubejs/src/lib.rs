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
mod level_ops;
mod action_recipes;
mod recipe_files;
pub use recipe_files::item_name_languages;
mod item_modification;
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

// Both the package reader and client resource reload use this same startup snapshot.
static FLUIDS: std::sync::OnceLock<Result<Vec<Fluid>, String>> = std::sync::OnceLock::new();

pub fn startup_fluids() -> &'static [Fluid] {
    FLUIDS.get().and_then(|v| v.as_deref().ok()).unwrap_or_default()
}

#[derive(Default)]
struct Mod {
    modifications: std::sync::OnceLock<item_modification::Changes>,
    lifecycle: lifecycle::Lifecycle,
    recipe_files: recipe_files::RecipeFiles,
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, registrar: &mut dyn Registrar, ctx: &RegistrationContext) {
        wire::register(registrar);
        action_recipes::register(registrar);
        self.modifications.get_or_init(|| self.recipe_files.register(ctx));
        #[cfg(feature = "jei")]
        if ctx.mods().get("jei").is_some() && ctx.mods().get("emi").is_none() {
            jei_plugin::register(&self.recipe_files);
        }
    }

    fn modify_default_components(&self, _: &dyn DataLoadContext, event: &mut ModifyDefaultComponentsEvent<'_>) {
        if let Some(changes) = self.modifications.get() {
            changes.apply(event.item, event.components);
        }
    }

    #[cfg(feature = "jei")]
    fn client_resources_reloaded(&self, _: &mut dyn ClientHost, _: &mut ClientResourcesReloadedEvent) {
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
            self.recipe_files.contribute(e);
        }
    }

    fn tags_updated(&self, host: HostSide<'_>, e: &mut TagsUpdatedEvent) {
        if matches!(e.cause, TagsUpdateCause::ServerDataLoad { .. }) {
            server_data::clear();
            if let HostSide::Server(server) = &host {
                action_recipes::tags_updated(&**server);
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
        chest_menu::reset();
        persistent_data::stop();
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
