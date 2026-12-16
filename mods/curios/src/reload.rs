//! Server reload resources own both prepared inputs and their resolved generation.
//! No process-wide world, player map or inventory is retained by the listeners.
use crate::{access, equipment::{self, Context}, lifetime::{Lifecycle, Rules, report},
    resources::{decode_entities, decode_slot}, slots::{*, validation::*}};
use mod_api::*;
use std::{collections::{BTreeMap, BTreeSet}, sync::{Arc, OnceLock, RwLock, atomic::{AtomicBool, Ordering}}};

/// The owning registration layer supplies original configuration and integrations.
/// No implicit "allow" when an item capability, predicate or event is needed.
pub trait Integrations: crate::death::Events + Send + Sync + 'static {
    fn wearer_random(&self)->Option<crate::lifetime::WearerRandom>{None}
    fn inputs(&self)->Result<(Vec<ImcSlot>,Vec<ConfigSlot>),String>;
    fn conditions(&self, root:&serde_json::Value)->Result<bool,String>;
    fn predicates<'a>(&'a self,host:&'a dyn Host,registry:&mut Predicates<'a,EntityRef,ItemStack>);
    fn has_curio(&self,host:&dyn Host,stack:&ItemStack)->bool;
    fn can_equip(&self,host:&dyn Host,test:&SlotResult<'_,EntityRef,ItemStack>)->bool;
    fn event(&self,host:&dyn Host,test:&SlotResult<'_,EntityRef,ItemStack>,initial:EquipResult)->EquipResult;
    /// 9.6.1 leaves result null until a listener sets it, even for an empty slot.
    fn unequip_event(&self,host:&dyn Host,wearer:EntityRef,ctx:Context<'_>,
        stack:Option<&ItemStack>,result:&mut Option<EquipResult>);
    fn can_unequip(&self,host:&dyn Host,wearer:EntityRef,ctx:Context<'_>,stack:&ItemStack)->bool;
}

pub struct Generation {
    pub definitions:Arc<Definitions>,
    pub assignments:Arc<Assignments>,
    lifetime:Lifecycle,
}
impl Generation {
    pub fn handle_invalid_stacks(&self,h:&mut dyn ServerHost,e:EntityRef)->Result<(),crate::lifetime::Failure>{
        self.lifetime.handle_invalid_stacks(h,e)
    }
}
struct Validation {
    defs:Arc<Definitions>,
    map:Arc<Assignments>,
    integrations:Arc<dyn Integrations>,
}
impl Rules for Validation {
    fn may_extract(&self,h:&dyn Host,e:EntityRef,holder:Holder,ctx:Context<'_>,
        stack:Option<&ItemStack>)->Result<bool,crate::lifetime::Failure>{
        use crate::lifetime::Failure;
        let extra=&self.integrations;
        let mut result=None;
        extra.unequip_event(h,e,ctx,stack,&mut result);
        let vote=result.unwrap_or(EquipResult::Default);
        if vote==EquipResult::False {return Ok(false)}
        let creative=match holder {
            Holder::Player(id)=>{
                let player=h.player(id).filter(|p|p.entity()==e).ok_or(Failure::Unavailable)?;
                player.is_creative(h).ok_or(Failure::Unavailable)?
            }
            Holder::Entity(_) => false,
            _=>return Err(Failure::Unavailable),
        };
        Ok(equipment::may_remove(stack,creative,|_|vote,|item|{
            let effect=EnchantmentEffect::new("minecraft:prevent_armor_change").unwrap();
            ItemResource::of(item).has_enchantment_effect(h,effect)
        },|item|!extra.has_curio(h,item) || extra.can_unequip(h,e,ctx,item)))
    }
    fn wearer_random(&self)->Option<crate::lifetime::WearerRandom>{self.integrations.wearer_random()}
    fn valid(&self,h:&dyn Host,e:EntityRef,ctx:Context<'_>,stack:&ItemStack)->bool {
        let Some(kind)=e.kind(h) else {return false};
        let assigned=equipment::assigned(&self.defs,&self.map,&kind.id(h));
        let service=h.tags();
        let Some(tags)=service.item_tags(stack.item()).and_then(|keys|
            keys.into_iter().map(|k|service.name(k).map(|id|id.to_string())).collect::<Option<Vec<_>>>())
        else {return false};
        let extra=&self.integrations;
        let mut predicates=Predicates::default();
        extra.predicates(h,&mut predicates);
        let check=|test:&SlotResult<'_,EntityRef,ItemStack>|extra.can_equip(h,test);
        ctx.valid(&e,stack,&tags,&predicates,&assigned,&self.defs.slots,
            if extra.has_curio(h,stack){Some(&check)}else{None},
            |test,initial|extra.event(h,test,initial))
    }
}

type Kinds=BTreeSet<String>;
struct Batch {
    integrations:Arc<dyn Integrations>,
    kinds:Kinds,
    defs:OnceLock<Arc<Definitions>>,
    files:OnceLock<Vec<EntityFile>>,
    active:RwLock<Option<Arc<Generation>>>,
}
impl Batch {
    fn resolve(&self,h:&dyn Host,refresh:bool)->Result<Arc<Generation>,String>{
        if !refresh && let Some(g)=self.active.read().unwrap().as_ref(){return Ok(g.clone())}
        let defs=self.defs.get().ok_or("slots not applied")?;
        let files=self.files.get().ok_or("entities not applied")?;
        let mut members=BTreeMap::new();
        for tag in files.iter().flat_map(|f|&f.tags).collect::<BTreeSet<_>>() {
            let values=self.kinds.iter().filter(|id|h.entity_type_in_tag(id,tag)).cloned().collect::<Vec<_>>();
            // Membership alone cannot distinguish a missing tag from an empty one.
            // Refuse the ambiguous duplicate case instead of accepting an invalid map.
            if values.is_empty() {
                if let Err(err)=merge_entities(defs,files,&BTreeMap::from([(tag.clone(),vec![])])){
                    return Err(format!("unresolved empty tag {err:?}"))
                }
            } else {members.insert(tag.clone(),values);}
        }
        let map=Arc::new(merge_entities(defs,files,&members).map_err(|err|format!("{err:?}"))?);
        let rules=Validation{defs:defs.clone(),map:map.clone(),integrations:self.integrations.clone()};
        let lifetime=Lifecycle::shared(defs.clone(),map.clone(),Arc::new(rules));
        let generation=Arc::new(Generation{definitions:defs.clone(),assignments:map,lifetime});
        *self.active.write().unwrap()=Some(generation.clone());
        Ok(generation)
    }
}
struct Slots(Arc<Batch>);
struct Entities(Arc<Batch>);
fn id(name:&str)->Identifier {Identifier::parse(name).expect("static Curios listener")}
fn error(resource:&Identifier,why:String)->ReloadResourceError{
    ReloadResourceError::new(resource.clone(),std::io::Error::other(why))
}
fn matched(inputs:&dyn Integrations,json:&serde_json::Value)->Result<bool,String>{
    if json.get("neoforge:conditions").is_some() {inputs.conditions(json)} else {Ok(true)}
}
impl ServerReloadListener for Slots {
    fn prepare(&self,c:&ServerReloadContext)->Result<Box<dyn ReloadApply>,ReloadResourceError>{
        let b=self.0.clone();
        if !b.kinds.contains("minecraft:player"){
            return Err(error(&id("curios:slots"),"entity type registry unavailable".into()))
        }
        let mut files=vec![];
        for key in c.list(){
            let decoded=decode_slot(key.namespace(),key.path(),c.read(key).unwrap(),
                |json|matched(&*b.integrations,json)).map_err(|why|error(key,why))?;
            for diagnostic in decoded.diagnostics {eprintln!("curios/slots/{key} {diagnostic}")}
            files.extend(decoded.file);
        }
        let (imc,common)=b.integrations.inputs().map_err(|why|error(&id("curios:slots"),why))?;
        let defs=merge_slots(&files,&imc,&common);
        Ok(<dyn ReloadApply>::new(move ||{let _=b.defs.set(Arc::new(defs));}))
    }
}
impl ServerReloadListener for Entities {
    fn prepare(&self,c:&ServerReloadContext)->Result<Box<dyn ReloadApply>,ReloadResourceError>{
        let b=self.0.clone();
        let mut files=vec![];
        for key in c.list(){
            let decoded=decode_entities(key.path(),c.read(key).unwrap(),
                |json|matched(&*b.integrations,json),|name|b.kinds.contains(name))
                .map_err(|why|error(key,why))?;
            for diagnostic in decoded.diagnostics {eprintln!("curios/entities/{key} {diagnostic}")}
            files.extend(decoded.file);
        }
        Ok(<dyn ReloadApply>::new(move ||{let _=b.files.set(files);}))
    }
}

static PENDING_TAG_REFRESH: AtomicBool = AtomicBool::new(false);

fn key()->ListenerKey<Slots>{ListenerKey::new(id("curios:slots"))}
fn read(h:&dyn ServerHost,refresh:bool)->Result<Arc<Generation>,String>{
    let slots=h.reload_resources().listener(&key()).ok_or("Curios reload unavailable")?;
    let refresh=refresh || PENDING_TAG_REFRESH.swap(false,Ordering::AcqRel);
    slots.0.resolve(h,refresh)
}
pub fn current(h:&dyn ServerHost)->Result<Arc<Generation>,String>{read(h,false)}
fn live(h:&dyn ServerHost)->Option<Arc<Generation>>{
    current(h).map_err(|why|eprintln!("curios {why}")).ok()
}

pub struct Server(pub Arc<dyn Integrations>);
impl Hooks for Server {
    fn subscribed(&self)->&'static [Option<HookId>]{
        &[hook_ids::register,hook_ids::add_server_reload_listeners,hook_ids::tags_updated,
          hook_ids::player_logged_in,hook_ids::player_clone,hook_ids::player_respawned,
          hook_ids::living_drops,hook_ids::entity_tick_listened,hook_ids::entity_tick_post,
          hook_ids::player_tick_post]
    }
    fn entity_tick_listened(&self,_:&mut dyn ServerHost,t:&mut EntityTickListenedEvent){
        t.listened=true;
    }
    fn entity_tick_post(&self,h:&mut dyn ServerHost,t:&mut EntityTickPostEvent<'_>){
        crate::lifetime::entity_post(h,t,|h|live(h).map(|g|g.lifetime.clone()));
    }
    fn player_tick_post(&self,side:HostSide<'_>,t:&mut PlayerTickPostEvent){
        crate::lifetime::player_post(side,t,|h|live(h).map(|g|g.lifetime.clone()));
    }
    fn listeners(&self)->&'static [Listener] {
        &[Listener{hook:hook_ids::living_drops,priority:i32::MAX,receive_cancelled:false}]
    }
    fn living_drops(&self,h:&mut dyn ServerHost,e:&mut LivingDropsEvent<'_>)->Flow {
        report(crate::death::player_drops(h,e,self.0.as_ref()));
        Flow::Continue
    }
    fn register(&self,r:&mut dyn Registrar,ctx:&RegistrationContext){
        let Ok(kinds)=ctx.registry("minecraft:entity_type") else {
            ctx.refuse("Curios requires the entity type registry");return
        };
        // Registration precedes datapacks. Only an assigned wearer receives a capability.
        for kind in kinds.iter(){
            access::provide(r,kind,|h,e|{
                let g=live(h)?;
                let kind=e.kind(h)?.id(h);
                if g.assignments.by_entity.get(&kind)?.is_empty(){return None}
                report(g.lifetime.resolve(h,e))
            });
        }
    }
    fn add_server_reload_listeners(&self,h:&dyn Host,e:&mut AddServerReloadListenersEvent<'_>){
        let batch=Arc::new(Batch{
            integrations:self.0.clone(),
            kinds:h.entity_type_keys().into_iter().map(|k|k.id(h)).collect(),
            defs:OnceLock::new(),files:OnceLock::new(),active:RwLock::new(None),
        });
        e.listeners.add_retained_listener(&key(),FileToIdConverter::json("curios/slots").unwrap(),
            Arc::new(Slots(batch.clone()))).expect("curios:slots");
        e.listeners.add_listener(id("curios:entities"),FileToIdConverter::json("curios/entities").unwrap(),
            Arc::new(Entities(batch))).expect("curios:entities");
    }
    fn tags_updated(&self,side:HostSide<'_>,e:&mut TagsUpdatedEvent){
        if matches!(side,HostSide::Server(_)) && matches!(e.cause,TagsUpdateCause::ServerDataLoad{..}) {
            PENDING_TAG_REFRESH.store(true,Ordering::Release);
        }
    }
    fn player_logged_in(&self,h:&mut dyn ServerHost,e:&mut PlayerLoggedInEvent<'_>){
        if let Some(g)=live(h){report(g.lifetime.player(h,e.player));}
    }
    fn player_respawned(&self,h:&mut dyn ServerHost,e:&mut PlayerRespawnedEvent<'_>){
        if let Some(g)=live(h){report(g.lifetime.player(h,e.player));}
    }
    fn player_clone(&self,h:&mut dyn ServerHost,e:&mut PlayerCloneEvent<'_>){
        report(Lifecycle::transfer(h,e.player,e.original));
    }
}
