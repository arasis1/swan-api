//! Read-only queries for the original stack, including count and components.
use mod_api::{FluidStack, ItemKey, ItemStack, ServerHost};
use std::sync::RwLock;

#[derive(Debug, PartialEq, Eq)]
pub enum Answer<T> {
    Unregistered,
    Value(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidProvider,
    DuplicateItem,
    RegistryPoisoned,
    UnsupportedLinked,
    MissingContext,
    InvalidData,
}

/// Register both supported operations together for each item owned by the mod.
/// Callbacks may consult the owner's current read-only state. They must never
/// change storage, even temporarily. Propagate unavailable state as an error.
#[derive(Clone, Copy)]
pub struct Provider {
    pub owner: &'static str,
    pub item: ItemKey,
    pub smelting: Option<fn(&ItemStack) -> Result<i32, Error>>,
    pub drain: Option<fn(&ItemStack, u32) -> Result<Option<FluidStack>, Error>>,
}

pub type ServerDrain = fn(&dyn ServerHost, &ItemStack, u32) -> Result<Option<FluidStack>, Error>;

#[derive(Clone, Copy)]
struct Entry {
    provider: Provider,
    server_drain: Option<ServerDrain>,
}

static PROVIDERS: RwLock<Vec<Entry>> = RwLock::new(Vec::new());

pub fn register(provider: Provider) -> Result<(), Error> {
    insert(provider, None)
}

/// Register once instead of calling register separately. The server callback
/// handles all stacks of this item, including those without linked storage.
pub fn register_with_server_drain(provider: Provider, drain: ServerDrain) -> Result<(), Error> {
    insert(provider, Some(drain))
}

fn insert(provider: Provider, server_drain: Option<ServerDrain>) -> Result<(), Error> {
    if provider.owner.trim().is_empty()
        || (provider.smelting.is_none() && provider.drain.is_none() && server_drain.is_none())
    {
        return Err(Error::InvalidProvider);
    }
    let mut providers = PROVIDERS.write().map_err(|_| Error::RegistryPoisoned)?;
    if providers.iter().any(|p| p.provider.item == provider.item) {
        return Err(Error::DuplicateItem);
    }
    providers.push(Entry {
        provider,
        server_drain,
    });
    Ok(())
}

// Release the registry lock before entering owner code.
fn lookup(stack: &ItemStack) -> Result<Option<Entry>, Error> {
    let providers = PROVIDERS.read().map_err(|_| Error::RegistryPoisoned)?;
    Ok(providers
        .iter()
        .find(|p| p.provider.item == stack.item())
        .copied())
}

/// Only Unregistered permits fallback to the resolved item duration.
pub fn smelting_override(stack: &ItemStack) -> Result<Answer<i32>, Error> {
    let Some(query) = lookup(stack)?.and_then(|p| p.provider.smelting) else {
        return Ok(Answer::Unregistered);
    };
    query(stack).map(Answer::Value)
}

/// Simulate one unfiltered drain. Value(None) means no fluid can be extracted.
pub fn drain_1000(stack: &ItemStack) -> Result<Answer<Option<FluidStack>>, Error> {
    drain(None, stack)
}

/// Call outside storage group locks. The owner may acquire the group to read
/// a snapshot. Only absence of a server callback permits the stack-only query.
pub fn drain_1000_in(
    host: &dyn ServerHost,
    stack: &ItemStack,
) -> Result<Answer<Option<FluidStack>>, Error> {
    drain(Some(host), stack)
}

fn drain(
    host: Option<&dyn ServerHost>,
    stack: &ItemStack,
) -> Result<Answer<Option<FluidStack>>, Error> {
    const LIMIT: u32 = 1000;
    let Some(entry) = lookup(stack)? else {
        return Ok(Answer::Unregistered);
    };
    let sample = match (host, entry.server_drain, entry.provider.drain) {
        (Some(h), Some(query), _) => query(h, stack, LIMIT)?,
        (_, _, Some(query)) => query(stack, LIMIT)?,
        (None, Some(_), None) => return Err(Error::MissingContext),
        (_, None, None) => return Ok(Answer::Unregistered),
    };
    if let Some(fluid) = &sample {
        if fluid.amount == 0 || fluid.amount > LIMIT || fluid.key().is_none() {
            return Err(Error::InvalidData);
        }
    }
    Ok(Answer::Value(sample))
}
