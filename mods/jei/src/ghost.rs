//! Screen-specific JEI ghost drags. Register from the owner's client setup.
//! Targets and their callbacks belong to one press on one menu generation.
use crate::{Fluid, Item, Runtime, screen::pick};
#[cfg(test)]
#[path="ghost_tests.rs"]
mod tests;
use mod_api::{ClientHost, MenuRef, ScreenRenderPostEvent, ScreenView};
use std::{cell::RefCell, sync::{Arc,Mutex}, time::{Duration,Instant}};

type Area = [f32;4];
type Accept<T> = Box<dyn FnOnce(&mut dyn ClientHost,MenuRef,&T)>;

pub type Target=TypedTarget<Item>;
pub type FluidTarget=TypedTarget<Fluid>;

pub struct TypedTarget<T> {
    pub area: [f32;4],
    accept: Accept<T>,
}

impl<T> TypedTarget<T> {
    /// Absolute GUI pixels [left, top, width, height]. Capture the filter or
    /// slot ID here. Only the first matching callback runs, on release.
    pub fn new(area:[f32;4], accept:impl FnOnce(&mut dyn ClientHost,MenuRef,&T)+'static)->Self {
        Self {area,accept:Box::new(accept)}
    }
}

pub trait Handler: Sync {
    /// Preview uses false. On press JEI asks again and retains these targets.
    fn get_targets(&self,host:&dyn ClientHost,menu:MenuRef,screen:&ScreenView<'_>,
        item:&Item,do_start:bool)->Vec<Target>;
    fn get_fluid_targets(&self,_host:&dyn ClientHost,_menu:MenuRef,_screen:&ScreenView<'_>,
        _fluid:&Fluid,_do_start:bool)->Vec<FluidTarget> {Vec::new()}
    fn should_highlight_targets(&self)->bool {true}
    fn on_complete(&self) {}
}

type Registration = (&'static str,&'static dyn Handler);
static HANDLERS:Mutex<Vec<Registration>>=Mutex::new(Vec::new());

/// Multiple handlers for a menu run in registration order.
pub fn register(menu_id:&'static str,handler:&'static dyn Handler) {
    HANDLERS.lock().unwrap().push((menu_id,handler));
}

fn handlers(view:&ScreenView<'_>)->Vec<&'static dyn Handler> {
    HANDLERS.lock().unwrap().iter().filter_map(|&(id,h)|
        (Some(id)==view.menu).then_some(h)).collect()
}

fn contains([x,y,w,h]:Area,[a,b]:[f32;2])->bool {
    x<=a && a<x+w && y<=b && b<y+h
}

// Bind each callback to its original catalog index at target discovery.
fn targets(handler:&dyn Handler,h:&dyn ClientHost,menu:MenuRef,view:&ScreenView<'_>,
    rt:&Runtime,index:usize,start:bool)->Vec<TypedTarget<Runtime>> {
    if let Some(item)=rt.items.get(index) {
        handler.get_targets(h,menu,view,item,start).into_iter().map(|t|
            TypedTarget::new(t.area,move |h,m,r:&Runtime|(t.accept)(h,m,&r.items[index]))).collect()
    } else {
        let i=index-rt.items.len();
        handler.get_fluid_targets(h,menu,view,&rt.fluids[i],start).into_iter().map(|t|
            TypedTarget::new(t.area,move |h,m,r:&Runtime|(t.accept)(h,m,&r.fluids[i]))).collect()
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Sprite {Item(usize),Fluid(usize)}

struct Group {
    handler:&'static dyn Handler,
    highlight:bool,
    targets:Vec<TypedTarget<Runtime>>,
}
struct Drag {
    menu:MenuRef,
    rect:Area,
    source:Area,
    runtime:Arc<Runtime>,
    index:usize,
    groups:Vec<Group>,
    ready:Instant,
    release:Option<[f32;2]>,
}

impl Drag {
    fn sprite(&self)->Sprite {
        match self.runtime.items.get(self.index) {
            Some(i)=>Sprite::Item(i.handle),
            None=>Sprite::Fluid(self.index-self.runtime.items.len()),
        }
    }
    fn started(&self,now:Instant,mouse:[f32;2])->bool {
        let [x,y,w,h]=self.source;
        let dx=x+w/2.-mouse[0];
        let dy=y+h/2.-mouse[1];
        now>=self.ready && !contains(self.source,mouse) && dx*dx+dy*dy>64.
    }
    fn finish(self,host:&mut dyn ClientHost,mouse:[f32;2],now:Instant)->Option<Returning> {
        // A click or a short press isn't a completed drag (including onComplete).
        if !self.started(now,mouse) {return None;}
        let sprite=self.sprite();
        for group in self.groups {
            if let Some(target)=group.targets.into_iter().find(|t|contains(t.area,mouse)) {
                (target.accept)(host,self.menu,&self.runtime);
                group.handler.on_complete();
                return None;
            }
            group.handler.on_complete();
        }
        Some(Returning {sprite,from:[mouse[0]-8.,mouse[1]-8.],
            to:[self.source[0],self.source[1]],start:now})
    }
}

struct Returning {
    sprite:Sprite,
    from:[f32;2],
    to:[f32;2],
    start:Instant,
}
impl Returning {
    fn position(&self,now:Instant,width:f32)->Option<[f32;2]> {
        let dx=self.to[0]-self.from[0];
        let dy=self.to[1]-self.from[1];
        let duration=(500.*dx.hypot(dy)/width).round();
        let elapsed=now.saturating_duration_since(self.start).as_millis() as f32;
        if elapsed>duration {return None;}
        let t=elapsed/duration.max(1.);
        Some([self.from[0]+(dx*t+0.5).floor(),self.from[1]+(dy*t+0.5).floor()])
    }
}

#[derive(Default)]
struct State {
    active:Option<Drag>,
    preview:Option<(MenuRef,Area,usize,Vec<Area>)>,
    returning:Vec<Returning>,
}
thread_local! {static STATE:RefCell<State>=RefCell::default();}

pub fn cancel() {
    let old=STATE.take();
    if let Some(d)=old.active {
        for g in d.groups {g.handler.on_complete();}
    }
}

pub(crate) fn captured(h:&dyn ClientHost,view:&ScreenView<'_>,button:i32)->bool {
    if button!=0 {return false;}
    // A later listener may have cancelled a release between the two Pre
    // hooks. A new event must never inherit that pending drop.
    let Some((menu,rect,pending))=STATE.with_borrow(|s|s.active.as_ref()
        .map(|d|(d.menu,d.rect,d.release.is_some()))) else {return false;};
    if pending || Some(menu)!=h.screen_menu() || rect!=view.rect {
        cancel();
        return false;
    }
    true
}

pub(crate) fn press(h:&dyn ClientHost,view:&ScreenView<'_>,button:i32)->bool {
    if button!=0 || view.id!="inventory" || view.menu.is_none() {return false;}
    if captured(h,view,button) {return true;}
    let Some((runtime,index,source))=pick(view.mouse) else {return false;};
    let Some(menu)=h.screen_menu() else {return false;};
    let handlers=handlers(view);
    if handlers.is_empty() || !matches!(menu.carried(h),Some(None)) {return false;}
    let groups:Vec<_>=handlers.into_iter().filter_map(|handler|{
        let targets=targets(handler,h,menu,view,&runtime,index,true);
        (!targets.is_empty()).then(||Group{handler,targets,highlight:handler.should_highlight_targets()})
    }).collect();
    if groups.is_empty() {return false;}
    STATE.with_borrow_mut(|s|{
        s.preview=None;
        s.active=Some(Drag{menu,rect:view.rect,source,runtime,index,groups,
            ready:Instant::now()+Duration::from_millis(150),release:None});
    });
    true
}

// Horizon dispatches the immutable screen Pre before the mutable container
// Pre. The latter is the only place that passes a writable host to the owner.
pub(crate) fn release_position(h:&dyn ClientHost,view:&ScreenView<'_>,button:i32) {
    if captured(h,view,button) {
        STATE.with_borrow_mut(|s|s.active.as_mut().unwrap().release=Some(view.mouse));
    }
}

pub(crate) fn release(h:&mut dyn ClientHost,menu:MenuRef)->bool {
    let Some((owner,mouse))=STATE.with_borrow(|s|{
        let d=s.active.as_ref()?;
        Some((d.menu,d.release?))
    }) else {return false;};
    if owner!=menu || h.screen_menu()!=Some(owner) {cancel();return false;}
    let drag=STATE.with_borrow_mut(|s|s.active.take().unwrap());
    if let Some(back)=drag.finish(h,mouse,Instant::now()) {
        STATE.with_borrow_mut(|s|s.returning.push(back));
    }
    true
}

fn areas(h:&dyn ClientHost,view:&ScreenView<'_>)->Vec<Area> {
    if captured(h,view,0) {
        return STATE.with_borrow(|s|s.active.as_ref().unwrap().groups.iter()
            .filter(|g|g.highlight).flat_map(|g|g.targets.iter().map(|t|t.area)).collect());
    }
    let Some((rt,index,_))=pick(view.mouse) else {
        STATE.with_borrow_mut(|s|s.preview=None);
        return Vec::new();
    };
    let Some(menu)=h.screen_menu() else {return Vec::new();};
    if let Some(cached)=STATE.with_borrow(|s|s.preview.as_ref()
        .filter(|(m,r,i,_)|(*m,*r,*i)==(menu,view.rect,index)).map(|p|p.3.clone())) {
        return cached;
    }
    let areas:Vec<_>=handlers(view).into_iter().filter(|h|h.should_highlight_targets())
        .flat_map(|handler|targets(handler,h,menu,view,&rt,index,false))
        .map(|t|t.area).collect();
    STATE.with_borrow_mut(|s|s.preview=Some((menu,view.rect,index,areas.clone())));
    areas
}

pub(crate) fn is_active() -> bool {
    STATE.with_borrow(|s| s.active.is_some())
}

pub(crate) fn highlight(h:&dyn ClientHost,e:&mut ScreenRenderPostEvent<'_>) {
    if e.screen.menu.is_none() {return;}
    for area in areas(h,e.screen) {
        let hovered = contains(area, e.screen.mouse);
        let fill = if hovered { 0x804cc919 } else { 0x4013c90a };
        let border = if hovered { 0xFF7BFF40 } else { 0xB02BE022 };
        e.draw.fill(area, fill);
        let [x, y, w, h_] = area;
        if w >= 2.0 && h_ >= 2.0 {
            e.draw.fill([x, y, w, 1.0], border);
            e.draw.fill([x, y + h_ - 1.0, w, 1.0], border);
            e.draw.fill([x, y + 1.0, 1.0, h_ - 2.0], border);
            e.draw.fill([x + w - 1.0, y + 1.0, 1.0, h_ - 2.0], border);
        }
    }
}

/// Native renderer resolves the original stack, including its components.
pub fn sprites(mouse:[f32;2],width:f32)->Vec<(usize,[f32;2])> {
    ingredient_sprites(mouse,width).into_iter().filter_map(|(s,p)|match s {
        Sprite::Item(i)=>Some((i,p)),Sprite::Fluid(_)=>None,
    }).collect()
}

pub fn ingredient_sprites(mouse:[f32;2],width:f32)->Vec<(Sprite,[f32;2])> {
    let now=Instant::now();
    STATE.with_borrow_mut(|s|{
        let mut out=Vec::new();
        if let Some(d)=&s.active && d.started(now,mouse) {
            out.push((d.sprite(),[mouse[0]-8.,mouse[1]-8.]));
        }
        s.returning.retain(|back|{
            let Some(pos)=back.position(now,width) else {return false;};
            out.push((back.sprite,pos));
            true
        });
        out
    })
}
