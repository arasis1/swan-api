use super::*;

#[derive(Default)]
struct Canvas(Vec<([f32;4],u32)>, Vec<(ItemStack,[f32;2],f32)>,
    Vec<([[f32;2];4],u32)>, Vec<(String,[f32;2],u32,bool)>,
    Vec<(String,[f32;4],[f32;4])>, Option<[f32;2]>);
impl DrawContext for Canvas {
    fn sprite(&mut self, name:&str, src:[f32;4], dst:[f32;4], tint:Option<u32>)->bool {
        assert_eq!(tint,None);
        self.4.push((name.into(),src,dst));
        true
    }
    fn quad(&mut self, points:[[f32;2];4], argb:u32){ self.2.push((points,argb)); }
    fn text(&mut self, text:&str, at:[f32;2], argb:u32, shadow:bool){
        self.3.push((text.into(),at,argb,shadow));
    }
    fn size(&self)->[f32;2] { self.5.unwrap_or([320.,180.]) }
    fn fill(&mut self, rect:[f32;4], argb:u32){ self.0.push((rect,argb)); }
    fn item_stack(&mut self, stack:&ItemStack, at:[f32;2], size:f32)->bool {
        self.1.push((stack.clone(),at,size));
        true
    }
}

#[test]
fn hud_z_rotation_composes_local_axes_and_restores_text_pose() {
    let live=Live::default();
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        e.pushPose()
        e.translate(10.5,20)
        e.scale(2,3)
        e.pushPose()
        e.rotationDegreesZ(90)
        e.translate(1,2)
        e.scale(0.5,2)
        e.fill(2,1,0,0,1,2,3,128)
        e.hLine(1,0,0,0x80112233)
        e.vLine(e.getPoseStack(),0,3,0,-1)
        e.popPose()
        e.fill(0,0,1,1,-1)
        e.popPose()
    })
    RenderJSEvents.onGuiPostRender(e=>{
        e.pushPose()
        e.rotationDegreesZ(45)
        e.fill(0,0,1,1,-1)
        e.popPose()
        e.drawShadowString("HUD",1,2,4,5,6,255)
    })"#).unwrap();
    *live.0.write().unwrap()=Arc::new(p);
    let mut canvas=Canvas::default();
    live.run(Event::Hud,&testing::FakeHost::new(),&mut canvas,Default::default());
    assert_eq!(canvas.0,[([10.5,20.,2.,3.],u32::MAX)]);
    assert_eq!(canvas.3,[("HUD".into(),[1.,2.],0xff040506,true)]);
    let d=std::f32::consts::FRAC_1_SQRT_2;
    let rect=[[6.5,23.],[6.5,26.],[2.5,26.],[2.5,23.]];
    let expected=[
        (rect,0x80010203),(rect,0x80112233),
        ([[2.5,23.],[2.5,24.5],[-5.5,24.5],[-5.5,23.]],u32::MAX),
        ([[0.,0.],[d,d],[0.,2.*d],[-d,d]],u32::MAX),
    ];
    assert_eq!(canvas.2.len(),expected.len());
    for ((points,color),(want,argb)) in canvas.2.iter().zip(expected) {
        assert_eq!(*color,argb);
        for (a,b) in points.iter().flatten().zip(want.into_iter().flatten()) {
            assert!((*a-b).abs()<0.00001,"{points:?}");
        }
    }
}

#[test]
fn hud_runtime_rotation_restores_nested_axes_across_frame_sizes() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        const angle=Client.window.getGuiScaledWidth()-320;
        e.translate(20,30)
        e.pushPose()
        e.scale(2,1)
        e.rotationDegreesZ(angle)
        e.translate(3,4)
        e.scale(1,3)
        e.fill(0,0,2,1,0xff112233)
        e.pushPose()
        e.rotationDegreesZ(angle)
        e.translate(1,1)
        e.hLine(3,1,2,0x80445566)
        e.popPose()
        e.vLine(e.getPoseStack(),2,0,3,0xff778899)
        e.popPose()
        e.fill(0,0,2,1,0xffabcdef)
    })"#).unwrap();
    let host=testing::FakeHost::new();
    let mut canvas=Canvas::default();
    p.run(Event::Hud,&host,&mut canvas,Default::default());
    assert!(canvas.2.is_empty());
    assert_eq!(canvas.0,[
        ([26.,34.,4.,3.],0xff112233),
        ([30.,43.,6.,3.],0x80445566),
        ([30.,37.,2.,6.],0xff778899),
        ([20.,30.,2.,1.],0xffabcdef),
    ]);

    // At 90 degrees outer (x,y) maps to (12-6y,33+x), inner to (6-6x,32-y).
    let mut canvas=Canvas::default();
    canvas.5=Some([410.,180.]);
    p.run(Event::Hud,&host,&mut canvas,Default::default());
    assert_eq!(canvas.2,[
        ([[12.,33.],[12.,35.],[6.,35.],[6.,33.]],0xff112233),
        ([[0.,30.],[-18.,30.],[-18.,29.],[0.,29.]],0x80445566),
        ([[6.,35.],[6.,36.],[-6.,36.],[-6.,35.]],0xff778899),
    ]);
    assert_eq!(canvas.0,[([20.,30.,2.,1.],0xffabcdef)]);
}

#[test]
fn rotated_lookup_failure_does_not_leak_into_next_callback() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        e.pushPose()
        e.rotationDegreesZ(30)
        e.renderGuiItem("example:unknown",0,0)
        e.drawString("skipped",0,0,-1)
    })
    RenderJSEvents.onGuiPostRender(e=>{
        e.popPose()
        e.fill(0,0,1,1,7)
    })"#).unwrap();
    let mut canvas=Canvas::default();
    p.run(Event::Hud,&testing::FakeHost::new(),&mut canvas,Default::default());
    assert!(take_transform().is_none());
    assert!(canvas.2.is_empty() && canvas.3.is_empty());
    assert_eq!(canvas.0,[([0.,0.,1.,1.],7)]);
}

#[test]
fn neutral_and_cancelling_z_rotations_preserve_text_item_sprite_and_translation() {
    use mod_api::prelude::ItemsHost;
    let mut host=testing::FakeHost::new();
    let id=Identifier::parse("example:held").unwrap();
    host.registries.resolve_items([id.clone()]).unwrap();
    let stack=ItemStack::new(host.item_key(&id).unwrap(),1).unwrap();
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        e.rotationDegreesZ(0)
        e.drawString("zero",1,2,-1)
        e.fill(0,0,1,1,1)
        e.rotationDegreesZ(360)
        e.drawShadowString("turn",3,4,-1)
    })
    RenderJSEvents.onGuiPostRender(e=>{
        const a=45;
        e.pushPose()
        e.rotationDegreesZ(a)
        e.translate(2,0)
        e.rotationDegreesZ(-a)
        e.drawString("shift",1,2,-1)
        e.fill(0,0,1,1,2)
        e.popPose()
    })
    RenderJSEvents.onGuiPostRender(e=>{
        const viewer=e.client.getCameraEntity();
        if(!viewer){return;}
        const held=viewer.getMainHandItem();
        e.pushPose()
        e.rotationDegreesZ(30)
        e.scale(2,2)
        e.rotationDegreesZ(-30)
        e.renderGuiItem(held,1,2)
        e.scale(1,1.5)
        e.rotationDegreesZ(120)
        e.rotationDegreesZ(120)
        e.rotationDegreesZ(120)
        e.drawTexture("example:tex",1,2,4,5)
        e.popPose()
    })
    RenderJSEvents.onGuiPostRender(e=>{
        e.rotationDegreesZ(90)
        e.translate(2,0)
        e.pushPose()
        e.rotationDegreesZ(-90)
        e.drawString("nested",1,0,-1)
        e.popPose()
        e.fill(0,0,1,1,3)
    })"#).unwrap();
    let mut canvas=Canvas::default();
    p.run_with_camera(Event::Hud,&host,&mut canvas,Default::default(),|_| draw::Camera::Holding(stack.clone()));
    let s=2.*std::f32::consts::FRAC_1_SQRT_2;
    assert_eq!(canvas.0.len(),2);
    assert_eq!(canvas.0[0],([0.,0.,1.,1.],1));
    assert_eq!(canvas.0[1].1,2);
    for (a,b) in canvas.0[1].0.into_iter().zip([s,s,1.,1.]) {
        assert!((a-b).abs()<0.00001,"{:?}",canvas.0[1]);
    }
    assert_eq!(canvas.1,[(stack,[2.,4.],32.)]);
    assert_eq!(canvas.4,[("example:tex".into(),[0.,0.,4.,5.],[2.,6.,8.,15.])]);
    assert_eq!(canvas.2,[([[0.,2.],[0.,3.],[-1.,3.],[-1.,2.]],3)]);
    assert_eq!(canvas.3.len(),4);
    assert_eq!(canvas.3[0],("zero".into(),[1.,2.],u32::MAX,false));
    assert_eq!(canvas.3[1],("turn".into(),[3.,4.],u32::MAX,true));
    assert_eq!(canvas.3[2].0,"shift");
    assert_eq!((canvas.3[2].2,canvas.3[2].3),(u32::MAX,false));
    for (a,b) in canvas.3[2].1.into_iter().zip([s+1.,s+2.]) {
        assert!((a-b).abs()<0.00001,"{:?}",canvas.3[2]);
    }
    assert_eq!(canvas.3[3],("nested".into(),[1.,2.],u32::MAX,false));
}

mod native_draw {
    use super::*;
    use crate as renderjs;
    use mod_api::prelude::ItemsHost;
    struct Vertex { pos: [f32;2] }
    struct HudBatch { vertices: Vec<Vertex> }
    struct Game<'a>(&'a str);
    include!("transform_text.rs");
    include!("transform_item.rs");
    include!("transform_item_stack.rs");
    include!("transform_sprite.rs");

    impl Game<'_> {
        fn native_text(&self,b:&mut HudBatch,text:&str,at:[f32;2],color:u32,shadow:bool) {
            assert!(transform_text(self,b,text,at,color,shadow).is_continue());
            assert_eq!((text,color,shadow),("test",u32::MAX,true));
            b.vertices.push(Vertex { pos:at });
            b.vertices.push(Vertex { pos:[at[0]+1.,at[1]+1.] });
        }
        fn native_item(&self,b:&mut HudBatch,id:&str,at:[f32;2],size:f32)->bool {
            assert!(transform_item(self,b,id,at,size).is_continue());
            b.vertices.push(Vertex { pos:[at[0]+size,at[1]] });
            true
        }
        fn native_item_stack(&self,b:&mut HudBatch,_:&ItemStack,at:[f32;2],size:f32)->bool {
            self.native_item(b,self.0,at,size)
        }
        fn native_sprite(&self,b:&mut HudBatch,_:&str,src:[f32;4],dst:[f32;4],_:Option<u32>)->bool {
            assert_eq!(src,[0.,0.,4.,5.]);
            b.vertices.push(Vertex { pos:[dst[0]+dst[2],dst[1]+dst[3]] });
            true
        }
    }
    impl DrawContext for HudBatch {
        fn size(&self)->[f32;2] { [410.,180.] }
        fn text(&mut self,t:&str,a:[f32;2],c:u32,s:bool) {
            assert!(transform_text(&Game(""),self,t,a,c,s).is_break());
        }
        fn item(&mut self,_:ItemKey,a:[f32;2],s:f32)->bool {
            transform_item(&Game(""),self,"example:held",a,s).break_value().unwrap()
        }
        fn item_stack(&mut self,i:&ItemStack,a:[f32;2],s:f32)->bool {
            transform_item_stack(&Game("example:held"),self,i,a,s).break_value().unwrap()
        }
        fn sprite(&mut self,n:&str,s:[f32;4],d:[f32;4],c:Option<u32>)->bool {
            transform_sprite(&Game(""),self,n,s,d,c).break_value().unwrap()
        }
    }
    #[test]
    fn dynamic_rotations_reach_native_draws() {
        let mut host=testing::FakeHost::new();
        let id=Identifier::parse("example:held").unwrap();
        host.registries.resolve_items([id.clone()]).unwrap();
        let stack=ItemStack::new(host.item_key(&id).unwrap(),1).unwrap();
        let mut p=Program::default();
        p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
            e.translate(10,20)
            e.scale(2,3)
            e.rotationDegreesZ(Client.window.getGuiScaledWidth()-320)
            e.drawShadowString("test",1,2,-1)
        })
        RenderJSEvents.onGuiPostRender(e=>{
            const viewer=e.client.getCameraEntity();
            if(!viewer){return;}
            const held=viewer.getMainHandItem();
            e.renderGuiItem("example:held",1,2)
            e.renderGuiItem(held,2,3)
            e.drawTexture("example:tex",1,2,4,5)
        })"#).unwrap();
        let mut batch=HudBatch { vertices:vec![Vertex { pos:[7.,8.] }] };
        p.run_with_camera(Event::Hud,&host,&mut batch,Default::default(),|_| draw::Camera::Holding(stack.clone()));
        assert_eq!(batch.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
            [[7.,8.],[6.,23.],[4.,26.],[6.,71.],[4.,74.],[-4.,35.]]);
        assert!(take_transform().is_none());
    }

    #[test]
    fn shear_transforms_both_glyph_and_shadow() {
        let mut p=Program::default();
        p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
            e.rotationDegreesZ(45)
            e.scale(2,1)
            e.rotationDegreesZ(-45)
            e.drawShadowString("test",2,0,-1)
        })"#).unwrap();
        let mut batch=HudBatch { vertices:vec![] };
        p.run(Event::Hud,&testing::FakeHost::new(),&mut batch,Default::default());
        assert_eq!(batch.vertices.len(),2);
        for (v,expected) in batch.vertices.iter().zip([[3.,1.],[5.,3.]]) {
            for (a,b) in v.pos.into_iter().zip(expected) {
                assert!((a-b).abs()<0.00001);
            }
        }
    }
}

#[test]
fn sheared_quad_preserves_local_axes() {
    let host=testing::FakeHost::new();
    let mut sheared=Program::default();
    sheared.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        e.rotationDegreesZ(45)
        e.scale(2,1)
        e.rotationDegreesZ(-45)
        e.fill(0,0,1,1,5)
    })"#).unwrap();
    let mut canvas=Canvas::default();
    sheared.run(Event::Hud,&host,&mut canvas,Default::default());
    assert!(canvas.0.is_empty());
    assert_eq!(canvas.2.len(),1);
    assert_eq!(canvas.2[0].1,5);
    for (a,b) in canvas.2[0].0.iter().flatten().zip([[0.,0.],[1.5,0.5],[2.,2.],[0.5,1.5]].into_iter().flatten()) {
        assert!((a-b).abs()<0.00001,"{:?}",canvas.2[0]);
    }
}

#[test]
fn camera_guard_and_hand_are_evaluated_per_callback() {
    use mod_api::prelude::{EntitiesHost,ItemsHost};
    let mut host=testing::FakeHost::new();
    host.join(100,10);
    host.join(200,20);
    let viewer=host.entity(10).unwrap();
    let other=host.entity(20).unwrap();
    let id=Identifier::parse("example:held").unwrap();
    host.registries.resolve_items([id.clone()]).unwrap();
    let stack=ItemStack::new(host.item_key(&id).unwrap(),3).unwrap();
    let mut program=Program::default();
    program.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        const game=e.client;
        const viewer=game.getCameraEntity();
        if(!viewer){return;}
        const held=viewer.getMainHandItem();
        e.renderGuiItem(held,2,4)
        e.fill(0,0,1,1,7)
    })
    RenderJSEvents.onGuiPostRender(e=>e.fill(0,0,1,1,9))"#).unwrap();
    let mut canvas=Canvas::default();
    let mut frame=|state:draw::Camera| {
        program.run_with_camera(Event::Hud,&host,&mut canvas,Default::default(),|hand| {
            assert!(hand);
            state.clone()
        });
    };
    frame(draw::Camera::Missing);
    frame(draw::tracked_hand(viewer)); // No snapshot must not suspend later HUD callbacks.
    with_camera_hand(Some((viewer,Some(stack.clone()))),|| {
        frame(draw::tracked_hand(other));
        with_camera_hand(Some((viewer,None)),||frame(draw::tracked_hand(viewer)));
        frame(draw::tracked_hand(viewer));
    });
    frame(draw::tracked_hand(viewer)); // No leak to the next frame.
    frame(draw::Camera::Holding(stack.clone())); // Local camera restored without reload.
    assert_eq!(canvas.0.iter().map(|v|v.1).collect::<Vec<_>>(),[9,9,9,7,9,7,9,9,7,9]);
    assert_eq!(canvas.1,[(stack.clone(),[2.,4.],16.),(stack,[2.,4.],16.)]);
}

#[test]
fn camera_guard_alone_does_not_require_equipment() {
    let mut p=Program::default();
    p.compile("RenderJSEvents.onGuiPostRender(e=>{const c=e.client.getCameraEntity(); if(!c)return; e.fill(0,0,1,1,1)})").unwrap();
    let mut canvas=Canvas::default();
    p.run_with_camera(Event::Hud,&testing::FakeHost::new(),&mut canvas,Default::default(),|hand| {
        assert!(!hand);
        draw::Camera::Present
    });
    assert_eq!(canvas.0.len(),1);
}

#[test]
fn exterior_hud_pose_underflow_suspends_after_callbacks_until_reload() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{e.fill(0,0,1,1,1); e.popPose(); e.fill(0,0,1,1,2)})
        RenderJSEvents.onGuiPostRender(e=>e.fill(0,0,1,1,3))"#).unwrap();
    let host=testing::FakeHost::new();
    let mut canvas=Canvas::default();
    for _ in 0..2 {
        p.run(Event::Hud,&host,&mut canvas,Default::default());
    }
    assert_eq!(canvas.0.iter().map(|v|v.1).collect::<Vec<_>>(),[1,2,3]);
    let mut reloaded=Program::default();
    reloaded.compile("RenderJSEvents.onGuiPostRender(e=>e.fill(0,0,1,1,4))").unwrap();
    reloaded.run(Event::Hud,&host,&mut canvas,Default::default());
    assert_eq!(canvas.0.iter().map(|v|v.1).collect::<Vec<_>>(),[1,2,3,4]);
}

#[test]
fn hud_shared_nested_dynamic_transforms_span_callbacks_and_reset_each_frame() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        const angle=Client.window.getGuiScaledWidth()-320;
        const dx=Client.window.getGuiScaledHeight()/18;
        e.translate(dx,20)
        e.pushPose()
        e.scale(2,1)
        e.rotationDegreesZ(angle)
        e.fill(0,0,2,1,0xff112233)
    })
    RenderJSEvents.onGuiPostRender(e=>{
        e.translate(3,4)
        e.pushPose()
        e.rotationDegreesZ(Client.window.getGuiScaledWidth()-320)
        e.fill(0,0,2,1,0xffabcdef)
        e.popPose()
        e.fill(0,0,2,1,0xff445566)
        e.popPose()
        e.fill(0,0,2,1,0xff778899)
    })"#).unwrap();
    let host=testing::FakeHost::new();
    let mut canvas=Canvas::default();
    p.run(Event::Hud,&host,&mut canvas,Default::default());
    assert!(canvas.2.is_empty());
    assert_eq!(canvas.0,[
        ([10.,20.,4.,1.],0xff112233),
        ([16.,24.,4.,1.],0xffabcdef),
        ([16.,24.,4.,1.],0xff445566),
        ([10.,20.,2.,1.],0xff778899),
    ]);

    let mut canvas=Canvas::default();
    canvas.5=Some([410.,180.]);
    p.run(Event::Hud,&host,&mut canvas,Default::default());
    assert_eq!(canvas.2,[
        ([[10.,20.],[10.,22.],[8.,22.],[8.,20.]],0xff112233),
        ([[2.,23.],[-2.,23.],[-2.,22.],[2.,22.]],0xffabcdef),
        ([[2.,23.],[2.,25.],[0.,25.],[0.,23.]],0xff445566),
    ]);
    assert_eq!(canvas.0,[([10.,20.,2.,1.],0xff778899)]);
}

#[test]
fn invalid_rgba_aborts_only_its_callback_and_keeps_hud_active() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onGuiPostRender(e=>{
        e.translate(4,6)
        e.fill(0,0,1,1,1)
        e.fill(0,0,1,1,256,0,0,255)
        e.fill(0,0,1,1,2)
    })
    RenderJSEvents.onGuiPostRender(e=>e.fill(0,0,1,1,3))"#).unwrap();
    let host=testing::FakeHost::new();
    let mut canvas=Canvas::default();
    for _ in 0..2 {
        p.run(Event::Hud,&host,&mut canvas,Default::default());
    }
    assert_eq!(canvas.0,[
        ([4.,6.,1.,1.],1),([4.,6.,1.,1.],3),
        ([4.,6.,1.,1.],1),([4.,6.,1.,1.],3),
    ]);
}

#[test]
fn post_and_screen_are_separate() {
    let mut program=Program::default();
    program.compile(r#"
        // RenderJSEvents.onGuiPostRender(e => e.bad())
        RenderJSEvents.onGuiPostRender(e=>{
            let mid=Client.window.getGuiScaledWidth()/2
            e.pushPose()
            e.translate(2,3)
            e.hLine(mid+2,mid,0,0xff112233)
            e.popPose()
            e.fill(5,4,1,2,1,2,3,255)
        })
        RenderJSEvents.onScreenPreRender(e=>e.fill(0,0,e.getMouseX(),e.getMouseY(),-1))
    "#).unwrap();
    let mut canvas=Canvas::default();
    let host=testing::FakeHost::new();
    program.run(Event::Hud,&host,&mut canvas,Default::default());
    assert_eq!(canvas.0,vec![([162.,3.,3.,1.],0xff112233),([1.,2.,4.,2.],0xff010203)]);
    program.run(Event::Before,&host,&mut canvas,draw::Frame {mouse:[9.,7.],..Default::default()});
    assert_eq!(canvas.0.last(),Some(&([0.,0.,9.,7.],u32::MAX)));
}

#[test]
fn decoration_overloads_and_order() {
    let mut program=Program::default();
    program.compile(r#"RenderJSEvents.RegisterItemDecorations(event=>{
        event.register("example:icon","first", c=>c.fill(c.xOffset,c.yOffset,10,12,0))
        event.register("example:icon", c=>c.hLine(0,1,2,3))
    })"#).unwrap();
    let mut canvas=Canvas::default();
    program.run(Event::Item("example:icon".into()),&testing::FakeHost::new(),&mut canvas,
        draw::Frame {offset:[2.,4.],..Default::default()});
    assert_eq!(canvas.0,vec![([2.,4.,8.,8.],0),([0.,2.,2.,1.],3)]);
}

#[test]
fn global_decorations_follow_item_parts_and_replace_on_reload() {
    use mod_api::prelude::ItemsHost;
    let mut host=testing::FakeHost::new();
    let id=Identifier::parse("example:icon").unwrap();
    host.registries.resolve_items([id.clone()]).unwrap();
    let stack=ItemStack::new(host.item_key(&id).unwrap(),3).unwrap();
    let live=Mod::default().live;
    assert!(global_decorations().is_none());
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.RegisterItemDecorations(e=>{
        e.registerForAllItem("same",c=>c.translate(1,2))
        e.register("example:icon",c=>c.hLine(0,1,2,1))
        e.registerForAllItem("same",c=>c.hLine(0,1,2,2))
        e.registerForAllItem(c=>c.hLine(0,1,2,2))
        e.registerForAllItem(c=>c.renderGuiItem(c.itemStack,c.xOffset,c.yOffset))
    })"#).unwrap();
    assert_eq!(p.items().collect::<Vec<_>>(),["example:icon"]);
    *live.0.write().unwrap()=Arc::new(p);
    let mut canvas=Canvas::default();
    Decoration("example:icon".into(),live.clone()).item_decorations(&host,
        &mut ItemDecorationsEvent { stack:&stack, x:2., y:4., draw:&mut canvas });
    global_decorations().unwrap().paint(&host,&mut canvas,&stack,[2.,4.],Canvas::item_stack);
    assert_eq!(canvas.0,vec![([0.,2.,2.,1.],1),([1.,4.,2.,1.],2),([1.,4.,2.,1.],2)]);
    assert_eq!(canvas.1,vec![(stack.clone(),[3.,6.],16.)]);

    let mut next=Program::default();
    next.compile("RenderJSEvents.RegisterItemDecorations(e=>e.registerForAllItem(c=>c.hLine(0,1,2,9)))").unwrap();
    assert_eq!(next.items().count(),0);
    *live.0.write().unwrap()=Arc::new(next);
    let mut canvas=Canvas::default();
    global_decorations().unwrap().paint(&host,&mut canvas,&stack,[0.,0.],Canvas::item_stack);
    assert_eq!(canvas.0,vec![([0.,2.,2.,1.],9)]);
    *live.0.write().unwrap()=Arc::default();
    assert!(global_decorations().is_none());
}

#[test]
fn invalid_global_registration_does_not_publish_a_prefix() {
    let mut p=Program::default();
    assert!(p.compile(r#"RenderJSEvents.RegisterItemDecorations(e=>{
        e.registerForAllItem(c=>c.hLine(0,1,2,3))
        e.register("example:icon",c=>c.hLine(0,1,2,4))
        e.registerForAllItem("a","b",c=>c.hLine(0,1,2,5))
    })"#).is_err());
    assert!(p.global.is_empty() && p.items().next().is_none());
}

#[test]
fn unsupported_body_has_no_drawable_prefix() {
    let mut p=Program::default();
    assert!(p.compile("RenderJSEvents.onGuiPostRender(e=>{e.fill(1,2,3,4,5); e.unknown()})").is_err());
    assert_eq!(p.items().count(),0);
    let mut c=Canvas::default();
    p.run(Event::Hud,&testing::FakeHost::new(),&mut c,Default::default());
    assert!(c.0.is_empty());
}

#[test]
fn client_script_input() {
    let source=std::env::var_os("RENDERJS_INPUT").map(|path|std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(||"RenderJSEvents.onGuiPostRender(e=>{const hit=e.client.getCameraEntity().rayTrace(4)})".into());
    let mut p=Program::default();
    let error=p.compile(&source).unwrap_err();
    assert!(error.contains("onGuiPostRender: rayTrace(distance)"),"{error}");
    let mut canvas=Canvas::default();
    p.run(Event::Hud,&testing::FakeHost::new(),&mut canvas,Default::default());
    assert!(canvas.0.is_empty() && canvas.1.is_empty());
}

#[test]
fn living_pose_and_models() {
    let mut p=Program::default();
    p.compile(r#"RenderJSEvents.onLivingPreRender(e=>{
        e.pushPose()
        e.translate(1,2,3)
        e.rotationDegreesZ(30)
        e.renderLevelItem("example:item",e.getPoseStack())
        e.popPose()
    })
    RenderJSEvents.onLivingPostRender(e=>e.renderSingleBlock("example:block",e.getPoseStack()))"#).unwrap();
    assert!(p.compile("RenderJSEvents.onLivingPreRender(e=>e.fill(0,0,3,4,-1))").is_err());
}
