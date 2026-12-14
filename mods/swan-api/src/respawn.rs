//! A provider opts in only while its server has a respawn destination.
//! World state stays with the provider. Ordinary worlds keep the stock path.
use std::sync::RwLock;

static PROVIDERS: RwLock<Vec<fn() -> bool>> = RwLock::new(Vec::new());

pub fn register(ready: fn() -> bool) {
    let mut providers = PROVIDERS.write().expect("respawn providers");
    if !providers.iter().any(|p| std::ptr::fn_addr_eq(*p, ready)) {
        providers.push(ready);
    }
}

pub fn enabled() -> bool {
    PROVIDERS.read().expect("respawn providers").iter().any(|ready| ready())
}
