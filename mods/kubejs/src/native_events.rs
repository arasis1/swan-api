//! NativeEvents.onEvent uses the NeoForge event bus, independently of the
//! ItemEvents target chain. Prepare closures once, then publish with recipes.
use crate::recipes::{Globals, listeners::{Binding, Function, Registration}};
use mod_api::{EntityInteractEvent, InteractionResult, LegacyRandom, PlayerRef, RandomSource, ServerHost};
use std::{hash::{BuildHasher, Hasher, RandomState}, sync::{Arc, LazyLock, Mutex}};

use std::collections::{BTreeMap, HashSet};
use crate::server_events::Program;

/// A mod owns one Java event class and compiles each server callback into P.
/// Register a static descriptor before server script discovery. The caller
/// supplies the live event borrow and host access at dispatch time.
pub struct Event<P> {
    pub owner: &'static str,
    pub class: &'static str,
    pub compile: fn(&str, &Globals, &Function) -> Result<P, String>,
}

trait Provider: Sync {
    fn owner(&self) -> &'static str;
    fn compile(&self, path: &str, globals: &Globals, callback: &Function) -> Result<Program, String>;
}

impl<P: Send + Sync + 'static> Provider for Event<P> {
    fn owner(&self) -> &'static str { self.owner }
    fn compile(&self, path: &str, globals: &Globals, callback: &Function) -> Result<Program, String> {
        Ok(Arc::new((self.compile)(path, globals, callback)?))
    }
}

type Providers = BTreeMap<&'static str, &'static dyn Provider>;
static PROVIDERS: Mutex<Providers> = Mutex::new(BTreeMap::new());

impl<P: Send + Sync + 'static> Event<P> {
    pub fn register(&'static self) -> Result<(), String> {
        if self.owner.is_empty() || self.class.trim().is_empty() {
            return Err("missing native event owner or class".into());
        }
        let mut providers = PROVIDERS.lock().unwrap_or_else(|p| p.into_inner());
        let registered = *providers.entry(self.class).or_insert(self);
        if !std::ptr::addr_eq(registered, self) {
            return Err(format!("duplicate NativeEvents provider for {}", self.class));
        }
        Ok(())
    }

    /// NeoForge checks receiveCanceled=false once per (class, priority) wrapper.
    /// Listeners.accept then delivers the same mutable event to the whole group.
    pub fn dispatch<E: ?Sized>(&'static self, event: &mut E, mut canceled: impl FnMut(&E) -> bool,
        mut invoke: impl FnMut(&P, &mut E)) -> usize
    {
        let Some(group) = crate::level_calls::native_group(self.class) else { return 0 };
        if !std::ptr::addr_eq(group.provider, self) { return 0; }
        let mut delivered = 0;
        for programs in group.programs.values() {
            if canceled(event) { continue; }
            for program in programs {
                invoke(program.downcast_ref::<P>().expect("native event compiler type"), event);
                delivered += 1;
            }
        }
        delivered
    }
}

// Declaration order is the NeoForge bus order, independent of script priority.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Priority { Highest, High, #[default] Normal, Low, Lowest }

pub(crate) struct Group {
    provider: &'static dyn Provider,
    programs: BTreeMap<Priority, Vec<Program>>,
}
pub(crate) type Groups = BTreeMap<&'static str, Arc<Group>>;

#[derive(Default)]
pub(crate) struct Routes(Providers);

pub(crate) fn routes(loaded: Option<&HashSet<String>>) -> Routes {
    let providers = PROVIDERS.lock().unwrap_or_else(|p| p.into_inner());
    Routes(providers.iter().filter(|(_, p)| loaded.is_some_and(|ids| ids.contains(p.owner())))
        .map(|(&class, &provider)| (class, provider)).collect())
}

impl Routes {
    pub fn is_empty(&self) -> bool { self.0.is_empty() }
    pub fn contains(&self, class: &str) -> bool { self.0.contains_key(class) }

    pub fn bind(&self, groups: &mut Groups, class: &str, priority: Priority, path: &str, line: usize,
        globals: &Globals, callback: &Function) -> Result<(), String>
    {
        let Some((&key, &provider)) = self.0.get_key_value(class) else {
            return Err(format!("{path}:{line}: unbound native event {class}"));
        };
        let program = provider.compile(path, globals, callback)
            .map_err(|e| format!("{path}:{line}: {class}: {e}"))?;
        let group = groups.entry(key).or_insert_with(|| Arc::new(Group { provider, programs: BTreeMap::new() }));
        Arc::get_mut(group).expect("unpublished group").programs.entry(priority).or_default().push(program);
        Ok(())
    }
}

const INTERACT: &str = "net.neoforged.neoforge.event.entity.player.PlayerInteractEvent$EntityInteract";

// UtilsJS.RANDOM is created once per process. Each script's .fork() gets
// its own LegacyRandom. Do not advance the world's RNG or Math.random().
static UTILS: LazyLock<Mutex<LegacyRandom>> = LazyLock::new(|| {
    let seed = RandomState::new().build_hasher().finish();
    Mutex::new(LegacyRandom::new(seed as i64))
});

pub type Interaction = Arc<dyn Fn(&mut dyn ServerHost, PlayerRef, &EntityInteractEvent<'_>,
    &Mutex<LegacyRandom>) -> Result<Option<InteractionResult>, String> + Send + Sync>;
type Compiler = fn(&str, i32, &str, &Function, &Globals) -> Result<Option<Interaction>, String>;
static COMPILERS: Mutex<Vec<(&'static str, Compiler)>> = Mutex::new(Vec::new());

pub fn register_forked_interaction(owner: &'static str, compiler: Compiler) {
    let mut compilers = COMPILERS.lock().unwrap();
    compilers.retain(|(key, _)| *key != owner);
    compilers.push((owner, compiler));
}

const EXPIRED: &str = "net.neoforged.neoforge.event.entity.living.MobEffectEvent$Expired";
pub type OnExpiry = fn(&dyn mod_api::Host, &mod_api::MobEffectExpiredEvent);
type ExpiryCompiler = fn(&str, i32, &Function) -> Option<OnExpiry>;
static EXPIRY: Mutex<Vec<(&'static str, ExpiryCompiler)>> = Mutex::new(Vec::new());

pub fn register_expiry(owner: &'static str, compiler: ExpiryCompiler) {
    let mut compilers = EXPIRY.lock().unwrap();
    compilers.retain(|(key, _)| *key != owner);
    compilers.push((owner, compiler));
}

pub(crate) fn bind_expiry(path: &str, priority: i32, class: &str, callback: &Function)
    -> Result<Option<OnExpiry>, String>
{
    if class != EXPIRED { return Ok(None); }
    let compilers = EXPIRY.lock().unwrap().clone();
    let mut handlers = compilers.iter().filter_map(|(_, compile)| compile(path, priority, callback));
    let handler = handlers.next();
    if handlers.next().is_some() { return Err(format!("multiple NativeEvents consumers for {class}")); }
    Ok(handler)
}

pub(crate) struct Handler {
    pub(crate) priority: Priority,
    random: Mutex<LegacyRandom>,
    interact: Interaction,
}

/// Claim the initializer and its immediate consumer as one operation.
/// An unsupported body must never admit the declaration on its own.
pub(crate) fn bind(path: &str, priority: i32, name: &str, next: Option<&Binding>,
    globals: &Globals) -> Result<Option<Handler>, String>
{
    let Some(Binding { registration: Registration::Native { class, callback }, native_priority, .. }) = next
        else { return Ok(None) };
    if class != INTERACT { return Ok(None); }
    let compilers = COMPILERS.lock().unwrap().clone();
    let mut matched = None;
    for (_, compile) in compilers {
        if let Some(consumer) = compile(path, priority, name, callback, globals)? {
            if matched.replace(consumer).is_some() {
                return Err(format!("multiple NativeEvents consumers for {class}"));
            }
        }
    }
    Ok(matched.map(|interact| Handler {
        priority: *native_priority,
        random: Mutex::new(UTILS.lock().unwrap().fork()), interact,
    }))
}

pub(crate) fn dispatch(handlers: &[Handler], host: &mut dyn ServerHost, player: PlayerRef,
    event: &EntityInteractEvent<'_>) -> Option<InteractionResult>
{
    deliver(handlers, |handler| handler.priority, |handler| {
        match (handler.interact)(host, player, event, &handler.random) {
            Ok(result) => result,
            Err(e) => {
                eprintln!("[KubeJS] {INTERACT}: {e}");
                None
            }
        }
    })
}

// NativeEventWrapper.Listeners.accept runs every sibling. Some sets the
// cancellation result, None leaves it untouched. Only the next wrapper
// observes receiveCanceled=false. Input is stably sorted before publication.
fn deliver<T, R>(handlers: &[T], priority: impl Fn(&T) -> Priority,
    mut invoke: impl FnMut(&T) -> Option<R>) -> Option<R>
{
    for group in handlers.chunk_by(|a, b| priority(a) == priority(b)) {
        let mut canceled = None;
        for handler in group {
            if let Some(result) = invoke(handler) { canceled = Some(result); }
        }
        if canceled.is_some() { return canceled; }
    }
    None
}

#[test]
fn cancellation_result_is_shared_until_the_next_priority() {
    use Priority::*;
    let handlers = [(Highest, None), (High, Some(1)), (High, Some(2)),
        (High, None), (Normal, Some(3)), (Lowest, None)];
    let mut calls = 0;
    let result = deliver(&handlers, |h| h.0, |h| { calls += 1; h.1 });
    assert_eq!((calls, result), (4, Some(2)));
    assert_eq!(deliver(&handlers, |h| h.0, |_| None::<u8>), None);
}
