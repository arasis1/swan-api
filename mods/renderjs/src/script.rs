//! Compile RenderJSEvents calls. An unsupported callback never publishes a prefix.
use crate::draw::{self, Call, Frame, Number, Op};
use mod_api::{ClientHost, DrawContext, Identifier};
use std::{collections::HashMap, sync::atomic::{AtomicBool, Ordering}};

#[derive(Debug,PartialEq)]
pub enum Event { Hud, Before, After, Item(String), Living(bool) }

#[derive(Default,Debug)]
pub struct Program {
    handlers: Vec<(Event,Vec<Call>)>,
    // One RenderJSItemDecorator, with one shared pose for its ordered consumers.
    pub(super) global: Vec<Call>,
    suspended: AtomicBool,
    warned_hand: AtomicBool,
}

impl Program {
    pub fn living(&self, host:&dyn ClientHost, draw:&mut dyn mod_api::BlockEntityDrawContext, post:bool) {
        for (event, calls) in &self.handlers {
            if *event == Event::Living(post) {
                if let Err(error) = draw::living(calls, host, draw) {
                    eprintln!("[renderjs] {event:?}: {error}");
                    break;
                }
            }
        }
    }
    pub fn items(&self) -> impl Iterator<Item=String> + '_ {
        self.handlers.iter().filter_map(|(e,_)| match e { Event::Item(i)=>Some(i.clone()), _=>None })
    }

    pub fn run(&self, event:Event, host:&dyn ClientHost, draw:&mut dyn DrawContext, frame:Frame) {
        self.run_with_camera(event,host,draw,frame,|hand| draw::camera(host,hand));
    }

    pub(super) fn run_with_camera(&self, event:Event, host:&dyn ClientHost, draw:&mut dyn DrawContext,
        mut frame:Frame, camera:impl Fn(bool)->draw::Camera) {
        if self.handlers.is_empty() || event==Event::Hud && self.suspended.load(Ordering::Relaxed) {return;}
        frame.size = draw.size();
        // RenderGuiEvent$Post brackets the entire EventHandler.post with one push/pop.
        let mut hud=(event==Event::Hud).then(draw::GuiPoses::default);
        if let Some(poses)=&mut hud { poses.push(); }
        for (kind,calls) in &self.handlers {
            if *kind!=event {continue;}
            let read_camera=|hand| {
                let state=camera(hand);
                if matches!(state,draw::Camera::HandUnavailable) && !self.warned_hand.swap(true,Ordering::Relaxed) {
                    eprintln!("[renderjs] {kind:?}: camera main hand unavailable, skipping dependent callback");
                }
                state
            };
            let mut local=draw::GuiPoses::default();
            let poses=hud.as_mut().unwrap_or(&mut local);
            if let Err(e) = draw::paint(poses,calls,host,draw,&frame,read_camera,DrawContext::item_stack) {
                eprintln!("[renderjs] {kind:?}: {e}");
                // EventHandlerContainer.handle advances to child with the same event.
                if event!=Event::Hud { break; }
            }
        }
        if let Some(mut poses)=hud {
            if let Err(e)=poses.pop() {
                eprintln!("[renderjs] HUD post: {e}, suspended until reload");
                self.suspended.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn compile(&mut self, src:&str) -> Result<(),String> {
        let t = tokens(src)?;
        let mut env = Env::default();
        let mut errors = Vec::new();
        let mut i=0;
        while i<t.len() {
            if matches!(t[i],"const"|"let"|"var") && t.get(i+2)==Some(&"=") {
                if let Some(value)=t.get(i+3).and_then(|v| string(v)) {
                    env.strings.insert(t[i+1],value);
                }
            }
            if matches!(t[i],"("|"{"|"[") { i=end(&t,i)?+1; continue; }
            if t[i]!="RenderJSEvents" {i+=1;continue;}
            let method=*t.get(i+2).ok_or("missing event method")?;
            if t.get(i+1)!=Some(&".") || t.get(i+3)!=Some(&"(") {return Err("invalid RenderJSEvents registration".into());}
            let close=end(&t,i+3)?;
            let result=(|| {
                let (arg,body)=callback(&t[i+4..close])?;
                if method=="RegisterItemDecorations" {
                    let mut registrations=Vec::new();
                    let mut global=Vec::new();
                    let mut p=0;
                    while p<body.len() {
                        if body[p]==";" {p+=1;continue;}
                        let all=match body.get(p..p+4) {
                            Some([receiver,".",method @ ("register"|"registerForAllItem"),"("]) if *receiver==arg =>
                                *method=="registerForAllItem",
                            _=>return Err("expected register or registerForAllItem".into()),
                        };
                        let stop=end(body,p+3)?;
                        let args=split(&body[p+4..stop])?;
                        let (id,tail)=if all {(None,&args[..])} else {
                            let (first,tail)=args.split_first().ok_or("missing decoration item")?;
                            let id=env.text(first)?;
                            (Some(Identifier::parse(id).map_err(|_|format!("invalid item {id}"))?),tail)
                        };
                        let cb=match tail {
                            [cb]=>cb,
                            [name,cb]=>{env.text(name)?;cb}
                            _=>return Err("invalid decoration registration".into()),
                        };
                        let (ctx,code)=callback(cb)?;
                        let calls=env.clone().body(ctx,code,true,false)?;
                        if let Some(id)=id {
                            registrations.push((Event::Item(id.to_string()),calls));
                        } else {
                            if calls.iter().any(|Call(op,_)|matches!(op,Op::RequireCamera{..}|Op::MainHand|Op::ReturnIfScreen)) {
                                return Err("item RenderContext has no client binding".into());
                            }
                            global.extend(calls);
                        }
                        p=stop+1;
                    }
                    self.handlers.extend(registrations);
                    self.global.extend(global);
                } else {
                    let event=match method {
                        "onGuiPostRender"=>Event::Hud,
                        "onScreenPreRender"=>Event::Before,
                        "onScreenPostRender"=>Event::After,
                        "onLivingPreRender"=>Event::Living(false),
                        "onLivingPostRender"=>Event::Living(true),
                        "onGuiPreRender"=>return Err("RenderGuiPreEvent has no DrawContext".into()),
                        _=>return Err(format!("unsupported RenderJS event {method}")),
                    };
                    let mut scope=env.clone();
                    scope.living=matches!(event,Event::Living(_));
                    let calls=scope.body(arg,body,false,matches!(event,Event::Before|Event::After))?;
                    self.handlers.push((event,calls));
                }
                Ok::<_,String>(())
            })();
            if let Err(err)=result {errors.push(format!("{method}: {err}"));}
            i=close+1;
        }
        if errors.is_empty(){Ok(())}else{Err(errors.join("\n"))}
    }
}

fn tokens(mut s:&str)->Result<Vec<&str>,String>{
    let mut out=Vec::new();
    while !s.is_empty() {
        s=s.trim_start();
        if s.is_empty(){break;}
        if s.starts_with("//"){s=s.split_once('\n').map_or("",|(_,r)|r);continue;}
        if let Some(comment)=s.strip_prefix("/*"){s=comment.split_once("*/").ok_or("unclosed comment")?.1;continue;}
        let c=s.as_bytes()[0];
        let len=if matches!(c,b'\''|b'"'|96) {
            let mut escaped=false;
            1+s.bytes().enumerate().skip(1).find(|(_,b)| {
                if escaped {escaped=false;return false;}
                escaped=*b==b'\\';
                *b==c
            }).ok_or("unclosed string")?.0
        } else if c.is_ascii_alphanumeric() || matches!(c,b'_'|b'$') {
            s.bytes().take_while(|b| b.is_ascii_alphanumeric() || matches!(b,b'_'|b'$') || c.is_ascii_digit() && *b==b'.').count()
        } else if s.starts_with("=>") || s.starts_with("!=") || s.starts_with("=="){2}
        else {s.chars().next().unwrap().len_utf8()};
        out.push(&s[..len]);s=&s[len..];
    }
    Ok(out)
}

fn end(t:&[&str],start:usize)->Result<usize,String>{
    let mut stack=Vec::new();
    for (i,v) in t.iter().enumerate().skip(start) {
        match *v {
            "("=>stack.push(")"),"["=>stack.push("]"),"{"=>stack.push("}"),
            ")"|"]"|"}"=>{
                if stack.pop()!=Some(*v){return Err("unmatched delimiter".into());}
                if stack.is_empty(){return Ok(i);}
            }
            _=>{}
        }
    }
    Err("unclosed delimiter".into())
}

fn split<'a>(t:&'a [&'a str])->Result<Vec<&'a [&'a str]>,String>{
    let (mut args,mut start,mut i)=(Vec::new(),0,0);
    while i<t.len(){
        match t[i] {
            "("|"["|"{"=>i=end(t,i)?,
            ","=>{args.push(&t[start..i]);start=i+1;}
            _=>{}
        }
        i+=1;
    }
    if start<t.len(){args.push(&t[start..]);}
    Ok(args)
}

fn callback<'a>(t:&'a [&'a str])->Result<(&'a str,&'a [&'a str]),String>{
    let (arg,body)=match t {
        [arg,"=>",body @ ..] | ["(",arg,")","=>",body @ ..] | ["function","(",arg,")",body @ ..] => (*arg,body),
        _=>return Err("expected a single event parameter".into())
    };
    if body.first()==Some(&"{") && end(body,0)?+1==body.len(){Ok((arg,&body[1..body.len()-1]))}
    else {Ok((arg,body))}
}

fn string(s:&str)->Option<&str>{
    (s.starts_with(['\'','"']) && !s.contains('\\')).then(|| &s[1..s.len()-1])
}

#[derive(Clone,Default)]
struct Env<'a>{
    living: bool,
    strings: HashMap<&'a str,&'a str>,
    numbers: HashMap<&'a str,Number>,
}

impl<'a> Env<'a>{
    fn text(&self,t:&[&'a str])->Result<&'a str,String>{
        if let [v]=t {
            if let Some(s)=string(v).or_else(||self.strings.get(v).copied()){return Ok(s);}
        }
        Err("expected a literal string".into())
    }

    fn body(mut self, arg:&str, t:&'a [&'a str], item:bool, screen:bool)->Result<Vec<Call>,String>{
        let mut out=Vec::new();
        let mut i=0;
        if t.windows(3).any(|a| a==[".","rayTrace","("]) {
            return Err("rayTrace(distance) requires fluid-inclusive block picking and complete pickable entity intersections on the client".into());
        }
        let mut client=None;
        let mut camera=None;
        let mut hand=None;
        while i<t.len(){
            if t[i]==";"{i+=1;continue;}
            if matches!(t[i],"let"|"const"|"var") && t.get(i+2)==Some(&"=") {
                let name=t[i+1];
                i+=3;
                if [client,camera,hand].contains(&Some(name)) {
                    return Err(format!("duplicate camera binding {name}"));
                }
                let camera_call=t[i..].strip_prefix(&[arg,".","client",".","getCameraEntity","(",")"])
                    .or_else(||client.and_then(|c|t[i..].strip_prefix(&[c,".","getCameraEntity","(",")"])));
                if !self.living && t.get(i..i+3)==Some(&[arg,".","client"][..]) && t.get(i+3)!=Some(&".") {
                    if client.replace(name).is_some(){return Err("multiple client aliases".into());}
                    i+=3;
                }else if let Some(after)=camera_call.filter(|_|!self.living) {
                    if camera.replace(name).is_some(){return Err("multiple camera bindings".into());}
                    let tail=after.strip_prefix(&[";"]).unwrap_or(after).strip_prefix(&["if","(","!",name,")"])
                        .ok_or("expected camera null guard")?;
                    let rest=tail.strip_prefix(&["{","return",";","}"])
                        .or_else(||tail.strip_prefix(&["{","return","}"]))
                        .or_else(||tail.strip_prefix(&["return",";"]))
                        .ok_or("expected camera guard with bare return")?;
                    let rest=rest.strip_prefix(&[";"]).unwrap_or(rest);
                    i=t.len()-rest.len();
                    if let ["let"|"var"|"const",binding,"=",receiver,".","getMainHandItem","(",")",next @ ..]=rest {
                        if *receiver!=name || *binding==name || Some(*binding)==client {
                            return Err("invalid camera hand binding".into());
                        }
                        if out.iter().any(|call:&Call| !matches!(call.0,Op::ReturnIfScreen)) {
                            return Err("camera hand lookup after drawing is unsupported".into());
                        }
                        hand=Some(*binding);
                        i=t.len()-next.len();
                    }
                    out.push(Call(Op::RequireCamera { main_hand:hand.is_some() },vec![]));
                }else if let Some(s)=t.get(i).and_then(|x|string(x)){
                    self.strings.insert(name,s);i+=1;
                }else if t.get(i..i+5)==Some(&["Client",".","getCurrentScreen","(",")"][..])
                    && t.get(i+5..i+13)==Some(&[";","if","(",name,"!=","null",")","return"][..]) {
                    out.push(Call(Op::ReturnIfScreen,vec![]));i+=13;
                }else{
                    let n=self.number(t,&mut i,arg,item,screen,0,0)?;
                    self.numbers.insert(name,n);
                }
                continue;
            }
            if t[i]!=arg || t.get(i+1)!=Some(&".") || t.get(i+3)!=Some(&"("){
                return Err(format!("unsupported statement starting at {}",t[i]));
            }
            let method=t[i+2];
            let close=end(t,i+3)?;
            let mut args=split(&t[i+4..close])?;
            let op=match (method,args.len()) {
                ("renderLevelItem"|"renderSingleBlock",2) if self.living && args[1]==[arg,".","getPoseStack","(",")"]=>{
                    let name=self.text(args[0])?;
                    args.clear();
                    let id=Identifier::parse(name).map_err(|_|format!("invalid model id {name}"))?;
                    if method=="renderLevelItem" {Op::LevelItem(id)} else {Op::Block(id.to_string())}
                }
                ("rotationDegreesX",1) if self.living=>Op::Rotate([1.,0.,0.]),
                ("rotationDegreesY",1) if self.living=>Op::Rotate([0.,1.,0.]),
                ("rotationDegreesZ",1) if self.living=>Op::Rotate([0.,0.,1.]),
                ("rotationDegreesZ",1) if !screen && !item=>Op::GuiRotateZ,
                _ if self.living && !matches!(method,"translate"|"scale"|"pushPose"|"popPose")=>
                    return Err(format!("unsupported living render call {method}")),
                ("fill",5|8)=>Op::Fill,
                ("hLine",4|7)=>Op::Horizontal,
                ("vLine",7)=>Op::Vertical,
                ("vLine",5) if args[0]==[arg,".","getPoseStack","(",")"]=>{args.remove(0);Op::Vertical}
                ("drawString"|"drawShadowString",4|7)=>Op::Text(self.text(args.remove(0))?.into(),method=="drawShadowString"),
                ("drawTexture",5|9|10)|("drawTextureWithSize",6)=>{
                    let id=self.text(args.remove(0))?;
                    let (ns,path)=id.split_once(':').unwrap_or(("minecraft",id));
                    let path=path.strip_prefix("textures/").unwrap_or(path);
                    let path=path.strip_suffix(".png").unwrap_or(path);
                    Op::Texture(format!("{ns}:{}",path.replace("gui/sprites/","gui/")))
                }
                ("renderGuiItem",3)=>{
                    let first=args.remove(0);
                    if hand.is_some_and(|h|first==[h]) { Op::MainHand }
                    else if item && first==[arg,".","itemStack"] { Op::Item(None) }
                    else {
                        let id=self.text(first)?;
                        Op::Item(Some(Identifier::parse(id).map_err(|_|format!("invalid item {id}"))?))
                    }
                }
                ("translate",2|3)=>Op::Translate,
                ("scale",2|3)=>Op::Scale,
                ("pushPose",0)=>Op::Push,
                ("popPose",0)=>Op::Pop,
                _=>return Err(format!("unsupported {method} with {} arguments",args.len())),
            };
            let mut values=Vec::new();
            for expr in args {
                let mut p=0;
                let n=self.number(expr,&mut p,arg,item,screen,0,0)?;
                if p!=expr.len(){return Err(format!("unexpected token {}",expr[p]));}
                values.push(n);
            }
            out.push(Call(op,values));
            i=close+1;
        }
        Ok(out)
    }

    fn number(&self,t:&[&str],i:&mut usize,arg:&str,item:bool,screen:bool,min:u8,depth:u8)->Result<Number,String>{
        use Number::*;
        if depth>48{return Err("expression too deep".into());}
        let rest=&t[*i..];
        let mut left=match rest {
            ["(",..]=>{
                *i+=1;
                let value=self.number(t,i,arg,item,screen,0,depth+1)?;
                if t.get(*i)!=Some(&")"){return Err("expected )".into());}
                *i+=1;value
            }
            ["-",..]=>{*i+=1;Binary('-',Box::new(Literal(0.)),Box::new(self.number(t,i,arg,item,screen,3,depth+1)?))}
            ["Client",".","window",".",method,"(",")",..]=>{
                *i+=7;
                match *method {"getGuiScaledWidth"=>Width,"getGuiScaledHeight"=>Height,_=>return Err(format!("unknown window method {method}"))}
            }
            ["Utils",".","getSystemTime","(",")",..]=>{*i+=5;Time}
            ["Math",".",method,"(",..]=>{
                *i+=4;
                let a=Box::new(self.number(t,i,arg,item,screen,0,depth+1)?);
                let result=match *method {
                    "floor"=>Floor(a),"sin"=>Sin(a),
                    "min" if t.get(*i)==Some(&",")=>{*i+=1;Binary('<',a,Box::new(self.number(t,i,arg,item,screen,0,depth+1)?))}
                    _=>return Err(format!("unsupported Math.{method}")),
                };
                if t.get(*i)!=Some(&")"){return Err("expected ) after Math call".into());}
                *i+=1;result
            }
            [obj,".",key,..] if *obj==arg=>{
                *i+=3;
                if item {match *key {"xOffset"=>X,"yOffset"=>Y,_=>return Err(format!("unknown decoration property {key}"))}}
                else if screen && t.get(*i..*i+2)==Some(&["(",")"][..]){
                    *i+=2;
                    match *key {"getMouseX"=>MouseX,"getMouseY"=>MouseY,"getPartialTick"=>Partial,_=>return Err(format!("unknown screen method {key}"))}
                }else{return Err(format!("unavailable property {key}"));}
            }
            [word,..]=>{
                *i+=1;
                if let Some(n)=self.numbers.get(word){n.clone()}
                else if let Some(hex)=word.strip_prefix("0x"){Literal(u32::from_str_radix(hex,16).map_err(|e|e.to_string())? as f64)}
                else{Literal(word.parse().map_err(|_|format!("expected number, found {word}"))?)}
            }
            _=>return Err("missing numeric argument".into()),
        };
        while let Some(op)=t.get(*i) {
            let prec=match *op {"+"|"-"=>1,"*"|"/"|"%"=>2,_=>break};
            if prec<min{break;}
            *i+=1;
            let rhs=self.number(t,i,arg,item,screen,prec+1,depth+1)?;
            left=Binary(op.chars().next().unwrap(),Box::new(left),Box::new(rhs));
        }
        Ok(left)
    }
}
