use mod_api::{
    EntityTravelToDimensionEvent, Flow, PlayerChangedDimensionEvent, PlayerCloneEvent, ServerHost,
};
use std::collections::HashMap;
use std::sync::Mutex;

struct Travel {
    from: &'static str,
    to: String,
    end_exit: bool,
}

#[derive(Default)]
pub(crate) struct Lifecycle {
    pending: Mutex<HashMap<u128, Travel>>,
}

impl Lifecycle {
    /// After LOGGED_IN, slot listener setup and login error handling.
    pub(crate) fn login(&self, host: &mut dyn ServerHost, id: u128) {
        self.logout(id);
        crate::stages::sync(host, id);
    }

    pub(crate) fn travel(
        &self,
        host: &mut dyn ServerHost,
        event: &EntityTravelToDimensionEvent<'_>,
    ) -> Flow {
        if event.cancelled || !matches!(event.cause, "nether_portal" | "end_portal" | "teleport") {
            return Flow::Continue;
        }
        // A passenger can travel without being the acting player.
        if event.entity.kind(host).map(|kind| kind.id(host)).as_deref() != Some("minecraft:player") {
            return Flow::Continue;
        }
        let Some(player) = event.entity.uuid(host)
            .and_then(|id| host.player(id))
            .filter(|player| player.entity() == event.entity)
        else {
            return Flow::Continue;
        };
        let Some(level) = player.level(host) else {
            return Flow::Continue;
        };
        let from = level.dimension_id();
        let end_exit = event.cause == "end_portal" && from == "minecraft:the_end";
        if from != event.dimension || end_exit {
            let trip = Travel { from, to: event.dimension.to_owned(), end_exit };
            self.pending.lock().unwrap().insert(player.uuid(), trip);
        }
        Flow::Continue
    }

    pub(crate) fn clone_player(&self, _: &mut dyn ServerHost, event: &PlayerCloneEvent<'_>) {
        // Credits clone follows the End portal check. Death has no travel check.
        let mut pending = self.pending.lock().unwrap();
        if event.was_death || !pending.get(&event.player).is_some_and(|trip| trip.end_exit) {
            pending.remove(&event.player);
        }
    }

    /// After RESPAWNED. Clone runs before placement and does not send.
    pub(crate) fn respawn(&self, host: &mut dyn ServerHost, id: u128) {
        self.logout(id);
        crate::stages::sync(host, id);
    }

    pub(crate) fn changed(&self, host: &mut dyn ServerHost, event: &PlayerChangedDimensionEvent<'_>) {
        {
            let mut pending = self.pending.lock().unwrap();
            // An End portal exit can land at world spawn if the saved point is gone.
            if !pending.get(&event.player).is_some_and(|trip| {
                trip.from == event.from
                    && (trip.to == event.to || (trip.end_exit && event.to == "minecraft:overworld"))
            }) {
                return;
            }
            pending.remove(&event.player);
        }
        crate::stages::sync(host, event.player);
    }

    pub(crate) fn logout(&self, id: u128) {
        self.pending.lock().unwrap().remove(&id);
    }

    pub(crate) fn reset(&self) {
        self.pending.lock().unwrap().clear();
    }
}
