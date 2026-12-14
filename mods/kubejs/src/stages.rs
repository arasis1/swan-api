//! Server-side KubeJS stages backed by the player's entity tags.
use crate::wire::{send_change, send_full};
use mod_api::{PlayerRef, ServerHost};

/// Resolve the current online player at login or respawn, including an empty set.
pub fn sync(host: &mut dyn ServerHost, id: u128) {
    let Some(player) = host.player(id) else { return };
    let Some(keys) = player.entity().tags(host) else { return };
    send_full(host, player, keys);
}

pub fn add(host: &mut dyn ServerHost, player: PlayerRef, key: &str) -> bool {
    if player.is_fake(host) != Some(false) || !player.entity().add_tag(host, key) {
        return false;
    }
    send_change(host, player.uuid(), key, true);
    true
}

pub fn remove(host: &mut dyn ServerHost, player: PlayerRef, key: &str) -> bool {
    if player.is_fake(host) != Some(false) || !player.entity().remove_tag(host, key) {
        return false;
    }
    send_change(host, player.uuid(), key, false);
    true
}

/// A scheduled callback still holds the old player. Only the notification uses its UUID.
pub fn add_detached(
    host: &mut dyn ServerHost,
    id: u128,
    tags: &mut Vec<String>,
    key: &str,
) -> bool {
    if tags.len() >= 1024 || tags.iter().any(|tag| tag == key) {
        return false;
    }
    tags.push(key.to_owned());
    send_change(host, id, key, true);
    true
}
