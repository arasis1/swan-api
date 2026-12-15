//! Horizon 26.3 Rust port of `caelus` (`7.0.1+1.21.1`) — Caelus API.

pub mod api;
pub mod attributes;
pub mod ids;

use mod_api::{
    Hooks, Registrar, RegistrationContext, ServerHost, ServerStartedEvent, ServerStoppingEvent,
};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, _r: &mut dyn Registrar, _cx: &RegistrationContext) {}

    fn server_started(&self, _host: &mut dyn ServerHost, _event: &mut ServerStartedEvent) {
        api::CaelusApi::clear_entities();
    }

    fn server_stopping(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppingEvent) {
        api::CaelusApi::clear_entities();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use crate::api::{
        CaelusApi, CaelusRuntime, ClientFlightDecision, EntityFlightState, FlightPacketOutcome,
        TriState,
    };
    use crate::attributes::{
        AttributeInstance, AttributeModifier, AttributeOperation, elytra_modifier,
        fall_flying_attribute,
    };
    use crate::ids;

    #[test]
    fn ids_attribute_and_assets_match_upstream() {
        assert_eq!(CaelusApi::mod_id(), "caelus");
        assert_eq!(ids::MOD_ID, "caelus");
        assert_eq!(ids::MOD_NAME, "Caelus API");
        assert_eq!(ids::FALL_FLYING_ATTRIBUTE_ID, "caelus:fall_flying");
        assert_eq!(ids::FALL_FLYING_TRANSLATION_KEY, "caelus.fallFlying");
        assert_eq!(
            ids::NETWORKING_FAILED_TRANSLATION_KEY,
            "caelus.networking.failed"
        );
        assert_eq!(ids::ELYTRA_MODIFIER_ID, "caelus:elytra");
        assert_eq!(ids::FLIGHT_PACKET_ID, "caelus:flight");
        assert_eq!(ids::TAGS, &["c:elytra"]);
        assert!(ids::BLOCKS.is_empty());
        assert!(ids::ITEMS.is_empty());

        let attr = fall_flying_attribute();
        assert_eq!(attr.id, "caelus:fall_flying");
        assert_eq!(attr.description_id, "caelus.fallFlying");
        assert!((attr.default_value - 0.1).abs() < f64::EPSILON);
        assert!((attr.min_value - 0.0).abs() < f64::EPSILON);
        assert!((attr.max_value - 1.0).abs() < f64::EPSILON);
        assert!(attr.syncable);

        let elytra = elytra_modifier();
        assert_eq!(elytra.id, "caelus:elytra");
        assert!((elytra.amount - 1.0).abs() < f64::EPSILON);
        assert_eq!(elytra.operation, AttributeOperation::AddValue);

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let en_us = std::fs::read_to_string(manifest_dir.join("assets/caelus/lang/en_us.json"))
            .expect("en_us.json");
        assert!(en_us.contains("\"caelus.fallFlying\": \"Fall Flying\""));
        assert!(en_us.contains("\"caelus.networking.failed\": \"Caelus Networking Failure: %s\""));

        let tag = std::fs::read_to_string(manifest_dir.join("data/c/tags/item/elytra.json"))
            .expect("c:elytra tag");
        assert!(tag.contains("\"minecraft:elytra\""));
        assert!(tag.contains("\"#forge:elytra\""));
    }

    #[test]
    fn attribute_instance_modifier_math_and_clamping() {
        let mut inst = AttributeInstance::new(fall_flying_attribute());
        assert!((inst.value() - 0.1).abs() < 1e-12);

        // AddValue (+1.0) clamps to max 1.0
        assert!(inst.add_transient_modifier(elytra_modifier()));
        assert!(!inst.add_transient_modifier(elytra_modifier()));
        assert!((inst.value() - 1.0).abs() < 1e-12);

        // Removing elytra returns to default 0.1
        assert!(inst.remove_modifier(ids::ELYTRA_MODIFIER_ID).is_some());
        assert!((inst.value() - 0.1).abs() < 1e-12);

        // Negative AddMultipliedTotal (-1.0) forces 0.0 (Deny) even with +1.0 AddValue
        assert!(inst.add_transient_modifier(elytra_modifier()));
        assert!(inst.add_permanent_modifier(AttributeModifier::new(
            "test:grounded",
            -1.0,
            AttributeOperation::AddMultipliedTotal,
        )));
        assert!((inst.value() - 0.0).abs() < 1e-12);

        // AddMultipliedBase scales d0 = base + AddValue
        inst.remove_modifier("test:grounded");
        inst.remove_modifier(ids::ELYTRA_MODIFIER_ID);
        assert!(inst.add_transient_modifier(AttributeModifier::new(
            "test:boost",
            4.0,
            AttributeOperation::AddMultipliedBase,
        )));
        assert!((inst.value() - 0.5).abs() < 1e-12);

        // NaN sanitizes to min_value (0.0)
        assert!((fall_flying_attribute().sanitize_value(f64::NAN) - 0.0).abs() < 1e-12);
    }

    #[test]
    fn tristate_thresholds_fallback_and_living_tick_sync() {
        let mut rt = CaelusRuntime::new();
        let entity_id = 42;

        // Without attribute instance, falls back to chest stack capability
        assert_eq!(rt.can_fall_fly(entity_id, false), TriState::Default);
        assert_eq!(rt.can_fall_fly(entity_id, true), TriState::Allow);
        assert!(rt.can_fall_fly_with_defaults(entity_id, false, true));
        assert!(!rt.can_fall_fly_with_defaults(entity_id, false, false));

        // Attaching default attribute yields 0.1 -> Default
        rt.attach_default_attribute(entity_id);
        assert_eq!(rt.can_fall_fly(entity_id, false), TriState::Default);

        // Equipping elytra on living_tick adds transient caelus:elytra -> Allow
        rt.living_tick(entity_id, true);
        assert_eq!(rt.can_fall_fly(entity_id, true), TriState::Allow);
        assert!(rt.can_fall_fly_with_defaults(entity_id, true, false));

        // Unequipping elytra removes caelus:elytra -> Default
        rt.living_tick(entity_id, false);
        assert_eq!(rt.can_fall_fly(entity_id, false), TriState::Default);

        // Custom modded modifier (e.g., Curios/Relics wing) persists across living_tick
        rt.attribute_mut(entity_id)
            .expect("attr")
            .add_transient_modifier(AttributeModifier::new(
                "curios:angel_wings",
                1.0,
                AttributeOperation::AddValue,
            ));
        rt.living_tick(entity_id, false);
        assert_eq!(rt.can_fall_fly(entity_id, false), TriState::Allow);

        // Explicit deny modifier (-1.0 AddMultipliedTotal) overrides everything
        rt.attribute_mut(entity_id)
            .expect("attr")
            .add_transient_modifier(AttributeModifier::new(
                "test:no_flight",
                -1.0,
                AttributeOperation::AddMultipliedTotal,
            ));
        assert_eq!(rt.can_fall_fly(entity_id, true), TriState::Deny);
        assert!(!rt.can_fall_fly_with_defaults(entity_id, true, true));
        assert!(!rt.can_fall_fly_with_defaults(entity_id, true, false));
    }

    #[test]
    fn mixin_hooks_client_check_and_flight_packet_semantics() {
        let mut rt = CaelusRuntime::new();
        let entity_id = 7;
        rt.attach_default_attribute(entity_id);

        let airborne = EntityFlightState {
            on_ground: false,
            is_fall_flying: false,
            is_in_water: false,
            is_passenger: false,
            has_levitation: false,
            chest_can_elytra_fly: true,
        };

        // Default state delegates MixinHooks.canFly to newFlag and allows vanilla chest check
        assert!(rt.can_fly_mixin_hook(entity_id, &airborne, false, true));
        assert!(!rt.can_fly_mixin_hook(entity_id, &airborne, true, false));
        assert_eq!(
            rt.check_client_flight(entity_id, &airborne),
            ClientFlightDecision {
                allow_vanilla_chest_check: true,
                start_fall_flying: false,
                send_flight_packet: false,
            }
        );

        // Allow state triggers client flight + packet and keeps MixinHooks active while airborne
        rt.living_tick(entity_id, true);
        assert_eq!(
            rt.check_client_flight(entity_id, &airborne),
            ClientFlightDecision {
                allow_vanilla_chest_check: true,
                start_fall_flying: true,
                send_flight_packet: true,
            }
        );
        assert!(rt.can_fly_mixin_hook(entity_id, &airborne, true, false));
        assert!(!rt.can_fly_mixin_hook(entity_id, &airborne, false, true));

        let with_levitation = EntityFlightState {
            has_levitation: true,
            ..airborne
        };
        assert!(!rt.can_fly_mixin_hook(entity_id, &with_levitation, true, true));
        assert_eq!(
            rt.handle_flight_packet(entity_id, &with_levitation),
            FlightPacketOutcome {
                stopped_fall_flying: true,
                started_fall_flying: false,
            }
        );
        assert_eq!(
            rt.handle_flight_packet(entity_id, &airborne),
            FlightPacketOutcome {
                stopped_fall_flying: true,
                started_fall_flying: true,
            }
        );

        // Deny state blocks MixinHooks, suppresses vanilla chest check, and rejects CPacketFlight
        rt.attribute_mut(entity_id)
            .expect("attr")
            .set_base_value(0.0);
        rt.attribute_mut(entity_id)
            .expect("attr")
            .remove_modifier(ids::ELYTRA_MODIFIER_ID);
        assert!(!rt.can_fly_mixin_hook(entity_id, &airborne, true, true));
        assert_eq!(
            rt.check_client_flight(entity_id, &airborne),
            ClientFlightDecision {
                allow_vanilla_chest_check: false,
                start_fall_flying: false,
                send_flight_packet: false,
            }
        );
        assert_eq!(
            rt.handle_flight_packet(entity_id, &airborne),
            FlightPacketOutcome {
                stopped_fall_flying: true,
                started_fall_flying: false,
            }
        );
    }

    #[test]
    fn render_cape_event_and_global_api_facade() {
        let mut rt = CaelusRuntime::new();
        assert!(rt.can_render_cape(100));
        assert!(rt.can_render_cape(200));

        rt.register_render_cape_listener(Arc::new(|event| {
            if event.player_id == 100 {
                event.set_canceled(true);
            }
        }));
        assert!(!rt.can_render_cape(100));
        assert!(rt.can_render_cape(200));

        // Verify global CaelusApi facade lifecycle
        let global_id = 9_999;
        CaelusApi::attach_default_attribute(global_id);
        assert_eq!(CaelusApi::can_fall_fly(global_id, false), TriState::Default);
        assert!(CaelusApi::add_transient_modifier(
            global_id,
            AttributeModifier::new("relics:elytra_cloak", 1.0, AttributeOperation::AddValue),
        ));
        assert_eq!(CaelusApi::can_fall_fly(global_id, false), TriState::Allow);
        assert!(CaelusApi::remove_modifier(global_id, "relics:elytra_cloak"));
        assert_eq!(CaelusApi::can_fall_fly(global_id, false), TriState::Default);
        assert!(CaelusApi::remove_entity(global_id));
    }
}

