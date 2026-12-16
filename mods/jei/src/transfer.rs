//! Menu-specific recipe transfers. Only identifiers cross the network.
//! Providers must register the same plugin on both physical sides.
use crate::{RecipeEntry, Runtime};
#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
use mod_api::{*, serde_json};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Missing(Vec<usize>),
    InventoryFull,
    Rejected,
}

pub trait Handler: Sync {
    /// Preview without sending packets or modifying inventory. Missing indices refer to inputs.
    fn simulate(&self, host: &dyn ClientHost, menu: MenuRef, recipe: &RecipeEntry,
        max_transfer: bool) -> Result<(), Error>;

    /// Resolve from current server recipes, checking terminal ownership, mode and access.
    /// Return None for unknown recipes and unsupported categories, including universal handlers.
    fn resolve(&self, host: &dyn ServerHost, player: PlayerRef, menu: MenuRef,
        category: &str, recipe_id: &str) -> Option<RecipeEntry>;

    /// Replan against live storage and commit atomically. Pattern providers encode descriptions
    /// here, while crafting providers must account for repeated slots and available quantities.
    fn apply(&self, host: &mut dyn ServerHost, player: PlayerRef, menu: MenuRef,
        recipe: &RecipeEntry, max_transfer: bool) -> Result<(), Error>;
}

#[derive(Default)]
pub struct Registration {
    handlers: Vec<(&'static str, Option<&'static str>, &'static dyn Handler)>,
}

impl Registration {
    pub(crate) fn is_empty(&self) -> bool { self.handlers.is_empty() }

    pub fn add(&mut self, menu_id: &'static str, category: &'static str, handler: &'static dyn Handler) {
        self.handlers.push((menu_id, Some(category), handler));
    }

    pub fn add_universal(&mut self, menu_id: &'static str, handler: &'static dyn Handler) {
        self.handlers.push((menu_id, None, handler));
    }

    fn find(&self, menu: &str, category: &str) -> Option<&'static dyn Handler> {
        [Some(category), None].into_iter().find_map(|key| {
            self.handlers.iter().find(|(m,c,_)| *m == menu && *c == key).map(|entry| entry.2)
        })
    }
}

const CHANNEL: &str = "jei:recipe_transfer";
const LIMIT: usize = 8192;

#[derive(Debug, PartialEq)]
struct Request {
    window: i32,
    menu: String,
    category: String,
    id: String,
    max: bool,
}

impl Request {
    fn encode(&self) -> Option<PayloadBytes> {
        let bytes = serde_json::to_vec(&(self.window, &self.menu, &self.category, &self.id, self.max)).ok()?;
        (bytes.len() <= LIMIT).then_some(PayloadBytes(bytes))
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > LIMIT { return None; }
        let (window, menu, category, id, max): (i32,String,String,String,bool) =
            serde_json::from_slice(bytes).ok()?;
        if window <= 0 || menu.is_empty() || category.is_empty() || id.is_empty() { return None; }
        Some(Self {window, menu, category, id, max})
    }

    fn execute(&self, h: &mut dyn ServerHost, p: PlayerRef, registry: &Registration) -> Option<()> {
        let menu = p.container_menu(h)?;
        if p.is_spectator(h)? || menu.container_id(h)? != self.window ||
            menu.kind(h)?? != self.menu { return None; }
        let handler = registry.find(&self.menu, &self.category)?;
        let recipe = handler.resolve(h, p, menu, &self.category, &self.id)?;
        if recipe.id != self.id || recipe.category != self.category { return None; }
        handler.apply(h, p, menu, &recipe, self.max).ok()
    }
}

// The default payload executor runs on the logical server main thread.
// Resolve against the sender's menu in this packet's transaction, before later clicks.
#[derive(Default)]
struct Receiver(OnceLock<Registration>);
impl IPayloadHandler for Receiver {
    fn handle(&self, payload: PayloadBytes, cx: &mut dyn IPayloadContext) -> Result<(), PayloadHandleError> {
        if let Ok(sender) = cx.player() && let Some(request) = Request::decode(&payload.0)
            && let Ok(h) = cx.server_host()
        {
            let registry = self.0.get_or_init(|| {
                // Dedicated servers never construct the client ingredient catalog.
                let mut registry = Registration::default();
                for plugin in Runtime::begin().plugins {
                    plugin.register_recipe_transfer_handlers(&mut registry);
                }
                registry
            });
            request.execute(h, sender, registry);
        }
        Ok(())
    }
}

pub(crate) fn register(r: &mut dyn Registrar) {
    r.payload_handlers().registrar("1").optional()
        .play_to_server(PayloadId(CHANNEL.into()), Arc::new(Receiver::default()));
}

impl Runtime {
    /// Always pass the complete recipe, including empty shaped slots, never the cycling icons.
    pub fn simulate_transfer(&self, h: &dyn ClientHost, menu: MenuRef, kind: &str,
        category: &str, id: &str, max: bool) -> Result<(), Error> {
        if h.screen_menu() != Some(menu) { return Err(Error::Unsupported); }
        let handler = self.transfers.find(kind, category).ok_or(Error::Unsupported)?;
        let recipe = self.recipe_entries.iter().find(|r| r.id == id && r.category == category)
            .ok_or(Error::Unsupported)?;
        handler.simulate(h, menu, recipe, max)
    }

    pub fn request_transfer(&self, h: &dyn ClientHost, menu: MenuRef, kind: &str,
        category: &str, id: &str, max: bool) -> Result<(), Error> {
        self.simulate_transfer(h, menu, kind, category, id, max)?;
        // container_id(host) is server-only. Read the window of the live client handle.
        use mod_api::__private::game::Fields;
        let window = menu.fields().window;
        if window <= 0 || h.screen_menu() != Some(menu) { return Err(Error::Unsupported); }
        let request = Request {window, menu: kind.into(), category: category.into(), id: id.into(), max};
        h.queue_payload_to_server(&PayloadId(CHANNEL.into()), request.encode().ok_or(Error::Rejected)?)
            .map(|_| ()).map_err(|_| Error::Rejected)
    }
}
