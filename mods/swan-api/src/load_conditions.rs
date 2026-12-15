//! Initial recipe-load conditions for the official 11cd game.
//!
//! `content_root_with_conditions` builds the prepared root with the load's
//! registered condition table, but `load_world_rest` hands `initial_sources`
//! and `StationData::from_sources` a fresh `LoadConditions::new(..)` without
//! it. The publisher keeps that table keyed by the exact prepared root it
//! produced; the consumers adopt it only for that exact root.
//!
//! A content root built with registered handlers gets a unique path per build
//! (`resource_root_with_conditions` hashes the build time into its stamp), so
//! the path identifies the generation and separates concurrent or sequential
//! servers and worlds. A code-only, handler-less or feature-flagged build
//! retires any entry for its root instead of publishing; a failed build
//! publishes nothing and leaves unrelated live generations untouched. Nothing
//! here answers a condition: the table's own handlers and the engine's
//! fail-closed evaluation stay in charge.
use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_PUBLISHED: usize = 16;

struct Published {
    root: PathBuf,
    table: Box<dyn Any + Send>,
}

static INITIAL: Mutex<Vec<Published>> = Mutex::new(Vec::new());

fn slot() -> std::sync::MutexGuard<'static, Vec<Published>> {
    INITIAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Publisher side: record the outcome of one content-root build. `fresh` is
/// true only when the build had content, registered handlers, and no world
/// feature flags, the case that yields a world-less initial root unique to
/// this build. A non-fresh `Ok(root)` retires any entry at that path; an
/// `Err(_)` publishes nothing without disturbing other live roots.
#[doc(hidden)]
pub fn __record<T: Any + Send, E>(
    result: &Result<PathBuf, E>,
    fresh: bool,
    table: impl FnOnce() -> T,
) {
    let mut entries = slot();
    match result {
        Ok(root) if fresh => {
            entries.retain(|entry| entry.root != *root);
            if entries.len() >= MAX_PUBLISHED {
                entries.remove(0);
            }
            entries.push(Published {
                root: root.clone(),
                table: Box::new(table()),
            });
        }
        Ok(root) => {
            entries.retain(|entry| entry.root != *root);
        }
        Err(_) => {}
    }
}

/// Consumer side: the table published for exactly `root`, if any. `stock_bare`
/// must be true only when the caller verified that the engine's own view is
/// the unregistered `LoadConditions::new(inventory)` of this root; any other
/// view is left untouched.
#[doc(hidden)]
pub fn __adopt<T: Any + Clone>(root: &Path, stock_bare: bool) -> Option<T> {
    if !stock_bare {
        return None;
    }
    let entries = slot();
    let published = entries.iter().rev().find(|entry| entry.root == root)?;
    published.table.downcast_ref::<T>().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Table(&'static str);

    // Single test exercises all cases serially against the process-global table.
    #[test]
    fn publishes_only_fresh_roots_and_separates_generations() {
        slot().clear();
        let a = PathBuf::from("server-a/.horizon-cache/mod-content/aaaa");
        let b = PathBuf::from("server-b/.horizon-cache/mod-content/bbbb");
        let c = PathBuf::from("server-a/.horizon-cache/mod-content/cccc");
        let ok = |p: &PathBuf| Ok::<_, String>(p.clone());

        // Fresh root: adopted only for that root and only over the bare stock view.
        __record(&ok(&a), true, || Table("a"));
        assert_eq!(__adopt::<Table>(&a, true), Some(Table("a")));
        assert_eq!(__adopt::<Table>(&a, false), None);
        assert_eq!(__adopt::<Table>(&b, true), None);
        // Wrong type never matches.
        assert_eq!(__adopt::<String>(&a, true), None);
        // Repeated reads of the same generation (initial_sources + preload_sync_data) keep it.
        assert_eq!(__adopt::<Table>(&a, true), Some(Table("a")));

        // Another server or generation gets its own root without clobbering server A.
        __record(&ok(&b), true, || Table("b"));
        assert_eq!(__adopt::<Table>(&a, true), Some(Table("a")));
        assert_eq!(__adopt::<Table>(&b, true), Some(Table("b")));

        // Failed build publishes nothing and does not disturb live roots.
        __record(&Err::<PathBuf, _>("refused"), true, || Table("err"));
        assert_eq!(__adopt::<Table>(&a, true), Some(Table("a")));
        assert_eq!(__adopt::<Table>(&b, true), Some(Table("b")));

        // Code-only, handler-less, or feature-flagged build retires only its own path.
        __record(&ok(&a), false, || -> Table { panic!("not fresh") });
        assert_eq!(__adopt::<Table>(&a, true), None);
        assert_eq!(__adopt::<Table>(&b, true), Some(Table("b")));

        // Re-publishing the same path replaces its table cleanly.
        __record(&ok(&b), true, || Table("b2"));
        assert_eq!(__adopt::<Table>(&b, true), Some(Table("b2")));
        assert_eq!(__adopt::<Table>(&c, true), None);

        // Bounded capacity evicts the oldest generation.
        slot().clear();
        for i in 0..=MAX_PUBLISHED {
            let p = PathBuf::from(format!("cache/mod-content/{i:016x}"));
            __record(&ok(&p), true, || i);
        }
        assert_eq!(
            __adopt::<usize>(&PathBuf::from(format!("cache/mod-content/{:016x}", 0)), true),
            None
        );
        assert_eq!(
            __adopt::<usize>(
                &PathBuf::from(format!("cache/mod-content/{:016x}", MAX_PUBLISHED)),
                true
            ),
            Some(MAX_PUBLISHED)
        );
        slot().clear();
    }
}
