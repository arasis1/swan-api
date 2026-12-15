//! RenderJS 2101.2.4. Client scripts are compiled at load, never in a draw hook.

pub mod ids;

mod script;
mod draw;
mod files;
#[cfg(test)]
mod tests;

use mod_api::*;
use std::sync::{Arc, OnceLock, RwLock};
use script::{Event, Program};

#[doc(hidden)]
pub use draw::{take_transform, with_camera_hand};

#[derive(Clone, Default)]
struct Live(Arc<RwLock<Arc<Program>>>);

impl Live {
    fn run(&self, event: Event, host: &dyn ClientHost, draw: &mut dyn DrawContext, frame: draw::Frame) {
        let active = self.0.read().unwrap_or_else(|e| e.into_inner()).clone();
        active.run(event, host, draw, frame);
    }
}

// Native GUI calls have no item key registration to carry the client Live handle.
static CLIENT: OnceLock<Live> = OnceLock::new();

#[doc(hidden)]
pub struct GlobalDecorations(Arc<Program>);

#[doc(hidden)]
pub fn global_decorations() -> Option<GlobalDecorations> {
    let active = CLIENT.get()?.0.read().unwrap_or_else(|e| e.into_inner());
    (!active.global.is_empty()).then(|| GlobalDecorations(active.clone()))
}

impl GlobalDecorations {
    pub fn paint<D: DrawContext>(&self, host: &dyn ClientHost, draw: &mut D, stack: &ItemStack,
        offset: [f32; 2], stack_icon: impl Fn(&mut D, &ItemStack, [f32; 2], f32) -> bool) {
        let frame = draw::Frame { offset, stack: Some(stack), size: draw.size(), ..Default::default() };
        if let Err(e) = draw::paint(&mut draw::GuiPoses::default(), &self.0.global, host, draw, &frame,
            |hand| draw::camera(host, hand), stack_icon) {
            eprintln!("[renderjs] registerForAllItem: {e}");
        }
    }
}

struct Mod {
    files: OnceLock<Arc<files::Scripts>>,
    live: Live,
}

impl Default for Mod {
    fn default() -> Self {
        Self { files: OnceLock::new(), live: CLIENT.get_or_init(Live::default).clone() }
    }
}

pub fn is_client(dist: Dist) -> bool {
    dist == Dist::Client
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
        if !is_client(cx.dist()) { return; }
        let (scripts, initial) = match files::Scripts::open(cx, self.live.clone()) {
            Ok(pair) => pair,
            Err(e) => { cx.refuse(&e); return; }
        };
        for id in &scripts.items {
            let item = r.item_key(id);
            r.item_part(item, Decoration(id.clone(), self.live.clone()));
        }
        *self.live.0.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(initial);
        let _ = self.files.set(Arc::new(scripts));
    }

    fn add_client_reload_listeners(&self, _: &dyn ClientHost, e: &mut AddClientReloadListenersEvent<'_>) {
        if let Some(scripts) = self.files.get() {
            e.listeners.add_listener(files::id(), FileToIdConverter::json("renderjs").unwrap(),
                scripts.clone()).expect("duplicate renderjs client reload listener");
        }
    }

    fn render_gui_post(&self, host: &dyn ClientHost, e: &mut RenderGuiPostEvent<'_>) {
        self.live.run(Event::Hud, host, e.draw, draw::Frame::default());
    }

    fn screen_render_pre(&self, host: &dyn ClientHost, e: &mut ScreenRenderPreEvent<'_>) -> Flow {
        self.live.run(Event::Before, host, e.draw, draw::Frame::screen(e.screen));
        Flow::Continue
    }

    fn screen_render_post(&self, host: &dyn ClientHost, e: &mut ScreenRenderPostEvent<'_>) {
        self.live.run(Event::After, host, e.draw, draw::Frame::screen(e.screen));
    }

    fn render_living_pre(&self, host: &dyn ClientHost, e: &mut RenderLivingPreEvent<'_>) -> Flow {
        self.live.living(host, e.draw, false);
        Flow::Continue
    }

    fn render_living_post(&self, host: &dyn ClientHost, e: &mut RenderLivingPostEvent<'_>) {
        self.live.living(host, e.draw, true);
    }
}

impl Live {
    fn living(&self, host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext, post: bool) {
        let active = self.0.read().unwrap_or_else(|e| e.into_inner()).clone();
        active.living(host, draw, post);
    }
}

struct Decoration(String, Live);

#[mod_api::horizon_part]
impl ItemPart for Decoration {
    fn item_decorations(&self, host: &dyn ClientHost, e: &mut ItemDecorationsEvent<'_>) {
        self.1.run(Event::Item(self.0.clone()), host, e.draw, draw::Frame {
            offset: [e.x, e.y], stack: Some(e.stack), ..Default::default()
        });
    }
}
