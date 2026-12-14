use super::*;
use crate::Item;
use mod_api::{*,prelude::*,__private::game::{self,BackendRefOf},serde_json::json};

struct Client(MenuRef,bool);
impl Host for Client {
    fn backend(&self)->Option<BackendRef<'_>> {Some(BackendRef::of(self))}
}
mod_api::impl_host_areas!(Client);
impl ClientHost for Client {}
mod_api::impl_client_host_areas!(Client,except(menus));
impl MenusClientHost for Client {
    fn screen_menu(&self)->Option<MenuRef> {Some(self.0)}
}
impl Backend for Client {}
mod_api::impl_backend_areas!(Client,except(menus));
impl MenusClientBackend for Client {}
impl MenusBackend for Client {
    fn menu_carried(&self,menu:MenuRef)->Option<Option<ItemStack>> {
        (self.0==menu && self.1).then_some(None)
    }
}

fn menu(generation:u64)->MenuRef {
    let player=game::player_ref(EntityRef::new(WorldEpoch::new(1),1),42);
    game::menu_ref(player,4,generation)
}

fn view(kind:&'static str,mouse:[f32;2])->ScreenView<'static> {
    mod_api::__private::built::ScreenView {
        id:"inventory",menu:Some(kind),title:None,rect:[20.,10.,80.,100.],
        slots:45,mouse,partial_tick:0.
    }.into()
}

thread_local! { static LOG:RefCell<Vec<i32>>=RefCell::default(); }
fn record(n:i32){LOG.with_borrow_mut(|v|v.push(n));}
fn check(expected:&[i32]){assert_eq!(LOG.take(),expected);}

struct Filter(i32);
impl Handler for Filter {
    fn should_highlight_targets(&self)->bool {self.0!=3}
    fn get_targets(&self,_:&dyn ClientHost,m:MenuRef,v:&ScreenView<'_>,item:&Item,start:bool)->Vec<Target>{
        assert_eq!(item.components["flavor"],"red");
        record(if start {self.0} else {-self.0});
        let id=self.0;
        if id==4 {return vec![];}
        let [x,y,..]=v.rect;
        let left=if id==1 {x+1.} else {x+30.};
        vec![Target::new([left,y+10.,17.,17.],move|host,menu,item|{
            assert_eq!(m,menu);
            assert_eq!(host.screen_menu(),Some(m));
            assert_eq!((item.id.as_str(),item.count,item.damage),("test:sample",3,7));
            assert_eq!(item.components["flavor"],"red");
            assert!(crate::runtime().is_some());
            record(id*10);
        })]
    }
    fn on_complete(&self){record(self.0*100);}
}

fn advance() {
    STATE.with_borrow_mut(|s|s.active.as_mut().unwrap().ready-=Duration::from_secs(1));
}

#[test]
fn fluid_registration_search_and_typed_drop() {
    let _guard=crate::tests::SCREEN_TEST.lock().unwrap_or_else(|e|e.into_inner());
    struct Variants;
    impl crate::Plugin for Variants {
        fn uid(&self)->&'static str {"test:fluid_variants"}
        fn fluid_subtype(&self,_:&str,c:&serde_json::Value)->Option<serde_json::Value> {
            c.get("flavor").cloned()
        }
        fn register_ingredients(&self,rt:&mut Runtime) {
            for (name,amount,patch) in [
                ("Old",1000,json!({"flavor":"red"})),
                ("Blue",1000,json!({"flavor":"blue"})),
                ("Cherry",250,json!({"flavor":"red","other":42})),
            ] {
                rt.add_fluid("test:water",true,patch,amount,"Test Mod",&["c:juices".into()],name).unwrap();
            }
        }
    }
    struct Wet;
    impl Handler for Wet {
        fn get_targets(&self,_:&dyn ClientHost,_:MenuRef,_:&ScreenView<'_>,_:&Item,_:bool)->Vec<Target> {
            panic!("fluid routed to item handler")
        }
        fn get_fluid_targets(&self,_:&dyn ClientHost,m:MenuRef,_:&ScreenView<'_>,f:&Fluid,start:bool)->Vec<FluidTarget> {
            assert_eq!(f.display_name,"Cherry");
            record(if start {1} else {-1});
            vec![FluidTarget::new([50.,20.,16.,16.],move|host,menu,f|{
                assert_eq!(host.screen_menu(),Some(m));
                assert_eq!(menu,m);
                assert_eq!((f.id.as_str(),f.amount),("test:water",250));
                assert_eq!(f.components,json!({"flavor":"red","other":42}));
                record(2);
            })]
        }
        fn on_complete(&self){record(3);}
    }
    let mut rt=Runtime::default();
    rt.plugins.push(&Variants);
    rt.add_item(0,"test:water",json!({}),"Test Mod",&[],false,||vec!["Bottle".into()]).unwrap();
    for (id,source,amount) in [("minecraft:empty",true,1000),("test:stream",false,1000),("test:dry",true,0)] {
        assert!(rt.add_fluid(id,source,json!({}),amount,"Test Mod",&[],id).is_none());
    }
    rt.add_fluid("test:hidden",true,json!({}),1000,"Test Mod",&[crate::HIDDEN_TAG.into()],"Hidden").unwrap();
    rt.finish();
    assert_eq!(rt.fluids.len(),3);
    assert_eq!(rt.filtered_fluids("@testmod #juices -blue"),[1]);
    assert!(rt.filtered_fluids("old | hidden | $cherry").is_empty());
    assert_eq!(rt.filtered_fluids(""),[1,2]);
    assert!(rt.filtered("cherry -blue").is_empty());
    assert_eq!(rt.filtered(""),[0]);
    rt.remove_fluids(|f|f.components["flavor"]=="blue");
    assert_eq!(rt.filtered_fluids(""),[1]);
    rt.add_fluid("test:water",true,json!({"flavor":"blue"}),1,"Test Mod",&[],"Replacement").unwrap();
    assert_eq!(rt.filtered_fluids("blue"),[2]);
    rt.remove_fluids(|f|f.amount==1);
    assert_eq!(rt.filtered_fluids(""),[1]);
    crate::install(rt);
    let page=crate::frame(100.,220.,120.,&[]).unwrap();
    assert_eq!(page.slots.len(),1);
    let (i,x,y)=page.fluid_slots[0];
    assert_eq!(i,1);
    assert_eq!(x,page.slots[0].1+18.);
    assert_eq!(crate::item_under_mouse([x,y],|i|i.handle),None);
    assert_eq!(crate::fluid_under_mouse([x,y],|f|f.amount),Some(250));
    let mut host=Client(menu(4),true);
    let origin=view("test:wet",[x,y]);
    let target=view("test:wet",[50.,20.]);
    register("test:wet",&Filter(1));
    assert!(!press(&host,&origin,0));
    register("test:wet",&Wet);
    assert_eq!(areas(&host,&origin),[[50.,20.,16.,16.]]);
    assert!(press(&host,&origin,0));
    advance();
    assert_eq!(ingredient_sprites(target.mouse,220.),[(Sprite::Fluid(1),[42.,12.])]);
    assert!(sprites(target.mouse,220.).is_empty());
    release_position(&host,&target,0);
    assert!(release(&mut host,menu(4)));
    check(&[-1,1,2,3]);
    assert!(press(&host,&origin,0));
    advance();
    release_position(&host,&view("test:wet",[66.,20.]),0);
    assert!(release(&mut host,menu(4)));
    STATE.with_borrow(|s|assert_eq!(s.returning[0].sprite,Sprite::Fluid(1)));
    check(&[1,3]);
    assert!(press(&host,&origin,0));
    advance();
    release_position(&host,&target,0);
    let result=crate::hooks().container_mouse_input_pre(&mut host,&mut ContainerMouseInputPreEvent{
        menu:menu(4),input:ContainerMouseInput::Button{button:0,pressed:false},modifiers:0,cancelled:true
    });
    assert!(matches!(result,Flow::Continue));
    assert!(!release(&mut host,menu(4)));
    check(&[1,3]);
    assert!(press(&host,&origin,0));
    crate::stop();
    check(&[1,3]);
}

#[test]
fn overlay_to_owner_only_on_eligible_drop() {
    let _guard=crate::tests::SCREEN_TEST.lock().unwrap_or_else(|e|e.into_inner());
    let mut rt=Runtime::default();
    let item=rt.add_item(17,"test:sample",json!({"flavor":"red"}),"Test",&[],false,||vec!["Sample".into()]).unwrap();
    item.count=3;
    item.damage=7;
    rt.finish();
    crate::install(rt);
    let page=crate::frame(100.,220.,120.,&[]).unwrap();
    let (_,x,y)=page.slots[0];
    let mut host=Client(menu(1),true);
    let origin=view("test:filters",[x+8.,y+8.]);
    let target=view("test:filters",[50.,20.]);
    register("test:filters",&Filter(1));
    register("test:filters",&Filter(2));
    register("test:filters",&Filter(3));
    register("test:empty",&Filter(4));
    let hooks=crate::hooks();
    let down=|h:&Client,screen:&ScreenView,button,cancelled| {
        hooks.screen_mouse_button_pressed_pre(h,&mut ScreenMouseButtonPressedPreEvent{
            screen,button,modifiers:0,cancelled
        })
    };
    let up=|h:&mut Client,screen:&ScreenView| {
        let pre=hooks.screen_mouse_button_released_pre(h,&mut ScreenMouseButtonReleasedPreEvent{
            screen,button:0,modifiers:0,cancelled:false
        });
        assert!(matches!(pre,Flow::Continue));
        let menu=h.0;
        hooks.container_mouse_input_pre(h,&mut ContainerMouseInputPreEvent{
            menu,input:ContainerMouseInput::Button{button:0,pressed:false},modifiers:0,cancelled:false
        })
    };
    assert!(matches!(down(&host,&view("test:other",origin.mouse),0,false),Flow::Continue));
    assert!(matches!(down(&host,&origin,0,true),Flow::Continue));
    assert!(matches!(up(&mut host,&target),Flow::Continue));
    assert!(!press(&host,&origin,1));
    assert!(!press(&host,&target,0));
    host.1=false;
    assert!(!press(&host,&origin,0));
    host.1=true;
    assert!(!press(&host,&view("test:empty",origin.mouse),0));
    check(&[4]);
    for _ in 0..2 {
        assert_eq!(areas(&host,&origin),[[21.,20.,17.,17.],[50.,20.,17.,17.]]);
    }
    check(&[-1,-2]);
    assert!(matches!(down(&host,&origin,0,false),Flow::Cancel));
    assert!(matches!(down(&host,&origin,0,false),Flow::Cancel));
    assert!(matches!(hooks.screen_mouse_dragged_pre(&host,&mut ScreenMouseDraggedPreEvent{
        screen:&target,button:0,delta:[-1.,0.],modifiers:0,cancelled:false
    }),Flow::Cancel));
    assert!(!captured(&host,&target,1));
    check(&[1,2,3]);
    STATE.with_borrow(|s|{
        let d=s.active.as_ref().unwrap();
        assert!(!d.started(d.ready-Duration::from_millis(1),target.mouse));
        assert!(d.started(d.ready,target.mouse));
        assert!(!d.started(d.ready,origin.mouse));
    });
    advance();
    assert_eq!(sprites(target.mouse,220.),[(17,[42.,12.])]);
    release_position(&host,&target,1);
    assert!(!release(&mut host,menu(1)));
    assert!(matches!(up(&mut host,&target),Flow::Cancel));
    check(&[100,20,200]);
    assert!(!release(&mut host,menu(1)));

    // Another listener swallowed the release after screen Pre. Never apply
    // the pending drop on a later input.
    assert!(press(&host,&origin,0));
    advance();
    release_position(&host,&target,0);
    assert!(!captured(&host,&target,0));
    assert!(!release(&mut host,menu(1)));
    check(&[1,2,3,100,200,300]);

    assert!(press(&host,&origin,0));
    advance();
    let miss=view("test:filters",[67.,20.]);
    release_position(&host,&miss,0);
    assert!(release(&mut host,menu(1)));
    check(&[1,2,3,100,200,300]);
    STATE.with_borrow(|s|{
        let back=&s.returning[0];
        assert_eq!(back.position(back.start,220.),Some([59.,12.]));
        assert_eq!(back.position(back.start+Duration::from_secs(1),220.),None);
    });
    assert!(press(&host,&origin,0));
    release_position(&host,&origin,0);
    assert!(release(&mut host,menu(1)));
    check(&[1,2,3]);
    assert!(press(&host,&origin,0));
    host.0=menu(2);
    release_position(&host,&target,0);
    assert!(!release(&mut host,menu(2)));
    check(&[1,2,3,100,200,300]);
    assert!(press(&host,&origin,0));
    crate::stop();
    cancel();
    check(&[1,2,3,100,200,300]);
}
