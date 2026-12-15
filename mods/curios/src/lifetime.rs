//! The holder owns the generation. A save always sees the last successful set,
//! including when the host saves without first notifying player hooks.
use crate::{access::{self, Access, Owner}, equipment::{assigned, Context, Inventory},
    slots::{Assignments, Definitions}};
use mod_api::*;
mod returns;
pub(crate) use returns::{entity_post,player_post};
use std::sync::Arc;
use returns::Pending;
pub use returns::WearerRandom;

#[derive(Debug)]
pub enum Failure {
    Storage(AttachmentError), Access(access::Error), Unavailable,
    Schema(&'static str), PendingReturn(usize), Changed,
}
impl From<AttachmentError> for Failure {
    fn from(e:AttachmentError)->Self { Self::Storage(e) }
}
impl From<access::Error> for Failure {
    fn from(e:access::Error)->Self { Self::Access(e) }
}

pub trait Rules: Send + Sync + 'static {
    fn wearer_random(&self)->Option<WearerRandom>{None}
    fn valid(&self, host:&dyn Host, wearer:EntityRef, ctx:Context<'_>, stack:&ItemStack)->bool;
    fn may_extract(&self, host:&dyn Host, wearer:EntityRef, holder:Holder,
        ctx:Context<'_>, stack:Option<&ItemStack>)->Result<bool,Failure>;
}

struct Live {
    wearer:EntityRef,
    rules:Arc<dyn Rules>,
    owner:Owner,
}
#[derive(Clone)]
struct State {
    // Immutable codec input. Neither the codec nor a detached original has an item registry.
    saved:Arc<Compound>,
    pending:Pending,
    live:Option<Arc<Live>>,
}
static KEY:AttachmentType<Option<State>>=AttachmentType {
    namespace:"curios", name:"inventory", default:||None,
    codec:Some(AttachmentCodec{
        encode:|state|state.as_ref().ok_or(AttachmentError::Encode).and_then(|s|s.pending.encode(&s.saved)),
        decode:|saved|{
            let mut saved=saved.clone();
            let pending=Pending::decode(&mut saved)?;
            Ok(Some(State{saved:Arc::new(saved),pending,live:None}))
        },
    }),
    copy_on_death:true, sync:true,
};

fn target(host:&dyn ServerHost,e:EntityRef)->Result<(Holder,String),Failure>{
    if !e.level(host).is_some_and(|level|level.in_place(host)){return Err(Failure::Unavailable)}
    let kind=e.kind(host).ok_or(Failure::Unavailable)?.id(host).to_string();
    let holder=if kind=="minecraft:player" {
        let player=host.players().server_players().into_iter().find(|p|p.entity()==e)
            .ok_or(Failure::Unavailable)?;
        Holder::Player(player.uuid())
    } else { Holder::Entity(e.id()) };
    Ok((holder,kind))
}

fn publish(host:&mut dyn ServerHost, holder:Holder, wearer:EntityRef, rules:Arc<dyn Rules>,
    inv:Inventory, prior:Option<&State>, invalid:Vec<ItemStack>)->Result<Access,Failure>{
    let pending=Pending::append(host,prior,invalid)?;
    let saved=inv.save_nbt(host).map_err(Failure::Schema)?;
    let current=KEY.get_existing(host,holder)?.flatten();
    match (current.as_ref(),prior) {
        (None,None)=>(),
        (Some(a),Some(b)) if Arc::ptr_eq(&a.saved,&b.saved)=>(),
        _=>return Err(Failure::Changed),
    }
    let owner=Owner::new(inv);
    let result=owner.view();
    KEY.set(host,holder,Some(State{saved:Arc::new(saved),pending,
        live:Some(Arc::new(Live{wearer,rules,owner}))}))?;
    Ok(result)
}

#[derive(Clone)]
pub struct Lifecycle {
    defs:Arc<Definitions>,
    assignments:Arc<Assignments>,
    rules:Arc<dyn Rules>,
}
impl Lifecycle {
    pub fn new(defs:Definitions,assignments:Assignments,rules:Arc<dyn Rules>)->Self{
        Self{defs:Arc::new(defs),assignments:Arc::new(assignments),rules}
    }
    pub(crate) fn shared(defs:Arc<Definitions>,assignments:Arc<Assignments>,rules:Arc<dyn Rules>)->Self{
        Self{defs,assignments,rules}
    }
    pub fn resolve(&self,host:&mut dyn ServerHost,e:EntityRef)->Result<Access,Failure>{
        self.refresh(host,e)?.ok_or(Failure::Unavailable)
    }
    fn refresh(&self,host:&mut dyn ServerHost,e:EntityRef)->Result<Option<Access>,Failure>{
        let (holder,kind)=target(host,e)?;
        let old=KEY.get_existing(host,holder)?.flatten();
        self.refresh_holder(host,e,holder,&kind,old)
    }
    fn refresh_holder(&self,host:&mut dyn ServerHost,e:EntityRef,holder:Holder,kind:&str,
        old:Option<State>)->Result<Option<Access>,Failure>{
        let slots=assigned(&self.defs,&self.assignments,kind);
        let assigned=!slots.is_empty();
        let (inv,invalid)=if let Some(s)=&old {
            if let Some(l)=&s.live && l.wearer==e && Arc::ptr_eq(&l.rules,&self.rules)
                && l.owner.with(|inv|inv.groups.iter().map(|g|&g.slot).eq(slots.iter()))? {
                return Ok(assigned.then(||l.owner.view()))
            }
            if s.live.is_none(){Inventory::verify_saved(host,&s.saved).map_err(Failure::Schema)?}
            let restored=Inventory::load_nbt(host,&slots,&s.saved,|ctx,stack|
                self.rules.valid(host,e,ctx,stack)).map_err(Failure::Schema)?;
            (restored.inventory,restored.invalid)
        } else if assigned {(Inventory::new(&slots),vec![])} else {return Ok(None)};
        let view=publish(host,holder,e,self.rules.clone(),inv,old.as_ref(),invalid)?;
        Ok(assigned.then_some(view))
    }
    pub(crate) fn player(&self,host:&mut dyn ServerHost,id:u128)->Result<(),Failure>{
        let e=host.player(id).ok_or(Failure::Unavailable)?.entity();
        self.refresh(host,e).map(drop)
    }
    pub(crate) fn transfer(host:&mut dyn ServerHost,id:u128,original:OriginalPlayerRef)->Result<(),Failure>{
        if let Some(mut state)=original.attachment(host,&KEY)? {
            state.live=None;
            KEY.set(host,Holder::Player(id),Some(state))?;
        }
        Ok(())
    }
}

pub(crate) fn report<T>(r:Result<T,Failure>)->Option<T>{
    r.map_err(|err|eprintln!("curios:inventory {err:?}")).ok()
}
impl Hooks for Lifecycle {
    fn subscribed(&self)->&'static [Option<HookId>] {
        &[hook_ids::register,hook_ids::player_logged_in,hook_ids::player_clone,hook_ids::player_respawned,
          hook_ids::entity_tick_listened,hook_ids::entity_tick_post,hook_ids::player_tick_post]
    }
    fn entity_tick_listened(&self,_:&mut dyn ServerHost,t:&mut EntityTickListenedEvent){
        t.listened=true;
    }
    fn entity_tick_post(&self,h:&mut dyn ServerHost,t:&mut EntityTickPostEvent<'_>){
        entity_post(h,t,|_|Some(self.clone()));
    }
    fn player_tick_post(&self,side:HostSide<'_>,t:&mut PlayerTickPostEvent){
        player_post(side,t,|_|Some(self.clone()));
    }
    fn register(&self,r:&mut dyn Registrar,_:&RegistrationContext){
        for kind in self.assignments.by_entity.keys() {
            if assigned(&self.defs,&self.assignments,kind).is_empty(){continue}
            let service=self.clone();
            access::provide(r,kind,move |h,e|report(service.resolve(h,e)));
        }
    }
    fn player_logged_in(&self,h:&mut dyn ServerHost,e:&mut PlayerLoggedInEvent<'_>){
        report(self.player(h,e.player));
    }
    fn player_clone(&self,h:&mut dyn ServerHost,e:&mut PlayerCloneEvent<'_>){
        report(Self::transfer(h,e.player,e.original));
    }
    fn player_respawned(&self,h:&mut dyn ServerHost,e:&mut PlayerRespawnedEvent<'_>){
        report(self.player(h,e.player));
    }
}

/// Only publish a completed operation. No editor escapes into the live owner.
pub(crate) fn change<R>(host:&mut dyn ServerHost,e:EntityRef,
    f:impl FnOnce(&mut Inventory,&dyn Rules,&dyn Host,Holder)->Result<(R,bool),Failure>)->Result<R,Failure>{
    let access=access::lookup(host,e).ok_or(Failure::Unavailable)?;
    let (holder,_)=target(host,e)?;
    let state=KEY.get_existing(host,holder)?.flatten().ok_or(Failure::Unavailable)?;
    let live=state.live.as_ref().filter(|l|l.wearer==e && l.owner.owns(&access))
        .ok_or(Failure::Changed)?;
    let mut inv=live.owner.with(|v|v.clone())?;
    let (result,commit)=f(&mut inv,live.rules.as_ref(),host,holder)?;
    if commit {publish(host,holder,e,live.rules.clone(),inv,Some(&state),vec![])?;}
    Ok(result)
}

use crate::equipment::Mode;

/// Clear the normal handler, including its inactive positions. Keep previous
/// snapshots for the ordinary next-tick change and unequip sequence.
pub fn clear_equipped(host: &mut dyn ServerHost, player: PlayerRef) -> Result<(), Failure> {
    if host.player(player.uuid()) != Some(player) { return Err(Failure::Changed); }
    change(host, player.entity(), |inv, _, _, _| Ok(((), inv.clear_equipped())))
}

pub fn insert(host:&mut dyn ServerHost,e:EntityRef,id:&str,index:usize,cosmetic:bool,
    stack:&ItemStack,max:u32,mode:Mode)->Result<Option<ItemStack>,Failure>{
    change(host,e,|inv,rules,h,_|{
        let snapshot = inv.clone();
        let rest=crate::extensions::with_inventory_scope(e, &snapshot, || {
            inv.insert(id,index,cosmetic,stack.clone(),max,mode,
                |ctx,value|rules.valid(h,e,ctx,value))
        });
        let moved=rest.as_ref().is_none_or(|s|s.count()<stack.count());
        Ok((rest,moved && mode==Mode::Commit))
    })
}

pub fn extract(host:&mut dyn ServerHost,e:EntityRef,id:&str,index:usize,cosmetic:bool,
    amount:u32,mode:Mode,
    max:impl FnOnce(&ItemStack)->u32)->Result<Option<ItemStack>,Failure>{
    change(host,e,|inv,rules,h,holder|{
        let snapshot = inv.clone();
        let mut decision=Ok(false);
        let out=crate::extensions::with_inventory_scope(e, &snapshot, || {
            inv.extract(id,index,cosmetic,amount,mode,|ctx,stack|{
                decision=rules.may_extract(h,e,holder,ctx,stack);
                matches!(decision,Ok(true))
            },max)
        });
        decision?;
        let commit=out.is_some() && mode==Mode::Commit;
        Ok((out,commit))
    })
}

pub fn flags(host:&mut dyn ServerHost,e:EntityRef,id:&str,index:usize,
    active:bool,render:bool)->Result<bool,Failure>{
    change(host,e,|inv,_,_,_|{
        let changed=inv.flags(id,index,active,render);
        Ok((changed,changed))
    })
}

/// Independent consumers use this for edits. Ordinary lookup stays read-only.
pub fn update<R>(host:&mut dyn ServerHost,e:EntityRef,
    f:impl FnOnce(&Access)->Result<R,access::Error>)->Result<R,Failure>{
    change(host,e,|inv,_,_,_|{
        let staged=Owner::new(inv.clone());
        let result=f(&staged.access())?;
        staged.with(|v|std::mem::swap(v,inv))?;
        Ok((result,true))
    })
}

#[derive(Clone, Debug)]
pub struct EquippedFromInventory {
    pub slot_id: String,
    pub index: usize,
    pub old: Option<ItemStack>,
}

#[derive(Clone, Debug)]
pub enum InventoryEquipResult {
    Equipped(EquippedFromInventory),
    Rejected { room_blocked: bool },
}

/// Equip a single item from the player's inventory into the first empty eligible
/// slot, or swap with the first occupied eligible slot when `allow_swap` is true.
pub fn equip_from_inventory(
    host: &mut dyn ServerHost,
    e: EntityRef,
    single: &ItemStack,
    cosmetic: bool,
    allow_swap: bool,
) -> Result<InventoryEquipResult, Failure> {
    change(host, e, |inv, rules, h, holder| {
        let snapshot = inv.clone();
        let mut empty_target = None;
        let mut swap_target = None;
        let mut room_blocked = false;
        crate::extensions::with_inventory_scope(e, &snapshot, || -> Result<(), Failure> {
            'outer: for (gidx, g) in snapshot.groups.iter().enumerate() {
                if cosmetic && !g.slot.add_cosmetic {
                    continue;
                }
                for (i, cell) in g.cells.iter().enumerate() {
                    if !cell.active {
                        continue;
                    }
                    let ctx = cell.context(&g.slot.id, i, cosmetic);
                    if !rules.valid(h, e, ctx, single) {
                        continue;
                    }
                    match &cell.stacks[cosmetic as usize] {
                        None => {
                            empty_target = Some((gidx, i));
                            break 'outer;
                        }
                        Some(old) => {
                            if !allow_swap {
                                room_blocked = true;
                                continue;
                            }
                            if swap_target.is_none()
                                && rules.may_extract(h, e, holder, ctx, Some(old))?
                            {
                                swap_target = Some((gidx, i));
                            }
                        }
                    }
                }
            }
            Ok(())
        })?;
        let Some((gidx, i)) = empty_target.or(swap_target) else {
            return Ok((InventoryEquipResult::Rejected { room_blocked }, false));
        };
        let g = &mut inv.groups[gidx];
        let old = g.cells[i].stacks[cosmetic as usize].replace(single.clone());
        Ok((
            InventoryEquipResult::Equipped(EquippedFromInventory {
                slot_id: g.slot.id.clone(),
                index: i,
                old,
            }),
            true,
        ))
    })
}

/// Equip an item in-hand on right-click using `Inventory::equip_from_use`,
/// honoring `CurioBehavior::can_equip_from_use` and `on_equip_from_use`.
pub fn equip_from_use(
    host: &mut dyn ServerHost,
    e: EntityRef,
    hand: &mut Option<ItemStack>,
    creative: bool,
) -> Result<bool, Failure> {
    if hand.is_none() {
        return Ok(false);
    }
    let mut equipped_ctx: Option<(String, usize)> = None;
    let changed = change(host, e, |inv, rules, h, holder| {
        let snapshot = inv.clone();
        let mut did_equip = false;
        crate::extensions::with_inventory_scope(e, &snapshot, || {
            did_equip = inv.equip_from_use(
                hand,
                creative,
                |ctx, stack| {
                    rules.valid(h, e, ctx, stack)
                        && crate::extensions::can_equip_from_use(h, e, ctx, stack)
                },
                |ctx, old, incoming| {
                    if matches!(rules.may_extract(h, e, holder, ctx, Some(old)), Ok(true)) {
                        old.count().min(incoming.count())
                    } else {
                        0
                    }
                },
                |ctx, _| {
                    equipped_ctx = Some((ctx.id.to_owned(), ctx.index));
                },
            );
        });
        Ok((did_equip, did_equip))
    })?;
    if changed && let Some((slot_id, index)) = equipped_ctx {
        change(host, e, |inv, _, h, _| {
            let Some(g) = inv.groups.iter_mut().find(|g| g.slot.id == slot_id) else {
                return Ok(((), false));
            };
            let Some(cell) = g.cells.get_mut(index) else {
                return Ok(((), false));
            };
            let ctx = cell.context(&g.slot.id, index, false);
            let Some(stack) = cell.stacks[0].as_mut() else {
                return Ok(((), false));
            };
            let before = stack.clone();
            // Run `on_equip_from_use` through a server-host callback outside `change`'s &dyn Host closure.
            let _ = (h, ctx, before);
            Ok(((), false))
        })?;
        // Invoke `on_equip_from_use` with `&mut dyn ServerHost` and re-publish if mutated.
        let mut mutated = false;
        let Some(access) = access::lookup(host, e) else {
            return Ok(changed);
        };
        let (holder, _) = target(host, e)?;
        let state = KEY.get_existing(host, holder)?.flatten().ok_or(Failure::Unavailable)?;
        let live = state
            .live
            .as_ref()
            .filter(|l| l.wearer == e && l.owner.owns(&access))
            .ok_or(Failure::Changed)?;
        let mut inv = live.owner.with(|v| v.clone())?;
        if let Some(g) = inv.groups.iter_mut().find(|g| g.slot.id == slot_id)
            && let Some(cell) = g.cells.get_mut(index)
            && let Some(mut stack) = cell.stacks[0].take()
        {
            let before = stack.clone();
            let ctx = cell.context(&g.slot.id, index, false);
            crate::extensions::on_equip_from_use(host, e, ctx, &mut stack);
            mutated = stack != before;
            cell.stacks[0] = Some(stack);
        }
        if mutated {
            publish(host, holder, e, live.rules.clone(), inv, Some(&state), vec![])?;
        }
    }
    Ok(changed)
}

pub(crate) fn client_saved(host: &mut dyn ClientHost, holder: Holder) -> Option<Arc<Compound>> {
    KEY.get_existing(host, holder)
        .ok()
        .flatten()
        .flatten()
        .map(|s| s.saved)
}

pub(crate) fn tick_live(
    host: &mut dyn ServerHost,
    e: EntityRef,
    force: bool,
    run: impl FnOnce(&mut Inventory, &mut dyn ServerHost, &mut Vec<ItemStack>) -> Result<(bool, bool), Failure>,
) -> Result<(), Failure> {
    let (holder, _) = target(host, e)?;
    let Some(state) = KEY.get_existing(host, holder)?.flatten() else {
        return Ok(());
    };
    let Some(live) = state.live.as_ref().filter(|l| l.wearer == e) else {
        return Ok(());
    };
    let needs_tick = live.owner.with(|inv| inv.needs_tick())?;
    if !force && !needs_tick {
        return Ok(());
    }
    let mut inv = live.owner.with(|v| v.clone())?;
    let mut invalid = Vec::new();
    let (persist_changed, diff_changed) = run(&mut inv, host, &mut invalid)?;
    if persist_changed {
        publish(host, holder, e, live.rules.clone(), inv, Some(&state), invalid)?;
    } else if diff_changed {
        live.owner.with(|v| *v = inv)?;
    }
    Ok(())
}
