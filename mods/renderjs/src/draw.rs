use mod_api::{ClientHost, DrawContext, Identifier, ItemStack, ScreenView};

#[derive(Default)]
pub struct Frame<'a> {
    pub offset: [f32; 2],
    pub stack: Option<&'a ItemStack>,
    pub mouse: [f32; 2],
    pub partial: f32,
    pub size: [f32; 2],
}

impl Frame<'_> {
    pub fn screen(s: &ScreenView<'_>) -> Self {
        Self { mouse: s.mouse, partial: s.partial_tick, ..Default::default() }
    }
}

#[derive(Clone, Debug)]
pub enum Number {
    Literal(f64), Width, Height, MouseX, MouseY, Partial, X, Y, Time,
    Sin(Box<Self>), Floor(Box<Self>), Binary(char, Box<Self>, Box<Self>),
}

impl Number {

    fn eval(&self, f: &Frame) -> f64 {
        match self {
            Self::Literal(v) => *v,
            Self::Width => f.size[0] as f64, Self::Height => f.size[1] as f64,
            Self::MouseX => f.mouse[0].trunc() as f64, Self::MouseY => f.mouse[1].trunc() as f64,
            Self::X => f.offset[0] as f64, Self::Y => f.offset[1] as f64,
            Self::Partial => f.partial as f64,
            Self::Time => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default().as_millis() as f64,
            Self::Sin(x) => x.eval(f).sin(),
            Self::Floor(x) => x.eval(f).floor(),
            Self::Binary(op, a, b) => {
                let (a,b) = (a.eval(f), b.eval(f));
                match op {
                    '+' => a+b, '-' => a-b, '*' => a*b, '/' => a/b, '%' => a%b,
                    '<' => a.min(b), _ => unreachable!(),
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum Op {
    LevelItem(Identifier), Block(String), Rotate([f32;3]),
    Fill, Horizontal, Vertical, Text(String, bool), Texture(String),
    Item(Option<Identifier>), Push, Pop, Translate, Scale, GuiRotateZ, ReturnIfScreen,
    RequireCamera { main_hand: bool }, MainHand,
}

#[derive(Debug)]
pub struct Call(pub Op, pub Vec<Number>);

fn color(values: &[i32]) -> Result<u32, String> {
    match values {
        [argb] => Ok(*argb as u32),
        [r,g,b,a] if values.iter().all(|n| (0..=255).contains(n)) =>
            Ok(u32::from_be_bytes([*a as u8,*r as u8,*g as u8,*b as u8])),
        _ => Err("Color parameter outside of expected range".into()),
    }
}

// The Java helper takes float degrees. Never certify cancellation if adding
// those angles rounded away a residual (even a very small one).
pub(crate) fn add_angle(current:f64, degrees:f32) -> Option<f64> {
    let delta=f64::from(degrees)%360.;
    let sum=current+delta;
    (sum-current==delta && sum-delta==current).then_some(sum%360.)
}

#[derive(Clone,Copy)]
struct Pose { x:f32, y:f32, sx:f32, sy:f32, xy:f32, yx:f32, angle:f64 }

thread_local! {
    static NEXT_DRAW: std::cell::Cell<Option<Pose>> = const { std::cell::Cell::new(None) };
}

// Consume before native re-entry. Failed lookups and unwinding must never
// leave a matrix installed for a later callback or another mod.
fn transformed<T>(pose: Pose, draw: impl FnOnce() -> T) -> T {
    struct Restore(Option<Pose>);
    impl Drop for Restore {
        fn drop(&mut self) { NEXT_DRAW.set(self.0); }
    }
    let _restore = Restore(NEXT_DRAW.replace(Some(pose.resolved())));
    draw()
}

pub fn take_transform() -> Option<impl Fn([f32; 2]) -> [f32; 2]> {
    NEXT_DRAW.take().map(|pose| move |[x,y]: [f32; 2]| pose.point(x,y))
}

impl Pose {
    fn aligned(self) -> bool {
        self.angle==0. && self.xy==0. && self.yx==0. && self.sx>=0. && self.sy>=0.
    }
    fn point(self, x:f32, y:f32) -> [f32;2] {
        [self.x+x*self.sx+y*self.xy, self.y+x*self.yx+y*self.sy]
    }
    // Resolve on a copy for intermediate draws and translations.
    // Uniform scale commutes with rotation, non-uniform scale does not.
    fn resolved(mut self) -> Self {
        let (s,c) = match self.angle {
            0. => return self,
            90. | -270. => (1.,0.),
            180. | -180. => (0.,-1.),
            270. | -90. => (-1.,0.),
            angle => {
                let (s,c)=angle.to_radians().sin_cos();
                (s as f32,c as f32)
            }
        };
        [self.sx,self.xy] = [self.sx*c+self.xy*s, self.xy*c-self.sx*s];
        [self.yx,self.sy] = [self.yx*c+self.sy*s, self.sy*c-self.yx*s];
        self.angle=0.;
        self
    }
    fn rotate_z(&mut self, degrees:f32) {
        if let Some(angle)=add_angle(self.angle,degrees) {
            self.angle=angle;
        } else {
            *self=self.resolved();
            self.angle=f64::from(degrees)%360.;
        }
    }
    fn fill(self, draw:&mut (impl DrawContext + ?Sized), [x,y,w,h]:[f32;4], argb:u32) {
        let p=self.resolved();
        if p.xy==0. && p.yx==0. && p.sx>=0. && p.sy>=0. {
            draw.fill(p.rect(x,y,w,h),argb);
        } else {
            draw.quad([p.point(x,y),p.point(x+w,y),
                p.point(x+w,y+h),p.point(x,y+h)],argb);
        }
    }
    fn rect(self, x:f32, y:f32, w:f32, h:f32) -> [f32;4] {
        let [x,y] = self.point(x,y);
        [x,y,w*self.sx,h*self.sy]
    }
}

#[derive(Clone)]
pub enum Camera {
    Missing,
    Present,
    Holding(ItemStack),
    HandUnavailable,
}

type Snapshot = (mod_api::EntityRef, Option<ItemStack>);
thread_local! {
    static CAMERA_HAND: std::cell::RefCell<Option<Snapshot>> = const { std::cell::RefCell::new(None) };
}

// Limit the native fallback to this dispatch, including nested draws and unwinding.
pub fn with_camera_hand(snapshot:Option<Snapshot>, dispatch:impl FnOnce()) {
    struct Restore(Option<Snapshot>);
    impl Drop for Restore {
        fn drop(&mut self) { CAMERA_HAND.replace(self.0.take()); }
    }
    let _restore=Restore(CAMERA_HAND.replace(snapshot));
    dispatch();
}

pub fn tracked_hand(entity:mod_api::EntityRef) -> Camera {
    CAMERA_HAND.with_borrow(|snapshot| match snapshot {
        Some((id,stack)) if *id==entity => stack.clone().map_or(Camera::Present,Camera::Holding),
        _ => Camera::HandUnavailable,
    })
}

pub fn camera(host:&dyn ClientHost, main_hand:bool) -> Camera {
    let Some(entity)=host.camera_entity() else {return Camera::Missing};
    if !main_hand {return Camera::Present;}
    match host.living(entity) {
        Some(living) => living.hand_item(host,mod_api::Hand::Main).map_or(Camera::Present,Camera::Holding),
        None => tracked_hand(entity),
    }
}

pub(super) struct GuiPoses {
    current: Pose,
    saved: Vec<Pose>,
}

impl Default for GuiPoses {
    fn default() -> Self {
        Self { current: Pose {x:0.,y:0.,sx:1.,sy:1.,xy:0.,yx:0.,angle:0.}, saved: Vec::new() }
    }
}

impl GuiPoses {
    pub(super) fn push(&mut self) { self.saved.push(self.current); }
    pub(super) fn pop(&mut self) -> Result<(), String> {
        self.current=self.saved.pop().ok_or("PoseStack underflow")?;
        Ok(())
    }
}

pub fn paint<D: DrawContext + ?Sized>(poses:&mut GuiPoses, calls:&[Call], host:&dyn ClientHost, draw:&mut D, frame:&Frame,
    read_camera: impl Fn(bool)->Camera,
    stack_icon: impl Fn(&mut D,&ItemStack,[f32;2],f32)->bool) -> Result<(), String> {
    let mut hand=None;
    for Call(op, args) in calls {
        let transform=matches!(op,Op::Translate|Op::Scale|Op::GuiRotateZ);
        let mut coords=[0f32;3];
        let mut numbers = [0i32;9];
        for (i,n) in args.iter().enumerate() {
            let v = n.eval(frame);
            if transform {
                coords[i]=v as f32;
                if !coords[i].is_finite() {return Err("invalid GUI transform".into());}
                continue;
            }
            if !v.is_finite() || v.trunc() < i32::MIN as f64 || v.trunc() > u32::MAX as f64 {
                return Err(format!("invalid render argument {v}"));
            }
            numbers[i] = v as i64 as i32;
        }
        let a = &numbers[..args.len()];
        let [x,y,w,h,u,v,rw,rh,_] = numbers.map(|n| n as f32);
        let pose=&mut poses.current;
        match op {
            Op::LevelItem(_) | Op::Block(_) | Op::Rotate(_) => return Err("world operation in GUI".into()),
            Op::ReturnIfScreen => if host.current_screen().is_some() { return Ok(()); },
            Op::RequireCamera { main_hand } => match read_camera(*main_hand) {
                Camera::HandUnavailable => return Ok(()),
                Camera::Missing => return Ok(()),
                Camera::Present => {},
                Camera::Holding(stack) => hand=Some(stack),
            },
            Op::Push => poses.push(),
            Op::Pop => poses.pop()?,
            Op::Translate => {
                if coords[2]!=0. {return Err("GUI depth transform unavailable".into());}
                [pose.x,pose.y]=pose.resolved().point(coords[0],coords[1]);
            }
            Op::Scale => {
                if coords[0]!=coords[1] {*pose=pose.resolved();}
                pose.sx*=coords[0]; pose.yx*=coords[0];
                pose.xy*=coords[1]; pose.sy*=coords[1];
            }
            Op::GuiRotateZ => pose.rotate_z(coords[0]),
            Op::Fill => pose.fill(draw,[x.min(w),y.min(h),(x-w).abs(),(y-h).abs()],color(&a[4..])?),
            Op::Horizontal => pose.fill(draw,[x.min(y),w,(x-y).abs()+1.,1.],color(&a[3..])?),
            Op::Vertical => pose.fill(draw,[x,y.min(w)+1.,1.,(y-w).abs()-1.],color(&a[3..])?),
            Op::Text(text,shadow) => {
                let argb = color(&a[2..])?;
                if pose.aligned() && pose.sx==1. && pose.sy==1. {
                    draw.text(text,pose.point(x,y),argb,*shadow);
                } else {
                    transformed(*pose, || draw.text(text,[x,y],argb,*shadow));
                }
            }
            Op::Texture(name) => {
                if matches!(a.len(),5|9) && a[a.len()-1]!=0 {return Err("GUI depth unavailable".into());}
                let (rw,rh) = if a.len()<8 {(w,h)} else {(rw,rh)};
                if rw==0. || rh==0. {continue;}
                let mut sprite = |dst| draw.sprite(name,[u,v,rw,rh],dst,None);
                let ok = if pose.aligned() {
                    sprite(pose.rect(x,y,rw,rh))
                } else {
                    transformed(*pose, || sprite([x,y,rw,rh]))
                };
                if !ok {
                    return Err(format!("missing GUI sprite {name}"));
                }
            }
            Op::Item(_) | Op::MainHand => {
                if matches!(op,Op::MainHand) && hand.is_none() {continue;}
                let mut icon = |at,size| -> Result<bool,String> {
                    Ok(match op {
                        Op::Item(Some(id)) => draw.item(host.item_key(id).ok_or("unknown GUI item")?,at,size),
                        Op::Item(None) => stack_icon(draw,frame.stack.ok_or("missing decoration stack")?,at,size),
                        Op::MainHand => draw.item_stack(hand.as_ref().unwrap(),at,size),
                        _ => unreachable!(),
                    })
                };
                let ok = if pose.aligned() && pose.sx==pose.sy {
                    icon(pose.point(x,y),16.*pose.sx)?
                } else {
                    transformed(*pose, || icon([x,y],16.))?
                };
                if !ok {return Err("GUI item render failed".into());}
            }
        }
    }
    Ok(())
}

pub fn living(calls:&[Call], host:&dyn ClientHost, draw:&mut dyn mod_api::BlockEntityDrawContext) -> Result<(),String> {
    let frame=Frame::default();
    let mut depth=0;
    let light=draw.light();
    draw.push();
    let result=(|| {
        for Call(op,args) in calls {
            let value=|i:usize| args[i].eval(&frame) as f32;
            match op {
                Op::Push=>{draw.push();depth+=1;}
                Op::Pop if depth>0=>{draw.pop();depth-=1;}
                Op::Pop=>return Err("PoseStack underflow".into()),
                Op::Translate=>draw.translate([value(0),value(1),if args.len()==3 {value(2)} else {0.}]),
                Op::Scale=>draw.scale([value(0),value(1),if args.len()==3 {value(2)} else {1.}]),
                Op::Rotate(axis)=>draw.rotate_about(*axis,value(0),[0.;3]),
                Op::LevelItem(id)=>{
                    let stack=ItemStack::of(host.item_key(id).ok_or("unknown item")?);
                    draw.set_light(0xf0f0);
                    if !draw.item(&stack,mod_api::ItemDisplayContext::Ground,None,0) {
                        return Err(format!("missing item model {id}"));
                    }
                }
                Op::Block(id)=>{
                    let key=host.block_key(id).ok_or("unknown block")?;
                    draw.set_light(0xf0f0);
                    if !draw.block(key,&[]) {return Err(format!("missing block model {id}"));}
                }
                _=>return Err("GUI operation in living renderer".into()),
            }
        }
        Ok(())
    })();
    for _ in 0..=depth {draw.pop();}
    draw.set_light(light);
    result
}

// KubeJS 2101.7.2-build.381 EntityKJS.kjs$rayTrace. Reference cases only:
// neither Entity.pick(distance, 0, true) nor ProjectileUtil is simulated here.
#[cfg(test)]
mod ray_trace_contract {
    type Point = [f64; 3];

    fn entity_query(eye: Point, view: Point, [mut min, mut max]: [Point; 2], distance: f64)
        -> (Point, [Point; 2])
    {
        let end = std::array::from_fn(|i| {
            let delta = view[i] * distance;
            min[i] += delta.min(0.0);
            max[i] += delta.max(0.0);
            eye[i] + delta
        });
        (end, [min.map(|v| v - 1.0), max.map(|v| v + 1.0)])
    }

    #[test]
    fn swept_source_box_and_endpoint_follow_requested_distance() {
        let eye = [1.5, 63.5, -2.5];
        let bounds = [[1.0, 62.0, -3.0], [2.0, 64.0, -2.0]];
        for distance in [0.0, 2.5, 12.0, 64.0] {
            let (end, area) = entity_query(eye, [1.0, 0.0, 0.0], bounds, distance);
            assert_eq!(end, [1.5 + distance, 63.5, -2.5]);
            assert_eq!(area, [[0.0, 61.0, -4.0], [3.0 + distance, 65.0, -1.0]]);
        }
        assert_eq!(entity_query(eye, [-0.6, 0.0, 0.8], bounds, 10.0),
            ([-4.5, 63.5, 5.5], [[-6.0, 61.0, -4.0], [3.0, 65.0, 7.0]]));
    }

    #[test]
    fn projectile_predicate_excludes_spectators_and_unpickable_entities() {
        let accepts_candidate = |spectator: bool, pickable: bool| !spectator && pickable;
        assert!(accepts_candidate(false, true));
        assert!(!accepts_candidate(true, true));
        assert!(!accepts_candidate(false, false));
        assert!(!accepts_candidate(true, false));
    }

    #[derive(Debug, PartialEq)]
    enum Hit { Miss, Block, Entity }

    // None for block means a confirmed MISS. Entity is the already filtered
    // ProjectileUtil result, never an arbitrary candidate or crosshair target.
    fn arbitrate(eye: Point, distance: f64, block: Option<Point>, entity: Option<Point>)
        -> (f64, Hit)
    {
        let squared = |p: Point| {
            let [x, y, z] = std::array::from_fn(|i| p[i] - eye[i]);
            x*x + y*y + z*z
        };
        let limit = block.map_or(distance * distance, squared);
        let hit = match (block, entity) {
            (None, None) => Hit::Miss,
            (None, Some(_)) => Hit::Entity,
            (Some(_), Some(p)) if squared(p) < limit => Hit::Entity,
            _ => Hit::Block,
        };
        (limit, hit)
    }

    #[test]
    fn current_eye_sets_limit_and_block_wins_ties() {
        let eye = [1.0, 2.0, 3.0];
        let block = Some([4.0, 2.0, 3.0]);
        for (x, expected) in [(3.75, Hit::Entity), (4.0, Hit::Block), (5.0, Hit::Block)] {
            assert_eq!(arbitrate(eye, 7.5, block, Some([x, 2.0, 3.0])), (9.0, expected));
        }
        assert_eq!(arbitrate(eye, 7.5, None, None), (56.25, Hit::Miss));
        assert_eq!(arbitrate(eye, 7.5, None, Some([5.0, 2.0, 3.0])), (56.25, Hit::Entity));
    }

    #[test]
    fn unsupported_trace_never_publishes_a_hud_prefix() {
        use crate::script::{Event, Program};
        struct Output(Vec<u32>);
        impl mod_api::DrawContext for Output {
            fn size(&self) -> [f32; 2] { [320.0, 180.0] }
            fn fill(&mut self, _: [f32; 4], color: u32) { self.0.push(color); }
        }
        for distance in [2.5, 5.0, 12.0] {
            let mut program = Program::default();
            let source = format!(r#"
                RenderJSEvents.onGuiPostRender(e=>{{
                    const p=e.client.getCameraEntity(); if(!p) return;
                    e.fill(1,2,3,4,-1);
                    const hit=p.rayTrace({distance});
                    if(hit.entity) return;
                }});
                RenderJSEvents.onGuiPostRender(e=>{{e.fill(1,2,3,4,-2);}});
            "#);
            let error = program.compile(&source).unwrap_err();
            assert!(error.contains("onGuiPostRender: rayTrace(distance)"), "{error}");
            let mut output = Output(Vec::new());
            program.run_with_camera(Event::Hud, &mod_api::testing::FakeHost::new(),
                &mut output, Default::default(), |_| panic!("rejected camera callback ran"));
            assert_eq!(output.0, [0xffff_fffe]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn java_color() {
        assert_eq!(color(&[1,2,3,255]).unwrap(),0xff010203);
        assert_eq!(color(&[-1]).unwrap(),u32::MAX);
        assert!(color(&[256,0,0,255]).is_err());
    }
}
