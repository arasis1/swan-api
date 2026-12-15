//! Public Caelus API (`CaelusApi`, `TriState`, `CaelusRuntime`, flight hooks, and `RenderCapeEvent`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::attributes::{
    AttributeInstance, AttributeModifier, FALL_FLYING_ATTRIBUTE, RangedAttribute, elytra_modifier,
    fall_flying_attribute,
};
use crate::ids;

/// Three-state fall-flying permission matching `com.illusivesoulworks.caelus.api.CaelusApi.TriState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriState {
    Allow,
    Default,
    Deny,
}

/// Snapshot of entity movement/status flags evaluated by Caelus flight hooks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityFlightState {
    pub on_ground: bool,
    pub is_fall_flying: bool,
    pub is_in_water: bool,
    pub is_passenger: bool,
    pub has_levitation: bool,
    pub chest_can_elytra_fly: bool,
}

/// Result of `ClientMixinHooks.checkFlight` + `MixinLocalPlayer.caelus$affixEmptyStack`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientFlightDecision {
    /// `false` when `TriState::Deny` forces the chest stack to `ItemStack.EMPTY` in `LocalPlayer.aiStep`.
    pub allow_vanilla_chest_check: bool,
    /// `true` when `LocalPlayer.startFallFlying()` should be invoked immediately.
    pub start_fall_flying: bool,
    /// `true` when `CPacketFlight` (`caelus:flight`) should be sent to the server.
    pub send_flight_packet: bool,
}

/// Result of `CPacketFlight.handle(ServerPlayer)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlightPacketOutcome {
    pub stopped_fall_flying: bool,
    pub started_fall_flying: bool,
}

/// Cancellable client-side cape render event matching `com.illusivesoulworks.caelus.api.RenderCapeEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderCapeEvent {
    pub player_id: u64,
    canceled: bool,
}

impl RenderCapeEvent {
    pub const fn new(player_id: u64) -> Self {
        Self {
            player_id,
            canceled: false,
        }
    }

    pub const fn is_canceled(&self) -> bool {
        self.canceled
    }

    pub fn set_canceled(&mut self, canceled: bool) {
        self.canceled = canceled;
    }
}

/// Listener callback for [`RenderCapeEvent`].
pub type RenderCapeListener = Arc<dyn Fn(&mut RenderCapeEvent) + Send + Sync>;

/// Standalone runtime state for `caelus:fall_flying` entity attributes and cape listeners.
#[derive(Default)]
pub struct CaelusRuntime {
    entities: BTreeMap<u64, AttributeInstance>,
    cape_listeners: Vec<RenderCapeListener>,
}

impl CaelusRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches the default `caelus:fall_flying` attribute (`0.1`, range `[0.0, 1.0]`) to a living entity,
    /// matching `CaelusNeoForgeMod.attributeSetup`.
    pub fn attach_default_attribute(&mut self, entity_id: u64) -> &mut AttributeInstance {
        self.entities
            .entry(entity_id)
            .or_insert_with(|| AttributeInstance::new(FALL_FLYING_ATTRIBUTE))
    }

    pub fn attribute(&self, entity_id: u64) -> Option<&AttributeInstance> {
        self.entities.get(&entity_id)
    }

    pub fn attribute_mut(&mut self, entity_id: u64) -> Option<&mut AttributeInstance> {
        self.entities.get_mut(&entity_id)
    }

    pub fn remove_entity(&mut self, entity_id: u64) -> bool {
        self.entities.remove(&entity_id).is_some()
    }

    pub fn clear_entities(&mut self) {
        self.entities.clear();
    }

    pub fn clear_all(&mut self) {
        self.entities.clear();
        self.cape_listeners.clear();
    }

    /// Maps an evaluated `caelus:fall_flying` attribute value to [`TriState`]:
    /// `>= 1.0 => Allow`, `0.0 < val < 1.0 => Default`, `<= 0.0 => Deny`.
    pub fn can_fall_fly_value(val: f64) -> TriState {
        if val >= 1.0 {
            TriState::Allow
        } else if val > 0.0 {
            TriState::Default
        } else {
            TriState::Deny
        }
    }

    /// Mirrors `CaelusApiImpl.canFallFly(LivingEntity)`.
    pub fn can_fall_fly(&self, entity_id: u64, chest_can_elytra_fly: bool) -> TriState {
        if let Some(attribute) = self.entities.get(&entity_id) {
            return Self::can_fall_fly_value(attribute.value());
        }
        if chest_can_elytra_fly {
            TriState::Allow
        } else {
            TriState::Default
        }
    }

    /// Mirrors `CaelusApiImpl.canFallFly(LivingEntity, boolean checkDefaults)`.
    pub fn can_fall_fly_with_defaults(
        &self,
        entity_id: u64,
        chest_can_elytra_fly: bool,
        check_defaults: bool,
    ) -> bool {
        let state = self.can_fall_fly(entity_id, chest_can_elytra_fly);
        if check_defaults {
            state != TriState::Deny
        } else {
            state == TriState::Allow
        }
    }

    /// Mirrors `CaelusEvents.livingTick(LivingEntity)`:
    /// removes `caelus:elytra`, then re-adds it as a transient modifier if the chest stack can elytra fly.
    pub fn living_tick(&mut self, entity_id: u64, chest_can_elytra_fly: bool) {
        if let Some(attribute) = self.entities.get_mut(&entity_id) {
            let modifier = elytra_modifier();
            attribute.remove_modifier(&modifier.id);
            if chest_can_elytra_fly && !attribute.has_modifier(&modifier.id) {
                attribute.add_transient_modifier(modifier);
            }
        }
    }

    /// Mirrors `MixinHooks.canFly(LivingEntity, boolean oldFlag, boolean newFlag)`.
    pub fn can_fly_mixin_hook(
        &self,
        entity_id: u64,
        state: &EntityFlightState,
        old_flag: bool,
        new_flag: bool,
    ) -> bool {
        match self.can_fall_fly(entity_id, state.chest_can_elytra_fly) {
            TriState::Deny => false,
            TriState::Default => new_flag,
            TriState::Allow => {
                !state.on_ground && !state.is_passenger && !state.has_levitation && old_flag
            }
        }
    }

    /// Mirrors `ClientMixinHooks.checkFlight()` and `MixinLocalPlayer.caelus$affixEmptyStack`.
    pub fn check_client_flight(
        &self,
        entity_id: u64,
        state: &EntityFlightState,
    ) -> ClientFlightDecision {
        let flag = self.can_fall_fly(entity_id, state.chest_can_elytra_fly);
        if flag == TriState::Deny {
            return ClientFlightDecision {
                allow_vanilla_chest_check: false,
                start_fall_flying: false,
                send_flight_packet: false,
            };
        }

        let start = !state.on_ground
            && !state.is_fall_flying
            && !state.is_in_water
            && !state.has_levitation
            && flag == TriState::Allow;

        ClientFlightDecision {
            allow_vanilla_chest_check: true,
            start_fall_flying: start,
            send_flight_packet: start,
        }
    }

    /// Mirrors `CPacketFlight.handle(ServerPlayer)`.
    pub fn handle_flight_packet(
        &self,
        entity_id: u64,
        state: &EntityFlightState,
    ) -> FlightPacketOutcome {
        let started = !state.on_ground
            && !state.is_fall_flying
            && !state.is_in_water
            && !state.has_levitation
            && self.can_fall_fly(entity_id, state.chest_can_elytra_fly) != TriState::Deny;

        FlightPacketOutcome {
            stopped_fall_flying: true,
            started_fall_flying: started,
        }
    }

    pub fn register_render_cape_listener(&mut self, listener: RenderCapeListener) {
        self.cape_listeners.push(listener);
    }

    /// Mirrors `ClientMixinHooks.canRenderCape(Player)` / `CaelusNeoForge.canRenderCape(Player)`.
    pub fn can_render_cape(&self, player_id: u64) -> bool {
        let mut event = RenderCapeEvent::new(player_id);
        for listener in &self.cape_listeners {
            listener(&mut event);
        }
        !event.is_canceled()
    }
}

static GLOBAL_RUNTIME: OnceLock<Mutex<CaelusRuntime>> = OnceLock::new();

fn global_runtime() -> &'static Mutex<CaelusRuntime> {
    GLOBAL_RUNTIME.get_or_init(|| Mutex::new(CaelusRuntime::new()))
}

/// Global facade mirroring `com.illusivesoulworks.caelus.api.CaelusApi.getInstance()`.
pub struct CaelusApi;

impl CaelusApi {
    pub const fn mod_id() -> &'static str {
        ids::MOD_ID
    }

    pub const fn fall_flying_attribute() -> RangedAttribute {
        fall_flying_attribute()
    }

    pub fn elytra_modifier() -> AttributeModifier {
        elytra_modifier()
    }

    pub fn attach_default_attribute(entity_id: u64) {
        if let Ok(mut rt) = global_runtime().lock() {
            rt.attach_default_attribute(entity_id);
        }
    }

    pub fn add_transient_modifier(entity_id: u64, modifier: AttributeModifier) -> bool {
        global_runtime()
            .lock()
            .map(|mut rt| {
                rt.attach_default_attribute(entity_id)
                    .add_transient_modifier(modifier)
            })
            .unwrap_or(false)
    }

    pub fn add_permanent_modifier(entity_id: u64, modifier: AttributeModifier) -> bool {
        global_runtime()
            .lock()
            .map(|mut rt| {
                rt.attach_default_attribute(entity_id)
                    .add_permanent_modifier(modifier)
            })
            .unwrap_or(false)
    }

    pub fn remove_modifier(entity_id: u64, modifier_id: &str) -> bool {
        global_runtime()
            .lock()
            .ok()
            .and_then(|mut rt| {
                rt.attribute_mut(entity_id)
                    .and_then(|attr| attr.remove_modifier(modifier_id))
            })
            .is_some()
    }

    pub fn can_fall_fly(entity_id: u64, chest_can_elytra_fly: bool) -> TriState {
        global_runtime()
            .lock()
            .map(|rt| rt.can_fall_fly(entity_id, chest_can_elytra_fly))
            .unwrap_or(TriState::Default)
    }

    pub fn can_fall_fly_with_defaults(
        entity_id: u64,
        chest_can_elytra_fly: bool,
        check_defaults: bool,
    ) -> bool {
        global_runtime()
            .lock()
            .map(|rt| rt.can_fall_fly_with_defaults(entity_id, chest_can_elytra_fly, check_defaults))
            .unwrap_or(check_defaults)
    }

    pub fn living_tick(entity_id: u64, chest_can_elytra_fly: bool) {
        if let Ok(mut rt) = global_runtime().lock() {
            rt.living_tick(entity_id, chest_can_elytra_fly);
        }
    }

    pub fn can_fly_mixin_hook(
        entity_id: u64,
        state: &EntityFlightState,
        old_flag: bool,
        new_flag: bool,
    ) -> bool {
        global_runtime()
            .lock()
            .map(|rt| rt.can_fly_mixin_hook(entity_id, state, old_flag, new_flag))
            .unwrap_or(new_flag)
    }

    pub fn check_client_flight(
        entity_id: u64,
        state: &EntityFlightState,
    ) -> ClientFlightDecision {
        global_runtime()
            .lock()
            .map(|rt| rt.check_client_flight(entity_id, state))
            .unwrap_or(ClientFlightDecision {
                allow_vanilla_chest_check: true,
                start_fall_flying: false,
                send_flight_packet: false,
            })
    }

    pub fn handle_flight_packet(
        entity_id: u64,
        state: &EntityFlightState,
    ) -> FlightPacketOutcome {
        global_runtime()
            .lock()
            .map(|rt| rt.handle_flight_packet(entity_id, state))
            .unwrap_or(FlightPacketOutcome {
                stopped_fall_flying: true,
                started_fall_flying: false,
            })
    }

    pub fn register_render_cape_listener(listener: RenderCapeListener) {
        if let Ok(mut rt) = global_runtime().lock() {
            rt.register_render_cape_listener(listener);
        }
    }

    pub fn can_render_cape(player_id: u64) -> bool {
        global_runtime()
            .lock()
            .map(|rt| rt.can_render_cape(player_id))
            .unwrap_or(true)
    }

    pub fn remove_entity(entity_id: u64) -> bool {
        global_runtime()
            .lock()
            .map(|mut rt| rt.remove_entity(entity_id))
            .unwrap_or(false)
    }

    pub fn clear_entities() {
        if let Ok(mut rt) = global_runtime().lock() {
            rt.clear_entities();
        }
    }
}
