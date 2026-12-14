//! A use_hand call's selected provider and checked placement outcome.
//! Feature-specific errors remain in the feature crate.
use std::{cell::RefCell, marker::PhantomData, rc::Rc, sync::RwLock};

#[derive(Clone, Copy)]
pub struct PlacementProvider {
    pub id: &'static str,
    pub item: &'static str,
    pub block: &'static str,
    pub accepts: fn(&mod_api::ItemStack) -> bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterError { InvalidProvider, DuplicateId, RegistryPoisoned }

impl std::fmt::Display for RegisterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidProvider => "placement provider requires qualified id, item and block",
            Self::DuplicateId => "placement provider id already registered",
            Self::RegistryPoisoned => "placement provider registry poisoned",
        })
    }
}
impl std::error::Error for RegisterError {}

static PROVIDERS: RwLock<Vec<PlacementProvider>> = RwLock::new(Vec::new());

/// Opt-in BlockItem.place override for a single-block item. The server still
/// uses its ordinary state_for_placement hook. Client prediction runs the
/// owner's same state rule against a read-only level and a replaceability query.
#[derive(Clone, Copy)]
pub struct Retry {
    /// Called only for a failed first placement, with the original resolved context.
    pub retry: fn(&dyn mod_api::LevelHost, &mod_api::PlacementContext) -> bool,
    pub client_state: fn(
        &dyn mod_api::LevelHost,
        &mod_api::PlacementContext,
        mod_api::BlockState,
        &dyn Fn([i32; 3]) -> bool,
    ) -> Option<mod_api::BlockState>,
    /// Queue the owner's local feedback using the original position and axis.
    pub client_failed: fn(&dyn mod_api::LevelHost, &mod_api::PlacementContext),
}

static RETRIES: RwLock<Vec<(&'static str, Retry)>> = RwLock::new(Vec::new());

pub fn register_retry(item: &'static str, owner: Retry) -> Result<(), RegisterError> {
    if !item.contains(':') || mod_api::Identifier::parse(item).is_err() {
        return Err(RegisterError::InvalidProvider);
    }
    let mut entries = RETRIES.write().map_err(|_| RegisterError::RegistryPoisoned)?;
    if let Some((_, old)) = entries.iter().find(|(id, _)| *id == item) {
        return if std::ptr::fn_addr_eq(old.retry, owner.retry)
            && std::ptr::fn_addr_eq(old.client_state, owner.client_state)
            && std::ptr::fn_addr_eq(old.client_failed, owner.client_failed)
        { Ok(()) } else { Err(RegisterError::DuplicateId) };
    }
    entries.push((item, owner));
    Ok(())
}

#[doc(hidden)]
pub fn __retry(item: &str) -> Option<Retry> {
    RETRIES.read().ok()?.iter().find(|(id, _)| *id == item).map(|(_, owner)| *owner)
}

// The controller guide also calls remote_can_place. Only a real hand click
// may request a retry or produce feedback. Claim it before entering mod code.
thread_local! { static CLICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

#[doc(hidden)]
pub fn __client_click<T>(action: impl FnOnce() -> T) -> T {
    struct Scope(bool);
    impl Drop for Scope {
        fn drop(&mut self) { CLICK.set(self.0); }
    }
    let _scope = Scope(CLICK.replace(true));
    action()
}

#[doc(hidden)]
pub fn __client_retry(item: &str) -> Option<Retry> {
    if !CLICK.replace(false) { return None; }
    __retry(item)
}

pub fn register(provider: PlacementProvider) -> Result<(), RegisterError> {
    if [provider.id, provider.item, provider.block].iter().any(|s| {
        !s.split_once(':').is_some_and(|(namespace, name)| !namespace.is_empty() && !name.is_empty())
    }) { return Err(RegisterError::InvalidProvider); }
    let mut providers = PROVIDERS.write().map_err(|_| RegisterError::RegistryPoisoned)?;
    if let Some(existing) = providers.iter().find(|p| p.id == provider.id) {
        return if existing.item == provider.item && existing.block == provider.block
            && std::ptr::fn_addr_eq(existing.accepts, provider.accepts)
        { Ok(()) } else { Err(RegisterError::DuplicateId) };
    }
    providers.push(provider);
    Ok(())
}

#[derive(Default)]
struct Frame { provider: Option<PlacementProvider>, armed: bool, result: Option<bool> }
thread_local! { static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) }; }

pub fn active() -> bool { FRAMES.with_borrow(|s| s.last().is_some_and(|s| s.provider.is_some())) }

/// Only the native journal calls this, after capturing its before-images.
pub fn arm() {
    FRAMES.with_borrow_mut(|s| {
        if let Some(s) = s.last_mut().filter(|s| s.provider.is_some()) { s.armed = true; }
    });
}

/// Reports outside an armed provider call are ignored; failure is sticky.
pub fn report(success: bool) {
    FRAMES.with_borrow_mut(|s| {
        if let Some(s) = s.last_mut().filter(|s| s.provider.is_some() && s.armed) {
            s.result = Some(s.result.unwrap_or(true) && success);
        }
    });
}

pub fn succeeded() -> bool {
    FRAMES.with_borrow(|s| s.last().is_some_and(|s| s.provider.is_some() && s.armed && s.result == Some(true)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc(hidden)]
pub enum SelectError { Ambiguous, RegistryPoisoned, InvalidStack }

fn snapshot_registry(registry: &RwLock<Vec<PlacementProvider>>) -> Result<Vec<PlacementProvider>, SelectError> {
    registry.read().map(|providers| providers.clone()).map_err(|_| SelectError::RegistryPoisoned)
}

fn select_unique(mut matches: impl Iterator<Item = PlacementProvider>) -> Result<Option<PlacementProvider>, SelectError> {
    let Some(selected) = matches.next() else { return Ok(None); };
    if matches.next().is_some() { Err(SelectError::Ambiguous) } else { Ok(Some(selected)) }
}

/// Native integration only. A predicate runs without holding the registry lock.
/// Only Ok(None) permits ordinary, unguarded placement; errors cancel the use.
#[doc(hidden)]
pub fn __select(item: &str, stack: &mod_api::ItemStack) -> Result<Option<PlacementProvider>, SelectError> {
    let providers = snapshot_registry(&PROVIDERS)?;
    select_unique(providers.into_iter().filter(|p| p.item == item && (p.accepts)(stack)))
}

/// Native integration only; the guard must remain on the entering thread.
#[doc(hidden)]
pub struct CallGuard { depth: usize, _thread: PhantomData<Rc<()>> }

#[doc(hidden)]
pub fn __enter(provider: Option<PlacementProvider>) -> CallGuard {
    let depth = FRAMES.with_borrow_mut(|s| {
        let depth = s.len();
        s.push(Frame { provider, ..Default::default() });
        depth
    });
    CallGuard { depth, _thread: PhantomData }
}

impl Drop for CallGuard {
    fn drop(&mut self) { FRAMES.with_borrow_mut(|s| s.truncate(self.depth)); }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn provider() -> PlacementProvider {
        PlacementProvider { id: "test:provider", item: "test:item", block: "test:block", accepts: |_| true }
    }
    #[test]
    fn unarmed_report_cannot_authorize_a_placement() {
        let _scope = __enter(Some(provider()));
        report(true);
        assert!(active()); assert!(!succeeded());
        arm(); assert!(!succeeded());
        report(true); assert!(succeeded());
    }
    #[test]
    fn a_later_success_cannot_overwrite_failure() {
        let _scope = __enter(Some(provider()));
        arm(); report(true); report(false); report(true);
        assert!(!succeeded());
    }
    #[test]
    fn nested_calls_do_not_report_into_the_outer_call() {
        let _outer = __enter(Some(provider()));
        arm(); report(true);
        { let _inner = __enter(Some(provider())); arm(); report(false); assert!(!succeeded()); }
        assert!(succeeded());
        { let _unselected = __enter(None); arm(); report(true); assert!(!active()); assert!(!succeeded()); }
        assert!(succeeded());
    }
    #[test]
    fn unwind_discards_only_the_panicking_call_frame() {
        let _outer = __enter(Some(provider()));
        arm(); report(true);
        let result = std::panic::catch_unwind(|| {
            let _inner = __enter(Some(provider())); arm(); report(false); panic!("placement panic");
        });
        assert!(result.is_err()); assert!(succeeded());
    }
    #[test]
    fn guard_drop_and_out_of_scope_report_leave_no_authorization() {
        { let _scope = __enter(Some(provider())); arm(); report(true); assert!(succeeded()); }
        arm(); report(true); assert!(!active()); assert!(!succeeded());
    }
    #[test]
    fn registration_is_idempotent_but_rejects_changed_provider_contents() {
        fn other_accepts(_: &mod_api::ItemStack) -> bool { false }
        assert_eq!(register(PlacementProvider { id: "invalid", ..provider() }), Err(RegisterError::InvalidProvider));
        assert_eq!(register(provider()), Ok(()));
        assert_eq!(register(provider()), Ok(()));
        assert_eq!(register(PlacementProvider { item: "test:other", ..provider() }), Err(RegisterError::DuplicateId));
        assert_eq!(register(PlacementProvider { block: "test:other", ..provider() }), Err(RegisterError::DuplicateId));
        assert_eq!(register(PlacementProvider { accepts: other_accepts, ..provider() }), Err(RegisterError::DuplicateId));
        assert_eq!(PROVIDERS.read().unwrap().iter().filter(|p| p.id == provider().id).count(), 1);
    }
    #[test]
    fn selection_distinguishes_no_match_unique_match_and_ambiguity() {
        assert_eq!(select_unique(std::iter::empty()).unwrap().map(|p| p.id), None);
        assert_eq!(select_unique([provider()].into_iter()).unwrap().map(|p| p.id), Some("test:provider"));
        let error = select_unique([provider(), PlacementProvider { id: "test:second", ..provider() }].into_iter()).err();
        assert_eq!(error, Some(SelectError::Ambiguous));
    }
    #[test]
    fn poisoned_registry_is_an_error_not_a_missing_provider() {
        let registry = RwLock::new(vec![provider()]);
        let _ = std::panic::catch_unwind(|| {
            let _guard = registry.write().unwrap();
            panic!("poison test registry");
        });
        assert_eq!(snapshot_registry(&registry).err(), Some(SelectError::RegistryPoisoned));
    }
}
