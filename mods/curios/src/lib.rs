//! Curios provider core. The owning host must bind one inventory per wearer.
pub mod slots;
pub mod resources;
pub mod common;
pub mod equipment;
pub mod persistence;
pub mod access;
pub mod lifetime;
pub mod reload;
pub mod death;

pub mod attributes;
pub mod client;
pub mod config;
pub mod extensions;
pub mod menu;
pub mod sync;

#[cfg(test)]
mod tests;

use mod_api::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub struct Curios {
    integrations: Arc<extensions::RuntimeIntegrations>,
    server: reload::Server,
    menu: menu::MenuState,
    pending_broadcast: AtomicBool,
}

impl Default for Curios {
    fn default() -> Self {
        let integrations = Arc::new(extensions::RuntimeIntegrations::new());
        let server = reload::Server(integrations.clone());
        Self {
            integrations,
            server,
            menu: menu::MenuState::default(),
            pending_broadcast: AtomicBool::new(false),
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for Curios {
    fn register_configs(&self, _: HostSide, event: &mut RegisterConfigsEvent<'_>) {
        event.configs.extend(config::registrations());
    }

    fn config_loading(&self, _: HostSide, event: &mut ConfigLoadingEvent<'_>) {
        let _ = config::load(event.config);
    }

    fn config_reloading(&self, host: HostSide, event: &mut ConfigReloadingEvent<'_>) {
        if matches!(config::load(event.config), config::ConfigUpdate::Server)
            && let HostSide::Server(server) = host
        {
            sync::broadcast_all(server);
        }
    }

    fn config_unloading(&self, _: &mut dyn ServerHost, event: &mut ConfigUnloadingEvent<'_>) {
        let _ = config::unload(event.config);
    }

    fn component_types(&self, _: &RegistrationContext, event: &mut ComponentTypesEvent<'_>) {
        event.types.push(attributes::COMPONENT.into());
    }

    fn register(&self, registrar: &mut dyn Registrar, ctx: &RegistrationContext) {
        self.integrations
            .set_loaded_mods(ctx.mods().ids().map(str::to_owned));
        self.server.register(registrar, ctx);
        menu::register(registrar, &self.menu);
        let mut payloads = registrar.payload_handlers();
        payloads
            .registrar("1")
            .optional()
            .executes_on(HandlerThread::Main)
            .play_to_client_typed::<sync::ClientSyncData>(
                PayloadId(sync::SYNC_CHANNEL.into()),
                |data, _| {
                    sync::apply_client_sync(data);
                    Ok(())
                },
            );
        payloads.registrar("1").optional().executes_on(HandlerThread::Main)
            .play_to_client_typed::<sync::ModifierUpdates>(
                PayloadId(sync::MODIFIERS.into()),
                |packet, cx| {
                    let host = cx.client_host().map_err(|e| format!("{e:?}"))?;
                    if let Some(wearer) = host.entity(packet.entity as u32) {
                        extensions::updated(extensions::Side::Client, host, wearer, &packet.types);
                    }
                    Ok(())
                },
            );
    }

    fn add_server_reload_listeners(
        &self,
        host: &dyn Host,
        event: &mut AddServerReloadListenersEvent<'_>,
    ) {
        self.server.add_server_reload_listeners(host, event);
    }

    fn tags_updated(&self, side: HostSide<'_>, event: &mut TagsUpdatedEvent) {
        match side {
            HostSide::Server(host) => {
                self.server.tags_updated(HostSide::Server(host), event);
                if matches!(event.cause, TagsUpdateCause::ServerDataLoad { reload: true }) {
                    self.pending_broadcast.store(true, Ordering::Release);
                }
            }
            HostSide::Client(host) => self.server.tags_updated(HostSide::Client(host), event),
        }
    }

    fn datapack_sync(&self, host: &mut dyn ServerHost, event: &mut DatapackSyncEvent<'_>) {
        sync::send_to_player(host, event.player);
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        self.server.player_logged_in(host, event);
        if let Some(player) = host.player(event.player) {
            sync::send_to_player(host, player);
        }
    }

    fn player_respawned(&self, host: &mut dyn ServerHost, event: &mut PlayerRespawnedEvent<'_>) {
        self.server.player_respawned(host, event);
    }

    fn player_clone(&self, host: &mut dyn ServerHost, event: &mut PlayerCloneEvent<'_>) {
        self.server.player_clone(host, event);
    }

    #[listener(priority = 2147483647)]
    fn living_drops(&self, host: &mut dyn ServerHost, event: &mut LivingDropsEvent<'_>) -> Flow {
        self.server.living_drops(host, event)
    }

    fn entity_tick_listened(&self, host: &mut dyn ServerHost, event: &mut EntityTickListenedEvent) {
        self.server.entity_tick_listened(host, event);
    }

    fn entity_tick_post(&self, host: &mut dyn ServerHost, event: &mut EntityTickPostEvent<'_>) {
        self.server.entity_tick_post(host, event);
        if event.kind != "minecraft:player"
            && let Some(wearer) = host.entity(event.entity)
        {
            attributes::tick_wearer(host, wearer);
        }
    }

    fn player_tick_post(&self, side: HostSide<'_>, event: &mut PlayerTickPostEvent) {
        match side {
            HostSide::Server(host) => {
                self.server.player_tick_post(HostSide::Server(host), event);
                attributes::tick_wearer(host, event.player.entity());
            }
            HostSide::Client(host) => self.server.player_tick_post(HostSide::Client(host), event),
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if self.pending_broadcast.swap(false, Ordering::AcqRel) {
            sync::broadcast_all(host);
        }
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            self.menu.server_tick(host);
        }
    }

    fn menu_clicked(&self, host: &mut dyn ServerHost, event: &mut MenuClickedEvent) {
        self.menu.menu_clicked(host, event);
    }

    fn menu_closed(&self, _: &mut dyn ServerHost, event: &mut MenuClosedEvent) {
        self.menu.menu_closed(event);
    }

    fn right_click_item(
        &self,
        host: HostSide<'_>,
        event: &mut RightClickItemEvent<'_>,
    ) -> Flow {
        self.menu.right_click_item(host, event)
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        self.menu.input_key(host, event);
    }

    fn item_tooltip(&self, host: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
        client::item_tooltip(host, event);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        client::screen_render_post(host, event);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        client::screen_mouse_button_pressed_pre(host, event)
    }

    fn client_player_logging_out(
        &self,
        _: &mut dyn ClientHost,
        _: &mut ClientPlayerLoggingOutEvent,
    ) {
        sync::reset_client();
    }

    fn client_disconnecting(&self, _: &dyn ClientHost, _: &mut ClientDisconnectingEvent) {
        sync::reset_client();
    }
}
