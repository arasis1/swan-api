//! NativeEvents.onEvent uses the NeoForge event bus, independently of the
//! ItemEvents target chain. Prepare closures once, then publish with recipes.
use crate::recipes::{Globals, listeners::{Binding, Function, Registration}};
use mod_api::{EntityInteractEvent, InteractionResult, LegacyRandom, PlayerRef, RandomSource, ServerHost};
use std::{hash::{BuildHasher, Hasher, RandomState}, sync::{Arc, LazyLock, Mutex}};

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
    random: Mutex<LegacyRandom>,
    interact: Interaction,
}

/// Claim the initializer and its immediate consumer as one operation.
/// An unsupported body must never admit the declaration on its own.
pub(crate) fn bind(path: &str, priority: i32, name: &str, next: Option<&Binding>,
    globals: &Globals) -> Result<Option<Handler>, String>
{
    let Some(Binding { registration: Registration::Native { class, callback }, .. }) = next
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
        random: Mutex::new(UTILS.lock().unwrap().fork()), interact,
    }))
}

pub(crate) fn dispatch(handlers: &[Handler], host: &mut dyn ServerHost, player: PlayerRef,
    event: &EntityInteractEvent<'_>) -> Option<InteractionResult>
{
    for handler in handlers {
        match (handler.interact)(host, player, event, &handler.random) {
            Ok(Some(result)) => return Some(result),
            Ok(None) => {}
            Err(e) => eprintln!("[KubeJS] {INTERACT}: {e}"),
        }
    }
    None
}
