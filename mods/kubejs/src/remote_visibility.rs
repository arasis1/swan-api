use super::Game;
use horizon_client::raw_payloads::{Body, Endpoint, Incoming};
use horizon_protocol::payload_negotiation::Phase;
use std::sync::Arc;

// A deferred payload must resolve its target again on each delivery attempt.
pub fn visible_target(game: &Game<'_>, endpoint: &Endpoint, incoming: &Incoming) -> Option<(u128, u32)> {
    if !matches!(incoming.id.0.as_str(), "kubejs:add_stage" | "kubejs:remove_stage") {
        return None;
    }
    let Body::Payload(bytes) = &incoming.body else { return None };
    if incoming.epoch.phase != Phase::Play
        || !incoming.epoch.active()
        || !Arc::ptr_eq(&endpoint.transport().epoch()?, &incoming.epoch)
    {
        return None;
    }

    // UUIDUtil writes two big-endian longs. The receiver alone decodes the key.
    let uuid = u128::from_be_bytes(bytes.0.get(..16)?.try_into().ok()?);
    let remote = game.remote.as_ref()?;
    if !remote.has_level() || uuid == remote.profile() {
        return None;
    }
    let entity = remote.player_entity(uuid)?;
    (remote.player_uuid(entity) == Some(uuid)).then_some((uuid, entity))
}
