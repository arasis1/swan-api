//! Ergonomic adapters bridging Forge Energy (`swan_api::energy::FE` / `ITEM_FE`)
//! and Horizon's native energy capability (`mod_api::ENERGY` / `ITEM_ENERGY`).
//!
//! Implement [`FeStorage`] once (or use [`NbtFeBuffer`] / [`ItemComponentFeBuffer`])
//! and register both capability surfaces in one call, or transfer energy with
//! neighbors and items via [`push_fe_to_neighbor`], [`pull_fe_from_neighbor`],
//! and [`read_neighbor_fe`].

use mod_api::{
    BlockEntityRef, BlockEntityTypeKey, BlockKey, BlockSide, BlockState, ComponentId, Compound,
    Direction, ENERGY, EnergyHandler, HostTransaction, ITEM_ENERGY, ItemComponentEnergy, ItemPlace,
    LevelRef, Registrar, ServerHost, Tag, Transaction, run_transaction,
};

use crate::energy::{Error, FE, ForgeEnergy, ITEM_FE};

/// Capacity and per-transfer limits for a Forge Energy buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeLimits {
    pub capacity: i32,
    pub max_receive: i32,
    pub max_extract: i32,
}

impl FeLimits {
    /// Create limits with explicit capacity, max receive, and max extract (clamped to `>= 0`).
    pub const fn new(capacity: i32, max_receive: i32, max_extract: i32) -> Self {
        Self {
            capacity: if capacity > 0 { capacity } else { 0 },
            max_receive: if max_receive > 0 { max_receive } else { 0 },
            max_extract: if max_extract > 0 { max_extract } else { 0 },
        }
    }

    /// Receive-only buffer (machine sink): `max_extract = 0`.
    pub const fn sink(capacity: i32, max_receive: i32) -> Self {
        Self::new(capacity, max_receive, 0)
    }

    /// Extract-only buffer (generator source): `max_receive = 0`.
    pub const fn source(capacity: i32, max_extract: i32) -> Self {
        Self::new(capacity, 0, max_extract)
    }

    /// Symmetric bidirectional buffer (battery/cell).
    pub const fn battery(capacity: i32, transfer_rate: i32) -> Self {
        Self::new(capacity, transfer_rate, transfer_rate)
    }

    /// Whether this buffer allows receiving energy.
    pub const fn can_receive(self) -> bool {
        self.capacity > 0 && self.max_receive > 0
    }

    /// Whether this buffer allows extracting energy.
    pub const fn can_extract(self) -> bool {
        self.capacity > 0 && self.max_extract > 0
    }
}

/// Minimal backend trait for any block or item FE buffer.
///
/// Wrap an implementation in [`FeBridge`] (or pass a constructor to
/// [`register_block_fe`], [`register_block_entity_fe`], or [`register_item_fe`])
/// to expose both `swan_api::energy::FE` (`ITEM_FE`) and `mod_api::ENERGY` (`ITEM_ENERGY`).
pub trait FeStorage: Send + Sync {
    fn can_receive(&self) -> bool;
    fn can_extract(&self) -> bool;
    fn stored(&self, host: &mut dyn ServerHost) -> Result<i32, Error>;
    fn capacity(&self, host: &mut dyn ServerHost) -> Result<i32, Error>;
    fn receive(&self, host: &mut dyn ServerHost, amount: i32, simulate: bool)
        -> Result<i32, Error>;
    fn extract(&self, host: &mut dyn ServerHost, amount: i32, simulate: bool)
        -> Result<i32, Error>;
}

/// Adapter that exposes any [`FeStorage`] as both [`ForgeEnergy`] and [`EnergyHandler`].
pub struct FeBridge<S>(pub S);

impl<S> FeBridge<S> {
    pub const fn new(inner: S) -> Self {
        Self(inner)
    }

    pub const fn inner(&self) -> &S {
        &self.0
    }
}

impl<S: FeStorage> ForgeEnergy for FeBridge<S> {
    fn can_extract(&self) -> bool {
        self.0.can_extract()
    }

    fn can_receive(&self) -> bool {
        self.0.can_receive()
    }

    fn stored(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        self.0.stored(host)
    }

    fn capacity(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        self.0.capacity(host)
    }

    fn receive(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        if amount <= 0 || !self.0.can_receive() {
            let _ = self.0.stored(host)?;
            return Ok(0);
        }
        self.0.receive(host, amount, simulate)
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        if amount <= 0 || !self.0.can_extract() {
            let _ = self.0.stored(host)?;
            return Ok(0);
        }
        self.0.extract(host, amount, simulate)
    }
}

impl<S: FeStorage> EnergyHandler for FeBridge<S> {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.0
            .stored(host)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0)
    }

    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        self.0
            .capacity(host)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0)
    }

    fn insert(&self, host: &mut dyn ServerHost, _tx: &Transaction, amount: u32) -> u32 {
        if amount == 0 || !self.0.can_receive() {
            return 0;
        }
        let ask = i32::try_from(amount).unwrap_or(i32::MAX);
        self.0
            .receive(host, ask, false)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0)
            .min(amount)
    }

    fn extract(&self, host: &mut dyn ServerHost, _tx: &Transaction, amount: u32) -> u32 {
        if amount == 0 || !self.0.can_extract() {
            return 0;
        }
        let ask = i32::try_from(amount).unwrap_or(i32::MAX);
        self.0
            .extract(host, ask, false)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0)
            .min(amount)
    }
}

/// Read stored FE from an NBT compound under `key`, clamped to `[0, capacity]`.
/// Accepts both `Tag::Int` and `Tag::Long`.
pub fn read_nbt_fe(nbt: &Compound, key: &str, capacity: i32) -> i32 {
    let cap = capacity.max(0);
    if cap == 0 {
        return 0;
    }
    match nbt.get(&key.into()) {
        Some(Tag::Int(v)) => (*v).clamp(0, cap),
        Some(Tag::Long(v)) => (*v).clamp(0, i64::from(cap)) as i32,
        _ => 0,
    }
}

/// Write stored FE into an NBT compound under `key`, clamped to `[0, capacity]`.
/// When `remove_when_zero` is true and the clamped value is `0`, removes the key.
pub fn write_nbt_fe(
    nbt: &mut Compound,
    key: &str,
    energy: i32,
    capacity: i32,
    remove_when_zero: bool,
) {
    let clamped = energy.clamp(0, capacity.max(0));
    if clamped == 0 && remove_when_zero {
        nbt.remove(&key.into());
    } else {
        nbt.insert(key.into(), Tag::Int(clamped));
    }
}

/// Attempt to deduct `cost` FE from `nbt[key]`. Returns `true` if `cost <= 0` or if
/// enough energy was available and deducted.
pub fn try_consume_nbt_fe(
    nbt: &mut Compound,
    key: &str,
    capacity: i32,
    cost: i32,
    remove_when_zero: bool,
) -> bool {
    if cost <= 0 {
        return true;
    }
    let stored = read_nbt_fe(nbt, key, capacity);
    if stored < cost {
        return false;
    }
    write_nbt_fe(nbt, key, stored - cost, capacity, remove_when_zero);
    true
}

/// Insert up to `amount` FE into `nbt[key]` subject to `limits`.
/// Returns the amount accepted. Does not modify `nbt` when `simulate` is true.
pub fn insert_nbt_fe(
    nbt: &mut Compound,
    key: &str,
    limits: FeLimits,
    amount: i32,
    simulate: bool,
    remove_when_zero: bool,
) -> i32 {
    if amount <= 0 || !limits.can_receive() {
        return 0;
    }
    let stored = read_nbt_fe(nbt, key, limits.capacity);
    let room = limits.capacity.saturating_sub(stored);
    let moved = amount.min(limits.max_receive).min(room).max(0);
    if moved > 0 && !simulate {
        write_nbt_fe(
            nbt,
            key,
            stored.saturating_add(moved),
            limits.capacity,
            remove_when_zero,
        );
    }
    moved
}

/// Extract up to `amount` FE from `nbt[key]` subject to `limits`.
/// Returns the amount extracted. Does not modify `nbt` when `simulate` is true.
pub fn extract_nbt_fe(
    nbt: &mut Compound,
    key: &str,
    limits: FeLimits,
    amount: i32,
    simulate: bool,
    remove_when_zero: bool,
) -> i32 {
    if amount <= 0 || !limits.can_extract() {
        return 0;
    }
    let stored = read_nbt_fe(nbt, key, limits.capacity);
    let moved = amount.min(limits.max_extract).min(stored).max(0);
    if moved > 0 && !simulate {
        write_nbt_fe(
            nbt,
            key,
            stored.saturating_sub(moved),
            limits.capacity,
            remove_when_zero,
        );
    }
    moved
}

/// Block-entity NBT-backed FE buffer implementing [`FeStorage`].
pub struct NbtFeBuffer {
    entity: BlockEntityRef,
    nbt_key: &'static str,
    limits: FeLimits,
    remove_when_zero: bool,
}

impl NbtFeBuffer {
    pub const fn new(entity: BlockEntityRef, nbt_key: &'static str, limits: FeLimits) -> Self {
        Self {
            entity,
            nbt_key,
            limits,
            remove_when_zero: false,
        }
    }

    /// Remove the NBT key instead of storing `0` when the buffer becomes empty.
    pub const fn remove_when_zero(mut self, remove: bool) -> Self {
        self.remove_when_zero = remove;
        self
    }
}

impl FeStorage for NbtFeBuffer {
    fn can_receive(&self) -> bool {
        self.limits.can_receive()
    }

    fn can_extract(&self) -> bool {
        self.limits.can_extract()
    }

    fn stored(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        let data = self.entity.data(&*host).ok_or(Error::Stale)?;
        Ok(read_nbt_fe(&data, self.nbt_key, self.limits.capacity))
    }

    fn capacity(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        let _ = self.entity.data(&*host).ok_or(Error::Stale)?;
        Ok(self.limits.capacity)
    }

    fn receive(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        let mut data = self.entity.data(&*host).ok_or(Error::Stale)?;
        let moved = insert_nbt_fe(
            &mut data,
            self.nbt_key,
            self.limits,
            amount,
            simulate,
            self.remove_when_zero,
        );
        if !simulate && moved > 0 {
            self.entity.replace_data(host, data).map_err(|_| Error::Stale)?;
            let _ = self.entity.set_changed(host);
        }
        Ok(moved)
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        let mut data = self.entity.data(&*host).ok_or(Error::Stale)?;
        let moved = extract_nbt_fe(
            &mut data,
            self.nbt_key,
            self.limits,
            amount,
            simulate,
            self.remove_when_zero,
        );
        if !simulate && moved > 0 {
            self.entity.replace_data(host, data).map_err(|_| Error::Stale)?;
            let _ = self.entity.set_changed(host);
        }
        Ok(moved)
    }
}

/// Item-component-backed FE buffer bridging `mod_api::ItemComponentEnergy` onto
/// both [`ForgeEnergy`] (`ITEM_FE`) and [`EnergyHandler`] (`ITEM_ENERGY`).
pub struct ItemComponentFeBuffer {
    place: ItemPlace,
    item_id: Option<&'static str>,
    storage: ItemComponentEnergy,
    limits: FeLimits,
}

impl ItemComponentFeBuffer {
    /// Build a buffer for an item at `place` storing FE in an int data `component`.
    /// When `item_id` is `Some(id)`, operations fail with `Error::Stale` if the stack
    /// no longer matches that item ID or has count != 1.
    pub fn new(
        place: ItemPlace,
        item_id: Option<&'static str>,
        component: ComponentId,
        limits: FeLimits,
    ) -> Self {
        let storage = ItemComponentEnergy::new(
            place.clone(),
            component,
            limits.capacity.max(0) as u32,
            limits.max_receive.max(0) as u32,
            limits.max_extract.max(0) as u32,
        );
        Self {
            place,
            item_id,
            storage,
            limits,
        }
    }

    fn check(&self, host: &mut dyn ServerHost) -> Result<(), Error> {
        let stack = self.place.stack(host).ok_or(Error::Stale)?;
        if stack.count() != 1 {
            return Err(Error::Stale);
        }
        if let Some(expected) = self.item_id
            && stack.item().id(host) != expected
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    fn transfer(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
        insert: bool,
    ) -> Result<i32, Error> {
        self.check(host)?;
        if amount <= 0 {
            return Ok(0);
        }
        let limit = if insert {
            if !self.limits.can_receive() {
                return Ok(0);
            }
            self.limits.max_receive as u32
        } else {
            if !self.limits.can_extract() {
                return Ok(0);
            }
            self.limits.max_extract as u32
        };
        let n = amount as u32;
        if simulate {
            let held = self.storage.amount(host);
            let avail = if insert {
                self.storage.capacity(host).saturating_sub(held)
            } else {
                held
            };
            return Ok(n.min(limit).min(avail) as i32);
        }
        host.transaction(|h, tx| {
            let moved = if insert {
                self.storage.insert(h, tx, n)
            } else {
                self.storage.extract(h, tx, n)
            };
            Ok(moved as i32)
        })
    }
}

impl ForgeEnergy for ItemComponentFeBuffer {
    fn can_extract(&self) -> bool {
        self.limits.can_extract()
    }

    fn can_receive(&self) -> bool {
        self.limits.can_receive()
    }

    fn stored(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        self.check(host)?;
        Ok(self.storage.amount(host) as i32)
    }

    fn capacity(&self, host: &mut dyn ServerHost) -> Result<i32, Error> {
        self.check(host)?;
        Ok(self.storage.capacity(host) as i32)
    }

    fn receive(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        self.transfer(host, amount, simulate, true)
    }

    fn extract(
        &self,
        host: &mut dyn ServerHost,
        amount: i32,
        simulate: bool,
    ) -> Result<i32, Error> {
        self.transfer(host, amount, simulate, false)
    }
}

impl EnergyHandler for ItemComponentFeBuffer {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.storage.amount(host)
    }

    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        self.storage.capacity(host)
    }

    fn insert(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
        self.storage.insert(host, tx, amount)
    }

    fn extract(&self, host: &mut dyn ServerHost, tx: &Transaction, amount: u32) -> u32 {
        self.storage.extract(host, tx, amount)
    }
}

/// Register both `mod_api::ENERGY` and `swan_api::energy::FE` on a block using one `FeStorage` factory.
pub fn register_block_fe<S, F>(r: &mut dyn Registrar, block: &BlockKey, make: F)
where
    S: FeStorage + 'static,
    F: Fn(&mut dyn ServerHost, BlockSide, BlockState, Option<BlockEntityRef>) -> Option<S>
        + Clone
        + Send
        + Sync
        + 'static,
{
    let make_energy = make.clone();
    r.block_capability(&ENERGY, block, move |host, at, state, be| {
        make_energy(host, at, state, be).map(|s| Box::new(FeBridge(s)) as Box<dyn EnergyHandler>)
    });
    r.block_capability(&FE, block, move |host, at, state, be| {
        make(host, at, state, be).map(|s| Box::new(FeBridge(s)) as Box<dyn ForgeEnergy>)
    });
}

/// Register both `mod_api::ENERGY` and `swan_api::energy::FE` on a block entity type using one `FeStorage` factory.
pub fn register_block_entity_fe<S, F>(r: &mut dyn Registrar, kind: &BlockEntityTypeKey, make: F)
where
    S: FeStorage + 'static,
    F: Fn(&mut dyn ServerHost, BlockSide) -> Option<S> + Clone + Send + Sync + 'static,
{
    let make_energy = make.clone();
    r.block_entity_capability(&ENERGY, kind, move |host, at| {
        make_energy(host, at).map(|s| Box::new(FeBridge(s)) as Box<dyn EnergyHandler>)
    });
    r.block_entity_capability(&FE, kind, move |host, at| {
        make(host, at).map(|s| Box::new(FeBridge(s)) as Box<dyn ForgeEnergy>)
    });
}

/// One-line registration of an NBT-backed FE buffer on both `mod_api::ENERGY` and `swan_api::energy::FE`.
pub fn register_nbt_block_fe(
    r: &mut dyn Registrar,
    block: &BlockKey,
    nbt_key: &'static str,
    limits: FeLimits,
) {
    register_block_fe(r, block, move |_, _, _, be| {
        Some(NbtFeBuffer::new(be?, nbt_key, limits))
    });
}

/// Register both `mod_api::ITEM_ENERGY` and `swan_api::energy::ITEM_FE` on an item using one `FeStorage` factory.
pub fn register_item_fe<S, F>(r: &mut dyn Registrar, item_id: &str, make: F)
where
    S: FeStorage + 'static,
    F: Fn(&mut dyn ServerHost, &ItemPlace) -> Option<S> + Clone + Send + Sync + 'static,
{
    let make_energy = make.clone();
    r.item_capability(&ITEM_ENERGY, item_id, move |host, place| {
        make_energy(host, place).map(|s| Box::new(FeBridge(s)) as Box<dyn EnergyHandler>)
    });
    r.item_capability(&ITEM_FE, item_id, move |host, place| {
        make(host, place).map(|s| Box::new(FeBridge(s)) as Box<dyn ForgeEnergy>)
    });
}

/// One-line registration of an int-component-backed item FE buffer on both `ITEM_ENERGY` and `ITEM_FE`.
pub fn register_item_component_fe(
    r: &mut dyn Registrar,
    item_id: &'static str,
    component: ComponentId,
    limits: FeLimits,
) {
    let comp_energy = component.clone();
    r.item_capability(&ITEM_ENERGY, item_id, move |_, place| {
        Some(Box::new(ItemComponentFeBuffer::new(
            place.clone(),
            Some(item_id),
            comp_energy.clone(),
            limits,
        )))
    });
    r.item_capability(&ITEM_FE, item_id, move |_, place| {
        Some(Box::new(ItemComponentFeBuffer::new(
            place.clone(),
            Some(item_id),
            component.clone(),
            limits,
        )))
    });
}

/// Compute the [`BlockSide`] of the neighbor block in `dir` from `pos`, queried on its opposite face.
pub const fn neighbor_side(level: LevelRef, pos: [i32; 3], dir: Direction) -> BlockSide {
    let [nx, ny, nz] = dir.normal();
    BlockSide {
        level,
        pos: [pos[0] + nx, pos[1] + ny, pos[2] + nz],
        side: Some(dir.opposite()),
    }
}

/// Push up to `amount` FE into the block at `at`, preferring `swan_api::energy::FE`
/// and falling back to `mod_api::ENERGY`. Returns the amount accepted (`0..=amount`).
pub fn push_fe_to_neighbor(
    host: &mut dyn ServerHost,
    at: BlockSide,
    amount: i32,
    simulate: bool,
) -> i32 {
    if amount <= 0 {
        return 0;
    }
    if let Some(port) = crate::energy::lookup(host, at) {
        if !port.can_receive() {
            return 0;
        }
        return port
            .receive(host, amount, simulate)
            .map(|v| v.clamp(0, amount))
            .unwrap_or(0);
    }
    let Some(cap) = at.level.capability(host, &ENERGY, at.pos, at.side) else {
        return 0;
    };
    let ask = amount as u32;
    let moved = if simulate {
        run_transaction(host, |h, tx| Err::<(), u32>(cap.insert(h, tx, ask))).unwrap_err()
    } else {
        run_transaction(host, |h, tx| Ok::<u32, ()>(cap.insert(h, tx, ask))).unwrap_or(0)
    };
    moved.min(ask) as i32
}

/// Pull up to `amount` FE from the block at `at`, preferring `swan_api::energy::FE`
/// and falling back to `mod_api::ENERGY`. Returns the amount extracted (`0..=amount`).
pub fn pull_fe_from_neighbor(
    host: &mut dyn ServerHost,
    at: BlockSide,
    amount: i32,
    simulate: bool,
) -> i32 {
    if amount <= 0 {
        return 0;
    }
    if let Some(port) = crate::energy::lookup(host, at) {
        if !port.can_extract() {
            return 0;
        }
        return port
            .extract(host, amount, simulate)
            .map(|v| v.clamp(0, amount))
            .unwrap_or(0);
    }
    let Some(cap) = at.level.capability(host, &ENERGY, at.pos, at.side) else {
        return 0;
    };
    let ask = amount as u32;
    let moved = if simulate {
        run_transaction(host, |h, tx| Err::<(), u32>(cap.extract(h, tx, ask))).unwrap_err()
    } else {
        run_transaction(host, |h, tx| Ok::<u32, ()>(cap.extract(h, tx, ask))).unwrap_or(0)
    };
    moved.min(ask) as i32
}

/// Read `(stored, capacity)` from the block at `at`, preferring `swan_api::energy::FE`
/// and falling back to `mod_api::ENERGY`.
pub fn read_neighbor_fe(host: &mut dyn ServerHost, at: BlockSide) -> Option<(i32, i32)> {
    if let Some(port) = crate::energy::lookup(host, at) {
        let stored = port.stored(host).ok()?;
        let cap = port.capacity(host).ok()?;
        return Some((stored.max(0), cap.max(0)));
    }
    let cap = at.level.capability(host, &ENERGY, at.pos, at.side)?;
    let stored = i32::try_from(cap.amount(host)).unwrap_or(i32::MAX);
    let capacity = i32::try_from(cap.capacity(host)).unwrap_or(i32::MAX);
    Some((stored, capacity))
}

/// Push up to `amount` FE into the item at `place`, preferring `ITEM_FE` and falling back
/// to `ITEM_ENERGY`. Returns the amount accepted (`0..=amount`).
pub fn push_fe_to_item(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
    amount: i32,
    simulate: bool,
) -> i32 {
    if amount <= 0 {
        return 0;
    }
    if let Some(port) = place.capability(host, &ITEM_FE) {
        if !port.can_receive() {
            return 0;
        }
        return port
            .receive(host, amount, simulate)
            .map(|v| v.clamp(0, amount))
            .unwrap_or(0);
    }
    let Some(cap) = place.capability(host, &ITEM_ENERGY) else {
        return 0;
    };
    let ask = amount as u32;
    let moved = if simulate {
        run_transaction(host, |h, tx| Err::<(), u32>(cap.insert(h, tx, ask))).unwrap_err()
    } else {
        run_transaction(host, |h, tx| Ok::<u32, ()>(cap.insert(h, tx, ask))).unwrap_or(0)
    };
    moved.min(ask) as i32
}

/// Pull up to `amount` FE from the item at `place`, preferring `ITEM_FE` and falling back
/// to `ITEM_ENERGY`. Returns the amount extracted (`0..=amount`).
pub fn pull_fe_from_item(
    host: &mut dyn ServerHost,
    place: &ItemPlace,
    amount: i32,
    simulate: bool,
) -> i32 {
    if amount <= 0 {
        return 0;
    }
    if let Some(port) = place.capability(host, &ITEM_FE) {
        if !port.can_extract() {
            return 0;
        }
        return port
            .extract(host, amount, simulate)
            .map(|v| v.clamp(0, amount))
            .unwrap_or(0);
    }
    let Some(cap) = place.capability(host, &ITEM_ENERGY) else {
        return 0;
    };
    let ask = amount as u32;
    let moved = if simulate {
        run_transaction(host, |h, tx| Err::<(), u32>(cap.extract(h, tx, ask))).unwrap_err()
    } else {
        run_transaction(host, |h, tx| Ok::<u32, ()>(cap.extract(h, tx, ask))).unwrap_or(0)
    };
    moved.min(ask) as i32
}

/// Read `(stored, capacity)` from the item at `place`, preferring `ITEM_FE` and falling back
/// to `ITEM_ENERGY`.
pub fn read_item_fe(host: &mut dyn ServerHost, place: &ItemPlace) -> Option<(i32, i32)> {
    if let Some(port) = place.capability(host, &ITEM_FE) {
        let stored = port.stored(host).ok()?;
        let cap = port.capacity(host).ok()?;
        return Some((stored.max(0), cap.max(0)));
    }
    let cap = place.capability(host, &ITEM_ENERGY)?;
    let stored = i32::try_from(cap.amount(host)).unwrap_or(i32::MAX);
    let capacity = i32::try_from(cap.capacity(host)).unwrap_or(i32::MAX);
    Some((stored, capacity))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fe_limits_constructors_and_permissions() {
        let sink = FeLimits::sink(64_000, 1_000);
        assert!(sink.can_receive());
        assert!(!sink.can_extract());

        let source = FeLimits::source(10_000, 500);
        assert!(!source.can_receive());
        assert!(source.can_extract());

        let bat = FeLimits::battery(100_000, 4_000);
        assert!(bat.can_receive());
        assert!(bat.can_extract());

        let clamped = FeLimits::new(-10, -5, 100);
        assert_eq!(clamped.capacity, 0);
        assert_eq!(clamped.max_receive, 0);
        assert!(!clamped.can_receive());
        assert!(!clamped.can_extract());
    }

    #[test]
    fn nbt_fe_read_write_consume_and_long_compat() {
        let mut nbt = Compound::new();
        assert_eq!(read_nbt_fe(&nbt, "Energy", 10_000), 0);
        assert!(try_consume_nbt_fe(&mut nbt, "Energy", 10_000, 0, true));
        assert!(!try_consume_nbt_fe(&mut nbt, "Energy", 10_000, 10, true));

        write_nbt_fe(&mut nbt, "Energy", 15_000, 10_000, true);
        assert_eq!(read_nbt_fe(&nbt, "Energy", 10_000), 10_000);

        assert!(try_consume_nbt_fe(&mut nbt, "Energy", 10_000, 10_000, true));
        assert_eq!(read_nbt_fe(&nbt, "Energy", 10_000), 0);
        assert!(nbt.get(&"Energy".into()).is_none());

        // Long tags from external NBT are read and clamped safely.
        nbt.insert("Energy".into(), Tag::Long(50_000));
        assert_eq!(read_nbt_fe(&nbt, "Energy", 10_000), 10_000);
        write_nbt_fe(&mut nbt, "Energy", 0, 10_000, false);
        assert_eq!(nbt.get(&"Energy".into()), Some(&Tag::Int(0)));
    }

    #[test]
    fn nbt_fe_insert_and_extract_respect_limits_and_simulate() {
        let mut nbt = Compound::new();
        let limits = FeLimits::new(1_000, 300, 200);

        // Simulate does not mutate.
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", limits, 500, true, false), 300);
        assert_eq!(read_nbt_fe(&nbt, "energy", 1_000), 0);

        // Commit respects max_receive and capacity.
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", limits, 500, false, false), 300);
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", limits, 900, false, false), 300);
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", limits, 900, false, false), 300);
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", limits, 900, false, false), 100);
        assert_eq!(read_nbt_fe(&nbt, "energy", 1_000), 1_000);

        // Extract simulate vs commit.
        assert_eq!(extract_nbt_fe(&mut nbt, "energy", limits, 500, true, true), 200);
        assert_eq!(read_nbt_fe(&nbt, "energy", 1_000), 1_000);
        assert_eq!(extract_nbt_fe(&mut nbt, "energy", limits, 500, false, true), 200);
        assert_eq!(read_nbt_fe(&nbt, "energy", 1_000), 800);

        // Sink refuses extract; source refuses insert.
        let sink = FeLimits::sink(1_000, 100);
        assert_eq!(extract_nbt_fe(&mut nbt, "energy", sink, 100, false, false), 0);
        let source = FeLimits::source(1_000, 100);
        assert_eq!(insert_nbt_fe(&mut nbt, "energy", source, 100, false, false), 0);
    }
}
