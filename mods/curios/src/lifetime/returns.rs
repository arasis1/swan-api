//! CurioInventoryCapability.handleInvalidStacks, before equipment ticks.
use super::{Failure, Lifecycle, State, KEY, target};
use mod_api::*;
use std::{collections::VecDeque, sync::{Arc, Mutex}};

/// Five consecutive nextFloat calls on the wearer's own random source.
pub type WearerRandom = fn(&mut dyn ServerHost, EntityRef) -> [f32; 5];

// Attachment writes encode immediately. The guard also covers callbacks from
// the item handler or the spawned entity while the same wearer is draining.
#[derive(Clone,Default)]
pub(super) struct Pending {
    queue:Arc<VecDeque<Compound>>,
    draining:Arc<Mutex<()>>,
}
const FIELD:&str="InvalidStacks";

impl Pending {
    pub(super) fn decode(saved:&mut Compound)->Result<Self,AttachmentError>{
        let Some(tag)=saved.remove(&FIELD.into()) else {return Ok(Self::default())};
        let Tag::List(items)=tag else {return Err(AttachmentError::Decode)};
        let queue=items.into_iter().map(|item|match item {
            Tag::Compound(n)=>Ok(n), _=>Err(AttachmentError::Decode)
        }).collect::<Result<_,_>>()?;
        Ok(Self{queue:Arc::new(queue),..Self::default()})
    }

    pub(super) fn encode(&self,base:&Compound)->Result<Compound,AttachmentError>{
        let mut saved=base.clone();
        let queue=&self.queue;
        if !queue.is_empty(){
            saved.insert(FIELD.into(),Tag::List(queue.iter().cloned().map(Tag::Compound).collect()));
        }
        Ok(saved)
    }

    pub(super) fn append(h:&dyn Host,prior:Option<&State>,invalid:Vec<ItemStack>)->Result<Self,Failure>{
        let mut queue=match prior {
            Some(s)=>{
                let _guard=s.pending.draining.try_lock().map_err(|_|Failure::Changed)?;
                if invalid.is_empty(){return Ok(s.pending.clone())}
                (*s.pending.queue).clone()
            }
            None=>VecDeque::new(),
        };
        for stack in invalid {
            queue.push_back(stack.to_nbt(h).ok_or(Failure::Schema("invalid stack encoding"))?);
        }
        Ok(Self{queue:Arc::new(queue),..Self::default()})
    }
}

// A removed assignment may still own equipment. Probe the existing attachment
// before looking up the entity or reload generation, without creating a holder.
fn tick(h:&mut dyn ServerHost,holder:Holder,kind:&str,
    wearer:impl FnOnce(&dyn ServerHost)->Option<EntityRef>,
    generation:impl FnOnce(&dyn ServerHost)->Option<Lifecycle>)->Result<(),Failure>{
    let state=match KEY.get_existing(h,holder){
        Ok(Some(Some(state)))=>state,
        Ok(_)|Err(AttachmentError::MissingHolder)=>return Ok(()),
        Err(err)=>return Err(err.into()),
    };
    let Some(service)=generation(h) else {return Ok(())};
    if state.pending.queue.is_empty() && state.live.as_ref().is_some_and(|l|
        Arc::ptr_eq(&l.rules,&service.rules)){
        return Ok(())
    }
    let Some(wearer)=wearer(h) else {return Ok(())};
    if !wearer.level(h).is_some_and(|level|level.in_place(h)){return Ok(())}
    service.drain(h,wearer,holder,kind,state)
}

pub(crate) fn entity_post(h:&mut dyn ServerHost,t:&EntityTickPostEvent<'_>,
    generation:impl FnOnce(&dyn ServerHost)->Option<Lifecycle>){
    if t.kind!="minecraft:player" {
        super::report(tick(h,Holder::Entity(t.entity),t.kind,|h|h.entity(t.entity),generation));
    }
}

pub(crate) fn player_post(side:HostSide<'_>,t:&PlayerTickPostEvent,
    generation:impl FnOnce(&dyn ServerHost)->Option<Lifecycle>){
    if let HostSide::Server(h)=side {
        // PlayerTickEvent supplies the acting player, even outside the player list.
        super::report(tick(h,Holder::Player(t.player.uuid()),"minecraft:player",
            |_|Some(t.player.entity()),generation));
    }
}

impl Lifecycle {
    pub fn handle_invalid_stacks(&self,h:&mut dyn ServerHost,e:EntityRef)->Result<(),Failure>{
        let (holder,kind)=target(h,e)?;
        let Some(state)=KEY.get_existing(h,holder)?.flatten() else {return Ok(())};
        self.drain(h,e,holder,&kind,state)
    }
    fn drain(&self,h:&mut dyn ServerHost,e:EntityRef,holder:Holder,kind:&str,mut state:State)->Result<(),Failure>{
        if !state.live.as_ref().is_some_and(|l|l.wearer==e && Arc::ptr_eq(&l.rules,&self.rules)){
            self.refresh_holder(h,e,holder,kind,Some(state))?;
            state=KEY.get_existing(h,holder)?.flatten().ok_or(Failure::Changed)?;
        }
        if state.pending.queue.is_empty(){return Ok(())}
        let draining=state.pending.draining.clone();
        let _guard=draining.try_lock().map_err(|_|Failure::Changed)?;
        while let Some(front)=state.pending.queue.front(){
            let stack=ItemStack::from_nbt(h,front).ok_or(Failure::Schema("invalid stack decoding"))?;
            let mut next=state.clone();
            Arc::make_mut(&mut next.pending.queue).pop_front();
            // Reserve this entry before any irreversible world write. A refused
            // store leaves the previous generation and all destinations intact.
            if matches!(holder,Holder::Player(_)){
                if let Some(nbt)=give(h,e,stack,holder,&next)? {
                    Arc::make_mut(&mut state.pending.queue)[0]=nbt;
                    KEY.set(h,holder,Some(state.clone()))?;
                    return Err(Failure::PendingReturn(state.pending.queue.len()))
                }
            } else {
                let draw=self.rules.wearer_random().ok_or(Failure::Unavailable)?;
                KEY.set(h,holder,Some(next.clone()))?;
                let Ok(Some(item))=e.spawn_at_location(h,stack,1.) else {
                    KEY.set(h,holder,Some(state.clone()))?;
                    return Err(Failure::PendingReturn(state.pending.queue.len()))
                };
                let [x,y,z]=item.velocity(h).ok_or(Failure::Unavailable)?;
                let [a,b,c,d,f]=draw(h,e);
                if !item.set_velocity(h,[x+((a-b)*0.1) as f64,y+(c*0.05) as f64,z+((d-f)*0.1) as f64]){
                    return Err(Failure::Unavailable)
                }
            }
            state=next;
        }
        Ok(())
    }
}

// NeoForge PlayerMainInvWrapper excludes armor and offhand. Fill compatible
// stacks before empty slots. Encode a partial remainder before committing.
fn give(h:&mut dyn ServerHost,e:EntityRef,stack:ItemStack,holder:Holder,next:&State)
    ->Result<Option<Compound>,Failure>{
    let level=e.level(h).ok_or(Failure::Unavailable)?;
    let [x,y,z]=e.position(h).ok_or(Failure::Unavailable)?;
    let inv=e.capability(h,&ENTITY_ITEMS,()).ok_or(Failure::Unavailable)?;
    let resource=ItemResource::of(&stack);
    let mut remaining=stack.count();
    let mut random=level.random(h).ok_or(Failure::Unavailable)?;
    let rest=h.transaction(|h,tx|{
        for empty in [false,true] {
            for i in 0..inv.size(h).min(36){
                match inv.resource(h,i){
                    Some(r) if !empty && r==resource=>(),
                    None if empty=>(),
                    _=>continue,
                }
                remaining=remaining.checked_sub(inv.insert(h,tx,i,&resource,remaining))
                    .ok_or(Failure::Changed)?;
                if remaining==0{KEY.set(h,holder,Some(next.clone()))?;return Ok(None)}
            }
        }
        let mut rest=stack.clone();
        rest.set_count(remaining).map_err(|_|Failure::Changed)?;
        let nbt=rest.to_nbt(h).ok_or(Failure::Schema("return remainder"))?;
        KEY.set(h,holder,Some(next.clone()))?;
        Ok::<_,Failure>(Some((rest,nbt)))
    })?;
    if remaining!=stack.count(){
        let pitch=((random.next_float()-random.next_float())*0.7+1.)*2.;
        level.set_random(h,random);
        level.play_sound(h,"minecraft:entity.item.pickup",[x,y+0.5,z],SoundSource::Players,0.2,pitch);
    }
    if let Some((rest,nbt))=rest &&
        !matches!(level.spawn_item_with_motion(h,x,y+0.5,z,rest,[0.,0.2,0.],40),Ok(Some(_))){
        return Ok(Some(nbt))
    }
    Ok(None)
}
