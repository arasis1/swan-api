use super::*;
use crate::{Plugin, RecipeIngredient};
use mod_api::{prelude::*, __private::game::{self, BackendRefOf}, serde_json::json};
use std::cell::RefCell;

#[derive(Default)]
struct TestHost {
    packet: RefCell<Option<PayloadBytes>>,
    spectator: bool,
    pattern: bool,
    absent_peer: bool,
    generation: u64,
}

fn player() -> PlayerRef {
    game::player_ref(EntityRef::new(WorldEpoch::new(1), 1), 42)
}

impl Host for TestHost {
    fn backend(&self) -> Option<BackendRef<'_>> { Some(BackendRef::of(self)) }
}
mod_api::impl_host_areas!(TestHost);
impl ServerHost for TestHost {}
mod_api::impl_server_host_areas!(TestHost);
impl ClientHost for TestHost {}
mod_api::impl_client_host_areas!(TestHost, except(menus, payloads));
impl MenusClientHost for TestHost {
    fn screen_menu(&self) -> Option<MenuRef> { Some(game::menu_ref(player(), 4, self.generation)) }
}
impl PayloadsClientHost for TestHost {
    fn queue_payload_to_server(&self, id: &PayloadId, bytes: PayloadBytes) -> Result<PayloadAccepted, PayloadSendError> {
        assert_eq!(id.0, CHANNEL);
        if self.absent_peer { return Err(PayloadSendError::UnsupportedPeer(id.clone())); }
        self.packet.replace(Some(bytes));
        Ok(PayloadAccepted::Queued)
    }
}
impl Backend for TestHost {}
mod_api::impl_backend_areas!(TestHost, except(players, menus));
impl PlayersClientBackend for TestHost {}
impl PlayersBackend for TestHost {
    fn player_container_menu(&self, p: PlayerRef) -> Option<MenuRef> { Some(game::menu_ref(p, 4, 9)) }
    fn player_is_spectator(&self, _: PlayerRef) -> Option<bool> { Some(self.spectator) }
}
impl MenusClientBackend for TestHost {}
impl MenusBackend for TestHost {
    fn menu_container_id(&self, _: MenuRef) -> Option<i32> { Some(4) }
    fn menu_kind(&self, _: MenuRef) -> Option<Option<String>> {
        Some(Some(if self.pattern { "test:pattern" } else { "test:grid" }.into()))
    }
}

impl IPayloadContext for TestHost {
    fn player(&self) -> Result<PlayerRef, PayloadContextError> { Ok(player()) }
    fn flow(&self) -> PayloadDirection { PayloadDirection::ToServer }
    fn protocol(&self) -> PayloadProtocol { PayloadProtocol::Play }
    fn server_host(&mut self) -> Result<&mut dyn ServerHost, PayloadContextError> { Ok(self) }
    fn client_host(&mut self) -> Result<&mut dyn ClientHost, PayloadContextError> { unreachable!() }
    fn reply(&mut self, _: &PayloadId, _: PayloadBytes) -> Result<PayloadAccepted, PayloadSendError> { unreachable!() }
    fn check_payload_token(&self, _: &PayloadToken) -> Result<(), PayloadSendError> { unreachable!() }
    fn disconnect(&mut self, _: Text) { unreachable!() }
    fn enqueue_work(&mut self, _: Arc<dyn PayloadWork>) -> Result<PayloadWorkStatus, PayloadContextError> { unreachable!() }
}

fn recipe(count: u32) -> RecipeEntry {
    crate::recipes::parse_generic_recipe("test:make", "test:craft", &json!({
        "inputs": [{"ingredient":["#test:tag", {"item":"test:b","components":{"test:key":3}}],"count":count},
            {"item":"test:a","count":2}, {"fluid":"test:water","amount":1500}],
        "result":"test:output"
    }), &|_| vec!["test:a".into()]).unwrap()
}

struct Provider(bool);
impl Plugin for Provider {
    fn uid(&self) -> &'static str { "test:transfers" }
    fn register_recipes(&self, r: &mut Runtime) { r.add_recipe(recipe(1024)); }
    fn register_recipe_transfer_handlers(&self, r: &mut Registration) {
        r.add_universal("test:grid", &Provider(false));
        r.add("test:grid", "test:craft", &Provider(true));
        r.add_universal("test:pattern", &Provider(false));
    }
}

thread_local! { static APPLIED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) }; }

impl Handler for Provider {
    fn simulate(&self, _: &dyn ClientHost, _: MenuRef, r: &RecipeEntry, _: bool) -> Result<(), Error> {
        assert_eq!(r.inputs[0].alternatives, vec![
            RecipeIngredient::item("test:a", 1024, json!(null)),
            RecipeIngredient::item("test:b", 1024, json!({"test:key":3})),
        ]);
        assert_eq!(r.inputs[1].alternatives[0], RecipeIngredient::item("test:a", 2, json!(null)));
        assert_eq!(r.inputs[2].alternatives[0], RecipeIngredient::fluid("test:water", 1500, json!(null)));
        Ok(())
    }
    fn resolve(&self, _: &dyn ServerHost, _: PlayerRef, _: MenuRef, _: &str, _: &str) -> Option<RecipeEntry> {
        Some(recipe(7))
    }
    fn apply(&self, _: &mut dyn ServerHost, _: PlayerRef, _: MenuRef, r: &RecipeEntry, max: bool) -> Result<(), Error> {
        assert_eq!(r, &recipe(7));
        assert!(max);
        APPLIED.with_borrow_mut(|log| log.push(self.0));
        Ok(())
    }
}

#[test]
fn viewer_preview_shift_click_and_server_validation() {
    let _guard = crate::tests::SCREEN_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut rt = Runtime::default();
    rt.plugins.push(&Provider(true));
    rt.finish();
    let mut h = TestHost::default();
    let old = h.screen_menu().unwrap();
    h.generation += 1;
    assert_eq!(rt.request_transfer(&h, old, "test:grid", "test:craft", "test:make", true), Err(Error::Unsupported));
    crate::install(rt);
    assert!(crate::show_item_recipes("test:output"));
    let frame = crate::overlay_frame(100., 300., 480., 300., &[], [0.,0.], 1).viewer.unwrap();
    let [x,y,_,_] = frame.cards[0].transfer_rect();
    let view: ScreenView = mod_api::__private::built::ScreenView {
        id:"inventory", menu:Some("test:grid"), title:None, rect:[100.,10.,200.,200.],
        slots:45, mouse:[x+4., y+4.], partial_tick:0.
    }.into();
    let mut shown = false;
    crate::screen::preview_transfers(&h, &view, |_, active| shown = active);
    assert!(shown && h.packet.borrow().is_none());
    h.absent_peer = true;
    crate::hooks().screen_mouse_button_pressed_pre(&h, &mut ScreenMouseButtonPressedPreEvent {
        screen:&view, button:0, modifiers:1, cancelled:false
    });
    assert!(h.packet.borrow().is_none());
    assert!(crate::overlay_frame(100., 300., 480., 300., &[], view.mouse, 1).viewer.is_some());
    h.absent_peer = false;
    assert!(matches!(crate::hooks().screen_mouse_button_pressed_pre(&h, &mut ScreenMouseButtonPressedPreEvent {
        screen:&view, button:0, modifiers:1, cancelled:false
    }), Flow::Cancel));
    let packet = h.packet.take().unwrap();
    assert!(!String::from_utf8_lossy(&packet.0).contains("test:a"));
    crate::stop();
    let mut request = Request::decode(&packet.0).unwrap();
    let mut registry = Registration::default();
    Provider(true).register_recipe_transfer_handlers(&mut registry);
    assert!(registry.find("test:pattern", "test:other").is_some());
    assert!(registry.find("test:other", "test:craft").is_none());
    h.spectator = true;
    assert!(request.execute(&mut h, player(), &registry).is_none());
    h.spectator = false;
    request.window = 3;
    assert!(request.execute(&mut h, player(), &registry).is_none());
    request.window = 4;
    request.menu = "test:pattern".into();
    assert!(request.execute(&mut h, player(), &registry).is_none());
    request.menu = "test:grid".into();
    request.id = "test:forged".into();
    assert!(request.execute(&mut h, player(), &registry).is_none());
    assert!(APPLIED.take().is_empty());
    struct ServerPlugin;
    impl Plugin for ServerPlugin {
        fn uid(&self) -> &'static str { "test:server_transfers" }
        fn register_recipe_transfer_handlers(&self, r: &mut Registration) {
            Provider(true).register_recipe_transfer_handlers(r);
        }
    }
    assert!(crate::register_plugin(&ServerPlugin));
    let receiver = Receiver::default();
    receiver.handle(packet, &mut h).unwrap();
    assert_eq!(APPLIED.take(), [true]);
    h.pattern = true;
    request.menu = "test:pattern".into();
    request.id = "test:make".into();
    receiver.handle(request.encode().unwrap(), &mut h).unwrap();
    assert_eq!(APPLIED.take(), [false]);
}

#[test]
fn rejects_bad_packets_and_preserves_singular_alternatives() {
    assert!(Request::decode(&[0; LIMIT+1]).is_none());
    assert!(Request::decode(br#"[4,"m","c","r",false,42]"#).is_none());
    assert!(Request::decode(br#"[0,"m","c","r",false]"#).is_none());
    let r = crate::recipes::parse_generic_recipe("test:r","test:c",&json!({
        "ingredient":["test:a", "test:b"]
    }), &|_| vec![]).unwrap();
    assert_eq!(r.inputs.len(), 1);
    assert_eq!(r.inputs[0].alternatives.len(), 2);
}
