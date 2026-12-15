//! The provider owns one generation per entity. Consumers borrow it through
//! the same compiled type, never a second player inventory or a static map.
use crate::equipment::{Context, Inventory, Stack};
use mod_api::{Capability, EntityCapabilityKey, EntityRef, ItemStack, Registrar, ServerHost};
use std::sync::{Arc, Mutex, TryLockError, Weak};

pub struct Owner<S=ItemStack>(Arc<Mutex<Inventory<S>>>);
pub struct Access<S=ItemStack>(Weak<Mutex<Inventory<S>>>,bool);
#[derive(Debug,PartialEq,Eq)]
pub enum Error { Unloaded, Busy, Poisoned, NeedsHost }

/// Equipment queries never see cosmetics. A render query checks the
/// cosmetic layer first within each group, then that group's equipment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layers { Equipment, CosmeticThenEquipment }

impl<S> Owner<S> {
    pub fn new(inventory:Inventory<S>)->Self { Self(Arc::new(Mutex::new(inventory))) }
    pub fn access(&self)->Access<S> { Access(Arc::downgrade(&self.0),true) }
    pub(crate) fn view(&self)->Access<S> { Access(Arc::downgrade(&self.0),false) }
    pub(crate) fn owns(&self,a:&Access<S>)->bool { self.view().0.ptr_eq(&a.0) }
    pub fn with<R>(&self,f:impl FnOnce(&mut Inventory<S>)->R)->Result<R,Error> {
        let mut inventory=self.0.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock=>Error::Busy,
            TryLockError::Poisoned(_)=>Error::Poisoned,
        })?;
        Ok(f(&mut inventory))
    }
}
impl<S:Stack> Access<S> {
    fn owner(&self)->Result<Owner<S>,Error>{ self.0.upgrade().map(Owner).ok_or(Error::Unloaded) }
    pub fn handlers(&self)->Result<Vec<(String,usize)>,Error> {
        self.owner()?.with(|inv|inv.handlers().map(|(id,n)|(id.to_owned(),n)).collect())
    }
    pub(crate) fn with_inventory<R>(&self, f: impl FnOnce(&Inventory<S>) -> R) -> Result<R, Error> {
        self.owner()?.with(|inv| f(inv))
    }
    pub fn first<R>(&self,include_inactive:bool,mut find:impl FnMut(Context<'_>,&S)->Option<R>)
        ->Result<Option<R>,Error> {
        self.find(Layers::Equipment,include_inactive,|_,ctx,s|find(ctx,s))
    }
    /// Read under one owner borrow. Slot metadata and per-index rendering
    /// state are distinct. The callback selects what to return, never a borrow.
    pub fn find<R>(&self,layers:Layers,include_inactive:bool,
        mut select:impl FnMut(&crate::slots::Slot,Context<'_>,&S)->Option<R>)
        ->Result<Option<R>,Error> {
        self.owner()?.with(|inv| {
            for group in &inv.groups {
                for cosmetic in [true,false] {
                    if cosmetic && layers==Layers::Equipment { continue }
                    for (index,cell) in group.cells.iter().enumerate() {
                        if !include_inactive && !cell.active { continue }
                        let Some(stack)=&cell.stacks[cosmetic as usize] else { continue };
                        let ctx=cell.context(&group.slot.id,index,cosmetic);
                        if let Some(value)=select(&group.slot,ctx,stack) { return Some(value) }
                    }
                }
            }
            None
        })
    }
    /// Select and update a real equipped stack without releasing the lock
    /// between the search and edit. Use edit_first for external group order.
    pub fn edit_equipped<R>(&self,include_inactive:bool,
        mut matches:impl FnMut(Context<'_>,&S)->bool,
        edit:impl FnOnce(Context<'_>,&mut S)->R)->Result<Option<R>,Error> {
        if !self.1 { return Err(Error::NeedsHost) }
        self.owner()?.with(|inv| {
            for group in &mut inv.groups {
                for (index,cell) in group.cells.iter_mut().enumerate() {
                    if !include_inactive && !cell.active { continue }
                    let ctx=cell.context(&group.slot.id,index,false);
                    if let Some(stack)=cell.stacks[0].as_mut().filter(|s|matches(ctx,s)) {
                        return Some(edit(ctx,stack))
                    }
                }
            }
            None
        })
    }
    /// Only Ok(None) authorizes the consumer's ordinary inventory fallback.
    /// A successful edit remains in the provider for its next sync and save.
    pub fn edit_first<'a,R>(&self,order:impl IntoIterator<Item=&'a str>,
        matches:impl FnMut(&S)->bool,edit:impl FnOnce(Context<'_>,&mut S)->R)
        ->Result<Option<R>,Error> {
        if !self.1 { return Err(Error::NeedsHost) }
        self.owner()?.with(|inv|inv.edit_first(order,matches,edit))
    }
}

pub const KEY: EntityCapabilityKey<Access> =
    EntityCapabilityKey::new(crate::persistence::INVENTORY_ID);

/// Registration coverage alone does not guarantee a live wearer.
pub fn registered(registry:&mut dyn Registrar,kind:&str)->bool {
    let kind=registry.entity_type_key(kind);
    registry.is_entity_capability_registered(&KEY,&kind)
}

/// Query again for each server operation. An absent capability means no
/// current provider, distinct from a successful search with no matching slot.
pub fn lookup(host:&mut dyn ServerHost,wearer:EntityRef)->Option<Capability<Access>> {
    wearer.capability(host,&KEY,())
}

/// Registration boundary. The resolver must check current wearer, world and
/// assignment generation. No registration is made without a live resolver.
pub fn provide(registry:&mut dyn Registrar,kind:&str,
    resolve:impl Fn(&mut dyn ServerHost,EntityRef)->Option<Access>+Send+Sync+'static) {
    registry.entity_capability(&KEY,kind,move |host,entity,()|resolve(host,entity).map(Box::new));
}
