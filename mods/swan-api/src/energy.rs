//! NeoForge 1.21.1 IEnergyStorage semantics on the official capability registry.
//! ENERGY alone does not report sided permissions or the simulate flag.
use mod_api::{BlockSide, Capability, CapabilityKey, ItemCapabilityKey, ServerHost};

pub const FE: CapabilityKey<dyn ForgeEnergy> = CapabilityKey::new("swan_api:forge_energy");

/// ITEM_ENERGY alone cannot distinguish CellFEPower.canReceive from receiveEnergy.
pub const ITEM_FE: ItemCapabilityKey<dyn ForgeEnergy> =
    ItemCapabilityKey::new("appflux:item_forge_energy");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Stale,
    Busy,
    Unavailable,
}

/// Obtain a new port after a side or block change. No second energy store.
/// Simulation is an explicit provider call: it can affect routing state.
/// Providers retain the original signed transfer and their own storage width.
pub trait ForgeEnergy {
    fn can_extract(&self) -> bool;
    fn can_receive(&self) -> bool;
    fn stored(&self, host: &mut dyn ServerHost) -> Result<i32, Error>;
    fn capacity(&self, host: &mut dyn ServerHost) -> Result<i32, Error>;
    fn receive(&self, host: &mut dyn ServerHost, amount: i32, simulate: bool) -> Result<i32, Error>;
    fn extract(&self, host: &mut dyn ServerHost, amount: i32, simulate: bool) -> Result<i32, Error>;
}

pub fn lookup(host: &mut dyn ServerHost, at: BlockSide) -> Option<Capability<dyn ForgeEnergy>> {
    at.level.capability(host, &FE, at.pos, at.side)
}
