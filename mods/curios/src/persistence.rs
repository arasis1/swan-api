//! Curios attachment format. Decode into a fresh inventory before replacing
//! the current generation. Invalid equipment stays owned by the caller.
use crate::{equipment::{Cell, Context, Inventory, Stack}, slots::{DropRule,Slot}};
use mod_api::{Compound, Host, ItemStack, Tag};

pub const INVENTORY_ID:&str="curios:inventory";
type Result<T> = std::result::Result<T,&'static str>;

fn field<'a>(n:&'a Compound,k:&str)->Option<&'a Tag>{ n.get(&k.into()) }
fn child<'a>(n:&'a Compound,k:&str)->Result<&'a Compound>{
    if let Some(Tag::Compound(v))=field(n,k) {Ok(v)} else {Err("missing compound")}
}
fn number(n:&Compound,k:&str)->Result<i32>{
    if let Some(Tag::Int(v))=field(n,k) {Ok(*v)} else {Err("missing integer")}
}
fn list<'a>(n:&'a Compound,k:&str)->Result<impl Iterator<Item=Result<&'a Compound>>> {
    let values:&[Tag]=match field(n,k) {
        Some(Tag::List(v))=>v,
        None=>&[],
        _=>return Err("expected list"),
    };
    Ok(values.iter().map(|v| if let Tag::Compound(c)=v {Ok(c)} else {Err("expected compound entry")}))
}

fn container(len:i32,key:&str,values:Vec<Tag>)->Tag {
    Tag::compound([("Size",Tag::Int(len)),(key,Tag::List(values))])
}

pub struct Restored<S> {
    pub inventory:Inventory<S>,
    /// Deliver to the player or spawn at the non-player wearer, exactly once.
    pub invalid:Vec<S>,
}

pub(crate) fn capacity(base:i32, modifiers:impl Iterator<Item=Compound>)->Result<f64> {
    let mut add=base as f64;
    let mut by_base=vec![];
    let mut total=vec![];
    for m in modifiers {
        let Some(Tag::Double(bits))=field(&m,"amount") else {return Err("modifier amount")};
        let value=f64::from_bits(*bits);
        let Some(Tag::String(op))=field(&m,"operation") else {return Err("modifier operation")};
        match op.to_string_lossy().as_str() {
            "add_value"=>add+=value,
            "add_multiplied_base"=>by_base.push(value),
            "add_multiplied_total"=>total.push(value),
            _=>return Err("unknown slot modifier"),
        }
    }
    for amount in by_base {add+=base as f64*amount;}
    for amount in total {add*=amount;}
    if !add.is_finite() || add>i32::MAX as f64 {return Err("slot size overflow")}
    Ok(add)
}

impl<S: Stack> Inventory<S> {
    pub fn encode(&self, save:impl Fn(&S)->Option<Compound>)->Result<Compound> {
        let mut groups=Vec::new();
        for g in &self.groups {
            let mut data=Compound::new();
            let len=g.cells.len() as i32;
            let def=&g.slot;
            data.insert("SavedBaseSize".into(),Tag::Int(def.size));
            for (key,flag) in [("HasCosmetic",def.add_cosmetic),("Visible",def.use_native_gui),
                ("RenderToggle",def.render_toggle)] {
                data.insert(key.into(),Tag::Byte(flag as i8));
            }
            let drop_rule=match def.drop_rule {
                DropRule::Default=>"DEFAULT", DropRule::AlwaysKeep=>"ALWAYS_KEEP",
                DropRule::AlwaysDrop=>"ALWAYS_DROP", DropRule::Destroy=>"DESTROY",
            };
            data.insert("DropRule".into(),Tag::String(drop_rule.into()));
            for (k,key) in ["Stacks","Cosmetics"].into_iter().enumerate() {
                let mut entries=vec![];
                for (i,c) in g.cells.iter().enumerate() {
                    if let Some(stack)=&c.stacks[k] {
                        let mut item=save(stack).ok_or("stack encoding failed")?;
                        item.insert("Slot".into(),Tag::Int(i as i32));
                        entries.push(Tag::Compound(item));
                    }
                }
                data.insert(key.into(),container(len,"Items",entries));
            }
            for (key,value) in [("Renders","Render"),("ActiveStates","ActiveState")] {
                let entries=g.cells.iter().enumerate().map(|(i,c)| {
                    let flag=if key=="Renders" {c.render} else {c.active};
                    Tag::compound([("Slot",Tag::Int(i as i32)),(value,Tag::Byte(flag as i8))])
                }).collect();
                data.insert(key.into(),container(len,key,entries));
            }
            for (key,values) in [("PersistentModifiers",&g.persistent),("CachedModifiers",&g.cached)] {
                if !values.is_empty() || (key=="CachedModifiers" && !g.persistent.is_empty()) {
                    data.insert(key.into(),Tag::List(values.iter().cloned().map(Tag::Compound).collect()));
                }
            }
            groups.push(Tag::compound([("Identifier",Tag::String(def.id.as_str().into())),
                ("StacksHandler",Tag::Compound(data))]));
        }
        Ok([("Curios".into(),Tag::List(groups))].into_iter().collect())
    }

    pub fn restore(slots:&[Slot], root:&Compound, read:impl Fn(&Compound)->Option<S>,
        mut valid:impl FnMut(Context<'_>,&S)->bool)->Result<Restored<S>> {
        let mut inventory=Self::new(slots);
        let mut invalid=vec![];
        let mut seen=std::collections::BTreeSet::new();
        for group in list(root,"Curios")? {
            let group=group?;
            let Some(Tag::String(name))=field(group,"Identifier") else {return Err("slot id")};
            let id=name.to_string_lossy();
            if !seen.insert(id.clone()) {return Err("duplicate handler")}
            let data=child(group,"StacksHandler")?;
            let mut dst=inventory.groups.iter_mut().find(|g|g.slot.id==id);
            if let Some(g)=dst.as_deref_mut() {
                g.persistent=list(data,"PersistentModifiers")?.map(|v|v.cloned()).collect::<Result<_>>()?;
                g.cached=list(data,"CachedModifiers")?.map(|v|v.cloned()).collect::<Result<_>>()?;
                g.clear_cache = !g.cached.is_empty();
                if let Some(Tag::Int(shift))=field(data,"SizeShift") && *shift!=0 {
                    g.persistent.push([("id".into(),Tag::String("curios:legacy".into())),
                        ("amount".into(),Tag::Double((*shift as f64).to_bits())),
                        ("operation".into(),Tag::String("add_value".into()))].into_iter().collect());
                }
                let n=capacity(g.slot.size,g.persistent.iter().chain(&g.cached).cloned())? as usize;
                g.cells.try_reserve(n.saturating_sub(g.cells.len())).map_err(|_|"slot capacity")?;
                g.cells.resize_with(n,Cell::default);
            }
            // Interleave equipment and cosmetics by old index, even for removed groups.
            let mut old=std::collections::BTreeMap::new();
            for (k,key) in ["Stacks","Cosmetics"].into_iter().enumerate() {
                if field(data,key).is_none() {continue}
                let stacks=child(data,key)?;
                let size=number(stacks,"Size")?;
                for item in list(stacks,"Items")? {
                    let item=item?;
                    let i=number(item,"Slot")?;
                    if !(0..size).contains(&i) {continue}
                    let value=read(item).ok_or("unresolved item, keep original attachment")?;
                    if old.insert((i as usize,k),value).is_some() {return Err("duplicate slot")}
                }
            }
            for ((i,k),value) in old {
                if let Some(c)=dst.as_deref_mut().and_then(|g|g.cells.get_mut(i))
                    && valid(c.context(&id,i,false),&value) {
                    c.stacks[k]=Some(value);
                } else {invalid.push(value)}
            }
            // CurioInventory.init validates both kinds via the equipment handler
            // before copying saved render/active flags onto the new definition.
            if let Some(g)=dst {
                for (key,value) in [("Renders","Render"),("ActiveStates","ActiveState")] {
                    if field(data,key).is_none() {continue}
                    for entry in list(child(data,key)?,key)? {
                        let entry=entry?;
                        let Some(c)=g.cells.get_mut(number(entry,"Slot")? as usize) else {continue};
                        let flag=matches!(field(entry,value),Some(Tag::Byte(v)) if *v!=0);
                        if key=="Renders" {c.render=flag} else {c.active=flag}
                    }
                }
            }
        }
        Ok(Restored{inventory,invalid})
    }
}
impl Inventory<ItemStack> {
    // Compare a detached save against its own layout, before applying today's
    // definitions. A legitimate shrink must not hide an unknown field.
    pub(crate) fn verify_saved(host:&dyn Host,root:&Compound)->Result<()> {
        let mut slots=Vec::new();
        for entry in list(root,"Curios")? {
            let entry=entry?;
            let Some(Tag::String(id))=field(entry,"Identifier") else {return Err("slot id")};
            let data=child(entry,"StacksHandler")?;
            let flag=|key|matches!(field(data,key),Some(Tag::Byte(1)));
            let Some(Tag::String(rule))=field(data,"DropRule") else {return Err("drop rule")};
            let drop_rule=match &*rule.to_string_lossy() {
                "DEFAULT"=>DropRule::Default, "ALWAYS_KEEP"=>DropRule::AlwaysKeep,
                "ALWAYS_DROP"=>DropRule::AlwaysDrop, "DESTROY"=>DropRule::Destroy,
                _=>return Err("drop rule"),
            };
            slots.push(Slot{id:id.to_string_lossy().to_string(),size:number(data,"SavedBaseSize")?,
                order:slots.len() as i32,icon:String::new(),validators:Default::default(),drop_rule,
                use_native_gui:flag("Visible"),add_cosmetic:flag("HasCosmetic"),render_toggle:flag("RenderToggle")});
        }
        let old=Self::load_nbt(host,&slots,root,|_,_|true)?;
        if !old.invalid.is_empty() || old.inventory.save_nbt(host)?!=*root {
            return Err("non-lossless restore")
        }
        Ok(())
    }
    pub fn save_nbt(&self,host:&dyn Host)->Result<Compound> {
        self.encode(|s|s.to_nbt(host))
    }
    pub fn load_nbt(host:&dyn Host,defs:&[Slot],nbt:&Compound,
        valid:impl FnMut(Context<'_>,&ItemStack)->bool)->Result<Restored<ItemStack>> {
        Self::restore(defs,nbt,|n|ItemStack::from_nbt(host,n),valid)
    }
}
