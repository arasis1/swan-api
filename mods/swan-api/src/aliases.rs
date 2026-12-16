//! Registry-level block and item alias resolution (`old_id -> canonical_id`).
//!
//! Allows mods to publish legacy resource IDs without coupling consumers
//! (such as world migrators or scripting bridges) to mod-specific tables.

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

const MAX_ALIAS_DEPTH: usize = 8;

static BLOCK_ALIASES: OnceLock<RwLock<BTreeMap<String, String>>> = OnceLock::new();
static ITEM_ALIASES: OnceLock<RwLock<BTreeMap<String, String>>> = OnceLock::new();

fn block_aliases() -> &'static RwLock<BTreeMap<String, String>> {
    BLOCK_ALIASES.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn item_aliases() -> &'static RwLock<BTreeMap<String, String>> {
    ITEM_ALIASES.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn is_valid_pair(old_id: &str, canonical_id: &str) -> bool {
    !old_id.trim().is_empty() && !canonical_id.trim().is_empty() && old_id != canonical_id
}

fn register_in(lock: &RwLock<BTreeMap<String, String>>, old_id: String, canonical_id: String) {
    if !is_valid_pair(&old_id, &canonical_id) {
        return;
    }
    let mut map = lock.write().unwrap_or_else(|poisoned| poisoned.into_inner());
    map.insert(old_id, canonical_id);
}

fn resolve_in(lock: &RwLock<BTreeMap<String, String>>, id: &str) -> Option<String> {
    if id.trim().is_empty() {
        return None;
    }
    let map = lock.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut current = id;
    let mut visited = Vec::with_capacity(MAX_ALIAS_DEPTH + 1);
    visited.push(current);

    for _ in 0..MAX_ALIAS_DEPTH {
        let Some(next) = map.get(current) else {
            return if visited.len() > 1 {
                Some(current.to_owned())
            } else {
                None
            };
        };
        if visited.contains(&next.as_str()) {
            return None;
        }
        visited.push(next.as_str());
        current = next.as_str();
    }

    if map.contains_key(current) {
        None
    } else {
        Some(current.to_owned())
    }
}

fn snapshot_in(lock: &RwLock<BTreeMap<String, String>>) -> BTreeMap<String, String> {
    lock.read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Register a legacy block ID alias pointing to its canonical block ID.
///
/// Empty IDs and self-aliases (`old_id == canonical_id`) are ignored.
pub fn register_block_alias(old_id: impl Into<String>, canonical_id: impl Into<String>) {
    register_in(block_aliases(), old_id.into(), canonical_id.into());
}

/// Register a legacy item ID alias pointing to its canonical item ID.
///
/// Empty IDs and self-aliases (`old_id == canonical_id`) are ignored.
pub fn register_item_alias(old_id: impl Into<String>, canonical_id: impl Into<String>) {
    register_in(item_aliases(), old_id.into(), canonical_id.into());
}

/// Register the same legacy ID alias for both blocks and items.
///
/// Empty IDs and self-aliases (`old_id == canonical_id`) are ignored.
pub fn register_block_and_item_alias(old_id: impl Into<String>, canonical_id: impl Into<String>) {
    let old_id = old_id.into();
    let canonical_id = canonical_id.into();
    if !is_valid_pair(&old_id, &canonical_id) {
        return;
    }
    register_in(block_aliases(), old_id.clone(), canonical_id.clone());
    register_in(item_aliases(), old_id, canonical_id);
}

/// Resolve a block ID through registered block aliases.
///
/// Follows chained aliases up to depth 8. Returns `None` if `id` is not
/// aliased, if a cycle is detected, or if the chain exceeds depth 8.
pub fn resolve_block(id: &str) -> Option<String> {
    resolve_in(block_aliases(), id)
}

/// Resolve an item ID through registered item aliases.
///
/// Follows chained aliases up to depth 8. Returns `None` if `id` is not
/// aliased, if a cycle is detected, or if the chain exceeds depth 8.
pub fn resolve_item(id: &str) -> Option<String> {
    resolve_in(item_aliases(), id)
}

/// Return a cloned snapshot of all registered block aliases.
pub fn snapshot_block_aliases() -> BTreeMap<String, String> {
    snapshot_in(block_aliases())
}

/// Return a cloned snapshot of all registered item aliases.
pub fn snapshot_item_aliases() -> BTreeMap<String, String> {
    snapshot_in(item_aliases())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_and_resolve_block_and_item_independently() {
        register_block_alias("test_indep:old_block", "test_indep:new_block");
        register_item_alias("test_indep:old_item", "test_indep:new_item");

        assert_eq!(
            resolve_block("test_indep:old_block").as_deref(),
            Some("test_indep:new_block")
        );
        assert_eq!(resolve_item("test_indep:old_block"), None);

        assert_eq!(
            resolve_item("test_indep:old_item").as_deref(),
            Some("test_indep:new_item")
        );
        assert_eq!(resolve_block("test_indep:old_item"), None);
        assert_eq!(resolve_block("test_indep:unknown"), None);
        assert_eq!(resolve_item("test_indep:unknown"), None);
    }

    #[test]
    fn register_block_and_item_alias_populates_both() {
        register_block_and_item_alias("test_both:legacy", "test_both:canonical");

        assert_eq!(
            resolve_block("test_both:legacy").as_deref(),
            Some("test_both:canonical")
        );
        assert_eq!(
            resolve_item("test_both:legacy").as_deref(),
            Some("test_both:canonical")
        );
    }

    #[test]
    fn ignores_empty_and_self_aliases() {
        register_block_alias("", "test_invalid:canonical");
        register_block_alias("   ", "test_invalid:canonical");
        register_block_alias("test_invalid:empty_target", "");
        register_block_alias("test_invalid:whitespace_target", "   ");
        register_block_alias("test_invalid:self_block", "test_invalid:self_block");

        register_item_alias("", "test_invalid:canonical");
        register_item_alias("test_invalid:empty_item_target", "");
        register_item_alias("test_invalid:self_item", "test_invalid:self_item");

        register_block_and_item_alias("test_invalid:self_both", "test_invalid:self_both");
        register_block_and_item_alias("", "test_invalid:canonical");

        assert_eq!(resolve_block(""), None);
        assert_eq!(resolve_block("   "), None);
        assert_eq!(resolve_block("test_invalid:empty_target"), None);
        assert_eq!(resolve_block("test_invalid:whitespace_target"), None);
        assert_eq!(resolve_block("test_invalid:self_block"), None);
        assert_eq!(resolve_item("test_invalid:empty_item_target"), None);
        assert_eq!(resolve_item("test_invalid:self_item"), None);
        assert_eq!(resolve_block("test_invalid:self_both"), None);
        assert_eq!(resolve_item("test_invalid:self_both"), None);
    }

    #[test]
    fn resolves_chained_aliases_up_to_depth_8() {
        for i in 0..MAX_ALIAS_DEPTH {
            register_block_alias(
                format!("test_chain:b{i}"),
                format!("test_chain:b{}", i + 1),
            );
            register_item_alias(
                format!("test_chain:i{i}"),
                format!("test_chain:i{}", i + 1),
            );
        }

        assert_eq!(
            resolve_block("test_chain:b0").as_deref(),
            Some("test_chain:b8")
        );
        assert_eq!(
            resolve_item("test_chain:i0").as_deref(),
            Some("test_chain:i8")
        );

        // A 9-hop chain exceeds MAX_ALIAS_DEPTH and returns None.
        for i in 0..=MAX_ALIAS_DEPTH {
            register_block_alias(
                format!("test_deep:b{i}"),
                format!("test_deep:b{}", i + 1),
            );
        }
        assert_eq!(resolve_block("test_deep:b0"), None);
        assert_eq!(
            resolve_block("test_deep:b1").as_deref(),
            Some("test_deep:b9")
        );
    }

    #[test]
    fn guards_against_direct_and_indirect_cycles() {
        // Direct 2-cycle: a <-> b
        register_block_alias("test_cycle:a", "test_cycle:b");
        register_block_alias("test_cycle:b", "test_cycle:a");
        assert_eq!(resolve_block("test_cycle:a"), None);
        assert_eq!(resolve_block("test_cycle:b"), None);

        // Tail leading into a cycle: entry -> x -> y -> x
        register_item_alias("test_cycle:entry", "test_cycle:x");
        register_item_alias("test_cycle:x", "test_cycle:y");
        register_item_alias("test_cycle:y", "test_cycle:x");
        assert_eq!(resolve_item("test_cycle:entry"), None);
        assert_eq!(resolve_item("test_cycle:x"), None);
    }

    #[test]
    fn snapshots_return_isolated_copies() {
        register_block_alias("test_snap:old_b", "test_snap:new_b");
        register_item_alias("test_snap:old_i", "test_snap:new_i");

        let mut block_snap = snapshot_block_aliases();
        let mut item_snap = snapshot_item_aliases();

        assert_eq!(
            block_snap.get("test_snap:old_b").map(String::as_str),
            Some("test_snap:new_b")
        );
        assert_eq!(
            item_snap.get("test_snap:old_i").map(String::as_str),
            Some("test_snap:new_i")
        );

        // Mutating the snapshot must not affect global storage.
        block_snap.insert("test_snap:injected_b".into(), "test_snap:x".into());
        item_snap.insert("test_snap:injected_i".into(), "test_snap:y".into());
        assert_eq!(resolve_block("test_snap:injected_b"), None);
        assert_eq!(resolve_item("test_snap:injected_i"), None);
    }
}
