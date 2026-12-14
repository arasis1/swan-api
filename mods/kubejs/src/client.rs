//! Client replicas. A server recipient list does not establish level visibility.
use mod_api::{ClientHost, PlayerRef};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

static LOCAL: Mutex<Option<(PlayerRef, Stages)>> = Mutex::new(None);
static OTHERS: Mutex<BTreeMap<u32, (u128, Stages)>> = Mutex::new(BTreeMap::new());

thread_local! {
    // Set only while the native receiver handles one visible player's delta.
    static VISIBLE: Cell<Option<(u128, u32)>> = const { Cell::new(None) };
}

/// The native helper checked this UUID in the receiver's current level.
pub fn with_visible<T>(uuid: u128, entity: u32, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<(u128, u32)>);
    impl Drop for Restore {
        fn drop(&mut self) { VISIBLE.set(self.0); }
    }
    let _restore = Restore(VISIBLE.replace(Some((uuid, entity))));
    run()
}

pub fn forget_entity(entity: u32) {
    OTHERS.lock().expect("remote stages").remove(&entity);
}

fn change_visible(id: u128, key: String, added: bool) {
    let Some((_, entity)) = VISIBLE.take().filter(|(uuid, _)| *uuid == id) else { return };
    let mut others = OTHERS.lock().expect("remote stages");
    let row = others.entry(entity).or_insert_with(|| (id, Stages::default()));
    if row.0 != id { *row = (id, Stages::default()); }
    row.1.change(key, added);
}

pub(crate) fn replace(host: &dyn ClientHost, keys: Vec<String>) {
    let Some(player) = host.local_player() else { return };
    let stages = Stages::from_keys(keys);
    *LOCAL.lock().expect("client stages") = Some((player, stages));
}

pub(crate) fn change(host: &dyn ClientHost, id: u128, key: String, added: bool) {
    let Some(player) = host.local_player() else { return };
    if player.uuid() != id {
        change_visible(id, key, added);
        return;
    }
    let mut local = LOCAL.lock().expect("client stages");
    if local.as_ref().is_none_or(|(owner, _)| *owner != player) {
        *local = Some((player, Stages::default()));
    }
    if let Some((_, stages)) = local.as_mut() {
        stages.change(key, added);
    }
}

// Same-level respawns can reuse PlayerRef, but leave other entities intact.
pub(crate) fn reset_local() {
    *LOCAL.lock().expect("client stages") = None;
}

pub(crate) fn reset() {
    reset_local();
    OTHERS.lock().expect("remote stages").clear();
}

/// None if this connection has received no data for the current player object.
pub fn has(host: &dyn ClientHost, id: u128, key: &str) -> Option<bool> {
    let player = host.local_player()?;
    if player.uuid() != id {
        let others = OTHERS.lock().expect("remote stages");
        return others.values().find(|(uuid, _)| *uuid == id)
            .map(|(_, stages)| stages.keys.contains(key));
    }
    let local = LOCAL.lock().expect("client stages");
    let (owner, stages) = local.as_ref()?;
    (*owner == player).then(|| stages.keys.contains(key))
}

#[derive(Default)]
struct Stages {
    keys: BTreeSet<String>,
}

impl Stages {
    fn from_keys(keys: Vec<String>) -> Self {
        // TagWrapperStages.replace uses Set.clear/addAll, even for an empty list.
        Self { keys: keys.into_iter().collect() }
    }

    fn change(&mut self, key: String, added: bool) {
        if added {
            // Only individual Entity.addTag calls apply the vanilla limit.
            if self.keys.len() < 1024 {
                self.keys.insert(key);
            }
        } else {
            self.keys.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_delta_requires_a_live_match_and_never_crosses_replacement() {
        change_visible(12, "early".into(), true);
        with_visible(13, 8, || change_visible(12, "wrong".into(), true));
        with_visible(12, 8, || change_visible(12, "seen".into(), true));
        change_visible(12, "late".into(), true);
        reset_local();
        assert_eq!(OTHERS.lock().unwrap()[&8].1.keys, BTreeSet::from(["seen".into()]));
        forget_entity(8);
        with_visible(12, 8, || change_visible(12, "new".into(), true));
        assert_eq!(OTHERS.lock().unwrap()[&8].1.keys, BTreeSet::from(["new".into()]));
        reset();
        assert!(OTHERS.lock().unwrap().is_empty());
    }

    #[test]
    fn full_and_incremental_updates_keep_exact_keys_in_arrival_order() {
        let mut stages = Stages::from_keys(vec!["A".into(), "A".into(), " a ".into()]);
        assert_eq!(stages.keys.len(), 2);
        stages.change("A".into(), false);
        stages.change("A".into(), false);
        stages.change("A".into(), true);
        assert!(stages.keys.contains("A") && stages.keys.contains(" a "));
        assert!(!stages.keys.contains("a"));
        stages = Stages::from_keys(Vec::new());
        assert!(stages.keys.is_empty());
    }

    #[test]
    fn full_sync_bypasses_only_the_single_add_limit() {
        let mut stages = Stages::from_keys((0..1025).map(|i| i.to_string()).collect());
        assert_eq!(stages.keys.len(), 1025);
        stages.change("0".into(), false);
        stages.change("new".into(), true);
        assert!(!stages.keys.contains("new"));
        stages.change("1".into(), false);
        stages.change("new".into(), true);
        assert!(stages.keys.contains("new"));
    }
}
