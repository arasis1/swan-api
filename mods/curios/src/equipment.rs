//! One inventory per wearer. Only this owner holds mutable stacks.
use crate::slots::{Assignments, Definitions, Slot, validation::{EquipResult, Predicates, SlotResult}};
use mod_api::{Compound, ItemStack};

pub trait Stack: Clone {
    fn count(&self) -> u32;
    fn with_count(&self, count: u32) -> Self;
    fn compatible(&self, other: &Self) -> bool;
}

impl Stack for ItemStack {
    fn count(&self) -> u32 { ItemStack::count(self) }
    fn with_count(&self, count: u32) -> Self {
        let mut value = self.clone();
        value.set_count(count).expect("nonempty stack");
        value
    }
    fn compatible(&self, other: &Self) -> bool { self.is_stackable_with(other) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context<'a> {
    pub id: &'a str,
    pub index: usize,
    pub cosmetic: bool,
    pub visible: bool,
    pub active: bool,
}

impl Context<'_> {
    pub fn valid<E,S>(&self, who: &E, stack: &S, tags: &[String],
        predicates: &Predicates<'_, E,S>, assigned: &[Slot], server: &[Slot],
        can_equip: Option<&dyn Fn(&SlotResult<'_,E,S>) -> bool>,
        event: impl FnOnce(&SlotResult<'_,E,S>, EquipResult) -> EquipResult) -> bool {
        let result = SlotResult { id: self.id, index: self.index as i32, cosmetic: self.cosmetic,
            visible: self.visible, entity: Some(who), stack, tags };
        predicates.is_item_valid(&result, assigned, server, can_equip, |_| true, event)
    }
}

#[derive(Clone)]
pub struct Cell<S> {
    pub(crate) stacks: [Option<S>;2],
    pub(crate) active: bool,
    pub(crate) render: bool,
    previous: [Option<S>;2],
    was_active: bool,
}
impl<S> Default for Cell<S> {
    fn default() -> Self {
        Self { stacks: [None,None], previous: [None,None], active:true, render:true, was_active:true }
    }
}
impl<S> Cell<S> {
    pub(crate) fn context<'a>(&self, id: &'a str, index: usize, cosmetic: bool) -> Context<'a> {
        Context { id, index, cosmetic, visible: self.render, active:self.active }
    }
}
#[derive(Clone)]
pub(crate) struct Group<S> {
    pub slot: Slot,
    pub cells: Vec<Cell<S>>,
    pub persistent: Vec<Compound>,
    pub cached: Vec<Compound>,
    pub clear_cache: bool,
    pub pending_resize: bool,
}

#[derive(Clone)]
pub struct Inventory<S = ItemStack> {
    pub(crate) groups: Vec<Group<S>>,
}

pub fn assigned(defs: &Definitions, map: &Assignments, entity: &str) -> Vec<Slot> {
    let Some(ids) = map.by_entity.get(entity) else { return Vec::new() };
    defs.slots.iter().filter(|s| ids.contains(&s.id)).cloned().collect()
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Mode { Simulate, Commit }

/// An event can override either the binding effect or the item's refusal.
/// Creative bypasses the binding effect alone.
pub fn may_remove<S>(stack: Option<&S>, creative: bool,
    event: impl FnOnce(Option<&S>) -> EquipResult,
    bound: impl FnOnce(&S) -> bool, can_remove: impl FnOnce(&S) -> bool) -> bool {
    match event(stack) {
        EquipResult::False => false,
        EquipResult::True => true,
        EquipResult::Default => stack.is_none_or(|s| (creative || !bound(s)) && can_remove(s)),
    }
}

impl<S: Stack> Inventory<S> {
    pub fn new(slots: &[Slot]) -> Self {
        let mut groups: Vec<_> = slots.iter().cloned().map(|slot| Group {
            cells:(0..slot.size).map(|_| Cell::default()).collect(),
            slot, persistent:vec![], cached:vec![], clear_cache:false, pending_resize:false,
        }).collect();
        groups.sort_by(|a,b| a.slot.order.cmp(&b.slot.order).then(a.slot.id.cmp(&b.slot.id)));
        Self {groups}
    }
    pub(crate) fn clear_equipped(&mut self) -> bool {
        let mut changed = false;
        for cell in self.groups.iter_mut().flat_map(|group| &mut group.cells) {
            changed |= cell.stacks[0].take().is_some();
        }
        changed
    }

    pub fn handlers(&self) -> impl Iterator<Item=(&str,usize)> {
        self.groups.iter().map(|g| (g.slot.id.as_str(),g.cells.len()))
    }
    fn cell_mut(&mut self, id:&str, i:usize) -> Option<&mut Cell<S>> {
        self.groups.iter_mut().find(|g| g.slot.id==id)?.cells.get_mut(i)
    }
    pub fn flags(&mut self, id:&str, i:usize, active:bool, render:bool) -> bool {
        let Some(cell) = self.cell_mut(id,i) else {return false};
        cell.active=active;
        cell.render=render;
        true
    }
    pub fn get(&self, id:&str, i:usize, cosmetic:bool) -> Option<&S> {
        self.groups.iter().find(|g| g.slot.id==id)?.cells.get(i)?.stacks[cosmetic as usize].as_ref()
    }
    /// Uncached findCurios predicate overload, including the render flag in context.
    pub fn equipped(&self, include_inactive: bool) -> impl Iterator<Item=(Context<'_>,&S)> {
        self.groups.iter().flat_map(move |g| g.cells.iter().enumerate().filter_map(move |(i,c)| {
            if !include_inactive && !c.active { return None }
            Some((c.context(&g.slot.id,i,false),c.stacks[0].as_ref()?))
        }))
    }
    /// getStacks() visits real equipment even when inactive. The consumer chooses
    /// handler order (e.g. a Set traversal); indices within a handler ascend.
    pub fn edit_first<'a,R>(&mut self, order: impl IntoIterator<Item=&'a str>,
        mut matches: impl FnMut(&S)->bool, update: impl FnOnce(Context<'_>,&mut S)->R) -> Option<R> {
        for id in order {
            let Some(g) = self.groups.iter_mut().find(|g| g.slot.id==id) else { continue };
            for (i,cell) in g.cells.iter_mut().enumerate() {
                let ctx = cell.context(id,i,false);
                if let Some(stack) = cell.stacks[0].as_mut().filter(|s| matches(s)) {
                    return Some(update(ctx,stack))
                }
            }
        }
        None
    }
    /// The caller supplies the effective item max, including components.
    pub fn insert(&mut self,id:&str,i:usize,cosmetic:bool,stack:S,max:u32,mode:Mode,
        validate:impl FnOnce(Context<'_>,&S)->bool) -> Option<S> {
        let Some(cell)=self.cell_mut(id,i) else {return Some(stack)};
        if !validate(cell.context(id,i,cosmetic),&stack) {return Some(stack)}
        let dst=&mut cell.stacks[cosmetic as usize];
        if dst.as_ref().is_some_and(|s| !s.compatible(&stack)) {return Some(stack)}
        let old=dst.as_ref().map_or(0,Stack::count);
        let moved=stack.count().min(max.min(99).saturating_sub(old));
        if moved==0 {return Some(stack)}
        if mode==Mode::Commit { *dst=Some(stack.with_count(old+moved)); }
        (moved<stack.count()).then(||stack.with_count(stack.count()-moved))
    }
    pub fn extract(&mut self,id:&str,i:usize,cosmetic:bool,amount:u32,mode:Mode,
        allow:impl FnOnce(Context<'_>,Option<&S>)->bool,max:impl FnOnce(&S)->u32) -> Option<S> {
        let cell=self.cell_mut(id,i)?;
        let ctx=cell.context(id,i,cosmetic);
        let src=&mut cell.stacks[cosmetic as usize];
        if !allow(ctx,src.as_ref()) || amount==0 {return None}
        let stack=src.as_ref()?;
        let moved=amount.min(max(stack)).min(stack.count());
        if moved==0 {return None}
        let out=stack.with_count(moved);
        if mode==Mode::Commit {
            *src=(moved<stack.count()).then(||stack.with_count(stack.count()-moved));
        }
        Some(out)
    }
    /// Only called for an item with an ICurio capability. The first empty
    /// eligible slot wins over the first eligible simulated swap.
    pub fn equip_from_use(&mut self, hand:&mut Option<S>, creative:bool,
        mut eligible:impl FnMut(Context<'_>,&S)->bool,
        mut simulated_extract:impl FnMut(Context<'_>,&S,&S)->u32,
        equipped:impl FnOnce(Context<'_>,&mut S)) -> bool {
        let Some(incoming)=hand.as_ref() else {return false};
        let mut swap=None;
        'search: for (gidx,g) in self.groups.iter().enumerate() {
            for (i,cell) in g.cells.iter().enumerate() {
                let ctx=cell.context(&g.slot.id,i,false);
                if !cell.active || !eligible(ctx,incoming) {continue}
                match &cell.stacks[0] {
                    None => {swap=Some((gidx,i));break 'search}
                    Some(old) if swap.is_none() && simulated_extract(ctx,old,incoming)==incoming.count()
                        => swap=Some((gidx,i)),
                    _ => {}
                }
            }
        }
        let Some((gidx,i))=swap else {return false};
        let group=&mut self.groups[gidx];
        let cell=&mut group.cells[i];
        let old=cell.stacks[0].replace(incoming.clone());
        let ctx=cell.context(&group.slot.id,i,false);
        equipped(ctx,cell.stacks[0].as_mut().unwrap());
        if old.is_some() || !creative { *hand=old; }
        true
    }
}

pub trait Tick<S> {
    type Error;
    /// Resolve quick move, clear cached slot modifiers and return invalid stacks
    /// before acquiring the ordered handlers (CuriosEventHandler.tick).
    fn before_slots(&mut self, inventory:&mut Inventory<S>)->Result<(),Self::Error>;
    fn active_changed(&mut self,ctx:Context<'_>,stack:Option<&S>)->Result<(),Self::Error>;
    fn inventory_tick(&mut self,ctx:Context<'_>,stack:&mut S,slot:i32,selected:bool)->Result<(),Self::Error>;
    fn curio_tick(&mut self,ctx:Context<'_>,stack:&mut S)->Result<(),Self::Error>;
    fn sync(&mut self,ctx:Context<'_>,old:Option<&S>,new:Option<&S>)->Result<(),Self::Error>;
    fn change(&mut self,ctx:Context<'_>,old:Option<&S>,new:Option<&mut S>)->Result<(),Self::Error>;
}

impl<S:Stack> Inventory<S> {
    pub fn tick<T:Tick<S>>(&mut self,server:bool,events:&mut T)->Result<(),T::Error> {
        events.before_slots(self)?;
        for group in &mut self.groups {
            for (i,c) in group.cells.iter_mut().enumerate() {
                let ctx=c.context(&group.slot.id,i,false);
                if server && c.was_active!=c.active {
                    events.active_changed(ctx,c.stacks[0].as_ref())?;
                    c.was_active=c.active;
                }
                if c.active && let Some(stack)=&mut c.stacks[0] {
                    events.inventory_tick(ctx,stack,-1,false)?;
                    events.curio_tick(ctx,stack)?;
                }
                if !server {continue}
                for k in 0..2 {
                    let mut ctx=c.context(&group.slot.id,i,k==1);
                    if k==1 {ctx.visible=true;}
                    let old=c.previous[k].as_ref();
                    let now=&mut c.stacks[k];
                    if match (old,now.as_ref()) {
                        (None,None)=>true,
                        (Some(a),Some(b))=>a.count()==b.count() && a.compatible(b),
                        _=>false,
                    } {continue}
                    events.sync(ctx,old,now.as_ref())?;
                    if k==0 && ctx.active {events.change(ctx,old,now.as_mut())?;}
                    c.previous[k]=now.clone();
                }
            }
        }
        Ok(())
    }

    pub(crate) fn needs_tick(&self) -> bool {
        self.groups.iter().any(|g| {
            g.clear_cache || g.pending_resize || g.cells.iter().any(|c| {
                c.stacks.iter().any(Option::is_some)
                    || c.previous.iter().any(Option::is_some)
                    || c.was_active != c.active
            })
        })
    }
}
