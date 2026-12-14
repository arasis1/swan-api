use crate::{Runtime, request_refresh};
use mod_api::*;
use std::sync::{Arc,Mutex,LazyLock};

#[derive(Default)]
struct Overlay {
    text: String,
    focus: bool,
    page: usize,
    pages: usize,
    bounds: Option<[f32;4]>,
    runtime: Option<Arc<Runtime>>,
    dirty: bool,
    indices: Vec<usize>,
    cells: Vec<(usize,f32,f32)>,
}
static GUI: LazyLock<Mutex<Overlay>> = LazyLock::new(Default::default);

pub struct Frame {
    pub slots: Vec<(usize,f32,f32)>,
    pub fluid_slots: Vec<(usize,f32,f32)>,
    pub bounds: [f32;4],
    pub text: String,
    pub focused: bool,
    pub page: usize,
    pub pages: usize,
}

pub fn runtime() -> Option<Arc<Runtime>> {
    GUI.lock().unwrap().runtime.clone()
}

/// Hit-test the most recently rendered page in scaled GUI coordinates.
pub fn item_under_mouse<R>(mouse:[f32;2], read:impl FnOnce(&crate::Item)->R)->Option<R> {
    let (rt,index,_)=pick(mouse)?;
    Some(read(rt.items.get(index)?))
}

pub fn fluid_under_mouse<R>(mouse:[f32;2],read:impl FnOnce(&crate::Fluid)->R)->Option<R> {
    let (rt,index,_)=pick(mouse)?;
    Some(read(rt.fluids.get(index.checked_sub(rt.items.len())?)?))
}

pub(super) fn pick(mouse:[f32;2])->Option<(Arc<Runtime>,usize,[f32;4])> {
    let gui=GUI.lock().unwrap();
    let (index,area)=gui.hit(mouse)?;
    Some((gui.runtime.clone()?,index,area))
}

/// Read the full filtered list, including entries outside the current page.
pub fn filtered_items<R>(read:impl FnOnce(&Runtime,&[usize])->R)->Option<R> {
    let (runtime,text)={
        let gui=GUI.lock().unwrap();
        (gui.runtime.clone()?,gui.text.clone())
    };
    let indices=runtime.filtered(&text);
    Some(read(&runtime,&indices))
}

pub fn install(runtime:Runtime) {
    crate::ghost::cancel();
    let mut gui=GUI.lock().unwrap();
    gui.runtime=Some(Arc::new(runtime));
    gui.cells.clear();
    gui.dirty=true;
    gui.page=0;
}

pub fn stop() {
    crate::ghost::cancel();
    let old={let mut gui=GUI.lock().unwrap();gui.bounds=None;gui.focus=false;gui.runtime.take()};
    if let Some(rt)=old {
        for p in &rt.plugins {p.on_runtime_unavailable();}
    }
}

pub fn frame(right:f32,width:f32,height:f32,excluded:&[[f32;4]]) -> Option<Frame> {
    GUI.lock().unwrap().layout(right,width,height,excluded)
}

impl Overlay {
    fn hit(&self,[x,y]:[f32;2])->Option<(usize,[f32;4])> {
        self.bounds?;
        self.cells.iter().find_map(|&(i,a,b)|
            ((a-1. .. a+17.).contains(&x) && (b-1. .. b+17.).contains(&y))
                .then_some((i,[a-1.,b-1.,18.,18.])))
    }
    fn layout(&mut self,right:f32,width:f32,height:f32,excluded:&[[f32;4]]) -> Option<Frame> {
        self.bounds=None;
        let runtime=self.runtime.as_ref()?;
        let cols=(((width-right-4.)/18.) as usize).min(9);
        let rows=(((height-44.)/18.) as usize).min(16);
        if cols<2 || rows==0 {self.focus=false;return None;}
        let w=cols as f32*18.;
        let x=width-w-2.;
        let mut cells=Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                let left=x+18.*col as f32;
                let top=22.+18.*row as f32;
                if !excluded.iter().any(|&[a,b,c,d]| left<a+c && left+18.>a && top<b+d && top+18.>b) {
                    cells.push((left+1.,top+1.));
                }
            }
        }
        if cells.is_empty() {self.focus=false;return None;}
        if self.dirty {
            self.indices=crate::search::filter(runtime,&self.text);
            self.dirty=false;
        }
        self.pages=self.indices.len().div_ceil(cells.len()).max(1);
        self.page=self.page.min(self.pages-1);
        self.cells=self.indices.iter().skip(self.page*cells.len()).zip(cells)
            .map(|(&i,(x,y))|(i,x,y)).collect();
        let mut slots=Vec::new();
        let mut fluid_slots=Vec::new();
        for &(i,x,y) in &self.cells {
            if let Some(item)=runtime.items.get(i) {slots.push((item.handle,x,y));}
            else {fluid_slots.push((i-runtime.items.len(),x,y));}
        }
        let bounds=[x,2.,w,height-4.];
        self.bounds=Some(bounds);
        Some(Frame {slots,fluid_slots,bounds,text:self.text.clone(),focused:self.focus,page:self.page+1,pages:self.pages})
    }
    fn turn(&mut self,next:bool) {
        self.page=(self.page+if next {1} else {self.pages-1})%self.pages;
    }
    fn click(&mut self,[mx,my]:[f32;2],button:i32)->Flow {
        self.focus=false;
        let Some([x,y,w,h])=self.bounds else {return Flow::Continue};
        if !(x..x+w).contains(&mx) {return Flow::Continue;}
        if (y+h-18. .. y+h).contains(&my) {
            self.focus=true;
            if button==1 {self.text.clear();self.changed();}
            return Flow::Cancel;
        }
        if (y..y+18.).contains(&my) && (mx<x+18. || mx>=x+w-18.) {
            self.turn(mx>=x+w-18.);
            return Flow::Cancel;
        }
        Flow::Continue
    }
    fn changed(&mut self) {self.page=0;self.dirty=true;}
    fn typed(&mut self,c:char)->Flow {
        if !self.focus || c.is_control() {return Flow::Continue;}
        self.text.push(c);
        self.changed();
        Flow::Cancel
    }
    fn key(&mut self,key:&str)->Flow {
        if !self.focus {return Flow::Continue;}
        match key {
            "key.keyboard.backspace"=>{self.text.pop();self.changed();}
            "key.keyboard.escape"|"key.keyboard.enter"=>self.focus=false,
            _=>{}
        }
        Flow::Cancel
    }
}

#[cfg(test)]
#[test]
fn input_to_grid() {
    let mut runtime=Runtime::default();
    for (index,name) in ["Apple","Oak","Oak Leaf","Oak Wood","Acacia"].iter().enumerate() {
        runtime.add_item(index,&format!("test:{index}"),serde_json::Value::Null,
            "Test",&[],false,||vec![name.to_string()]);
    }
    runtime.finish();
    let mut gui=Overlay{runtime:Some(Arc::new(runtime)),dirty:true,..Default::default()};
    let draw=|gui:&mut Overlay|gui.layout(100.,140.,70.,&[]).unwrap();
    let first=draw(&mut gui);
    assert_eq!((first.page,first.pages),(1,3));
    gui.click([110.,60.],0);
    gui.typed('o');
    gui.typed('a');
    gui.typed('x');
    assert!(draw(&mut gui).slots.is_empty());
    gui.key("key.keyboard.backspace");
    assert_eq!(draw(&mut gui).slots[0].0,1);
    gui.click([135.,8.],0);
    let next=draw(&mut gui);
    assert_eq!((next.page,next.pages,next.slots[0].0),(2,2,3));
    gui.click([110.,60.],1);
    assert_eq!(draw(&mut gui).slots[0].0,0);
    let blocked=gui.layout(100.,140.,70.,&[[102.,22.,18.,18.]]).unwrap();
    assert_eq!(blocked.slots,[(0,121.,23.)]);
    assert_eq!(gui.hit([119.,22.]),None);
    assert_eq!(gui.hit([120.,22.]),Some((0,[120.,22.,18.,18.])));
    assert_eq!(gui.hit([138.,22.]),None);
    assert!(gui.layout(120.,140.,70.,&[]).is_none());
    assert!(!gui.focus);
}

#[derive(Default)]
pub struct Mod;
#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn screen_opening(&self,_:&dyn ClientHost,_:&mut ScreenOpeningEvent<'_>)->Option<ScreenOpening>{
        let mut gui=GUI.lock().unwrap();
        gui.focus=false;
        gui.bounds=None;
        None
    }
    fn screen_closing(&self,_:&dyn ClientHost,_:&mut ScreenClosingEvent<'_>){
        crate::ghost::cancel();
        let mut gui=GUI.lock().unwrap();
        gui.bounds=None;
        gui.focus=false;
    }
    fn screen_render_post(&self,h:&dyn ClientHost,e:&mut ScreenRenderPostEvent<'_>){
        crate::ghost::highlight(h,e);
    }
    fn screen_mouse_button_pressed_pre(&self,h:&dyn ClientHost,e:&mut ScreenMouseButtonPressedPreEvent<'_>)->Flow{
        if e.cancelled {return Flow::Continue;}
        if crate::ghost::press(h,e.screen,e.button) {
            GUI.lock().unwrap().focus=false;
            return Flow::Cancel;
        }
        GUI.lock().unwrap().click(e.screen.mouse,e.button)
    }
    fn screen_mouse_dragged_pre(&self,h:&dyn ClientHost,e:&mut ScreenMouseDraggedPreEvent<'_>)->Flow{
        if !e.cancelled && crate::ghost::captured(h,e.screen,e.button) {Flow::Cancel} else {Flow::Continue}
    }
    fn screen_mouse_button_released_pre(&self,h:&dyn ClientHost,e:&mut ScreenMouseButtonReleasedPreEvent<'_>)->Flow{
        if e.cancelled && e.button==0 {crate::ghost::cancel();}
        else {crate::ghost::release_position(h,e.screen,e.button);}
        Flow::Continue
    }
    fn container_mouse_input_pre(&self,h:&mut dyn ClientHost,e:&mut ContainerMouseInputPreEvent)->Flow{
        if matches!(e.input,ContainerMouseInput::Button{button:0,pressed:false}) {
            if e.cancelled {crate::ghost::cancel();}
            else if crate::ghost::release(h,e.menu) {return Flow::Cancel;}
        }
        Flow::Continue
    }
    fn screen_mouse_scrolled_pre(&self,_:&dyn ClientHost,e:&mut ScreenMouseScrolledPreEvent<'_>)->Flow{
        let mut gui=GUI.lock().unwrap();
        if let Some([x,y,w,h])=gui.bounds {
            let [a,b]=e.screen.mouse;
            if (x..x+w).contains(&a) && (y..y+h).contains(&b) && e.scroll[1]!=0. {
                gui.turn(e.scroll[1]<0.);
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }
    fn screen_key_pressed_pre(&self,_:&dyn ClientHost,e:&mut ScreenKeyPressedPreEvent<'_>)->Flow{
        GUI.lock().unwrap().key(e.key)
    }
    fn screen_char_typed_pre(&self,_:&dyn ClientHost,e:&mut ScreenCharTypedPreEvent<'_>)->Flow{
        GUI.lock().unwrap().typed(e.c)
    }
    fn client_player_logging_out(&self,_:&mut dyn ClientHost,_:&mut ClientPlayerLoggingOutEvent){
        stop();
        *GUI.lock().unwrap()=Overlay::default();
        request_refresh();
    }
}
