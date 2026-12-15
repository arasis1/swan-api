//! KubeJSCurios 1.0.4. Inventory and drops remain owned by Curios.

pub mod ids;
mod events;
mod capability;
mod native;
mod properties;

use mod_api::*;

#[derive(Default)]
struct Mod {
    client: std::sync::OnceLock<kubejs::ScriptSources>,
}

fn prepare_attachment(item: &str, argument: &str) -> Result<kubejs::ItemModificationAction, String> {
    let behavior = capability::attachment(item, argument)?;
    Ok(Box::new(move || capability::publish(behavior)))
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, _: &mut dyn Registrar, ctx: &RegistrationContext) {
        if let Err(reason) = native::register() {
            ctx.refuse(&reason);
            return;
        }
        if let Err(reason) = kubejs::register_item_modification_operation(
            "attachCuriosCapability", prepare_attachment,
        ) {
            ctx.refuse(&reason);
            return;
        }
        if let Err(reason) = kubejs::register_item_builder_operation(
            "attachCuriosCapability", prepare_attachment,
        ) {
            ctx.refuse(&reason);
            return;
        }
        if let Err(reason) = properties::register() {
            ctx.refuse(&reason);
            return;
        }
        if ctx.dist() == Dist::Client {
            self.client.get_or_init(|| kubejs::ScriptSources::new(ctx));
        }
        events::register();
    }

    fn client_setup(&self, _: &mut dyn ClientHost, _: &mut ClientSetupEvent) {
        properties::reload(self.client.get());
    }

    fn client_resources_reloaded(&self, _: &mut dyn ClientHost, _: &mut ClientResourcesReloadedEvent) {
        properties::reload(self.client.get());
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            native::flush(host);
        }
    }

    fn server_stopped(&self, _: &mut dyn ServerHost, _: &mut ServerStoppedEvent) {
        native::clear();
    }
}
