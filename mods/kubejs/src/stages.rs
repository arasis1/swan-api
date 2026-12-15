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
    change_detached(tags, key, true, |added| send_change(host, id, key, added))
}

/// Remove from the captured player's tags, even if its UUID is online again.
pub fn remove_detached(
    host: &mut dyn ServerHost,
    id: u128,
    tags: &mut Vec<String>,
    key: &str,
) -> bool {
    change_detached(tags, key, false, |added| send_change(host, id, key, added))
}

fn change_detached(tags: &mut Vec<String>, key: &str, added: bool, notify: impl FnOnce(bool)) -> bool {
    if added {
        if tags.len() >= 1024 || tags.iter().any(|tag| tag == key) {
            return false;
        }
        tags.push(key.to_owned());
    } else {
        let Some(index) = tags.iter().position(|tag| tag == key) else { return false };
        tags.remove(index);
    }
    notify(added);
    true
}

#[test]
fn detached_changes_notify_only_on_set_changes() {
    let mut tags: Vec<_> = (0..1024).map(|n| n.to_string()).collect();
    let mut changes = Vec::new();
    let mut notify = |added| changes.push(added);
    assert!(!change_detached(&mut tags, "extra", true, &mut notify));
    assert!(change_detached(&mut tags, "1", false, &mut notify));
    assert_eq!(&tags[..2], ["0", "2"]);
    assert!(!change_detached(&mut tags, "1", false, &mut notify));
    assert!(!change_detached(&mut tags, "2", true, &mut notify));
    assert!(change_detached(&mut tags, "1", true, &mut notify));
    assert_eq!(tags.len(), 1024);
    assert_eq!(changes, [false, true]);
}
