use super::*;
use horizon_core::nbt::Tag;
use mod_api::serde_json::Value;
use std::cell::RefCell;

fn component(tag: &Tag) -> Value {
    match tag {
        Tag::End => Value::Null,
        Tag::Byte(n) => (*n).into(),
        Tag::Short(n) => (*n).into(),
        Tag::Int(n) => (*n).into(),
        Tag::Long(n) => (*n).into(),
        Tag::Float(n) => f32::from_bits(*n).into(),
        Tag::Double(n) => f64::from_bits(*n).into(),
        Tag::String(s) => s.to_string_lossy().to_string().into(),
        Tag::List(list) => Value::Array(list.iter().map(component).collect()),
        Tag::Compound(map) => Value::Object(map.iter().map(|(k,v)| (k.to_string_lossy().to_string(),component(v))).collect()),
        Tag::ByteArray(a) => a.clone().into(),
        Tag::IntArray(a) => a.clone().into(),
        Tag::LongArray(a) => a.clone().into(),
    }
}

fn fluid_sources(definitions:&std::collections::HashMap<String,horizon_world::fluid_definitions::FluidDefinition>)
    ->impl Iterator<Item=&'static str>+'_ {
    use horizon_world::fluid::{FluidKind,mod_fluids};
    // ModFluidType stores the source and flowing ids separately. TankOnly
    // identities have no default world state and require their owner's data.
    FluidKind::ALL.into_iter().map(FluidKind::name)
        .filter(|id|definitions.get(*id).is_some_and(|d|d.default.is_source()))
        .chain(mod_fluids().into_iter().map(|(_,ty)|ty.id.as_str()))
}

fn draw_fluid(batch:&mut HudBatch,atlas:&horizon_client::hud::HudAtlas,f:&jei::Fluid,x:f32,y:f32) {
    let Some(look)=horizon_client::fluid_models::item_appearance(&f.id) else {return;};
    let name=look.still.strip_prefix("minecraft:").unwrap_or(&look.still);
    let Some(mut rect)=atlas.sprites.get(name).copied() else {return;};
    let [a,r,g,b]=look.tint.to_be_bytes();
    let tint=horizon_client::hud::rgba(r,g,b,if a==0 {255} else {a});
    let height=(u64::from(f.amount)*16/u64::from(jei::BUCKET_VOLUME)).clamp(1,16) as f32;
    rect.v0=rect.v1-(rect.v1-rect.v0)*height/16.;
    batch.rect_uv(x,y+16.-height,16.,height,rect,tint);
}

fn register(game:&Game<'_>, recipes:&horizon_client::crafting::Recipes) -> Vec<ItemStack> {
    let mut rt=jei::Runtime::begin();
    let items=game.items();
    let packages=mod_api::__private::loaded_mods();
    let mut owners=std::collections::HashMap::new();
    for package in packages.iter() {
        owners.insert(package.id(),package.name());
        for ns in package.namespaces() {owners.entry(ns).or_insert(package.name());}
    }
    let mut tags=std::collections::HashMap::<&str,Vec<String>>::new();
    for (tag, members) in &items.item_tags {
        for id in members { tags.entry(id.as_str()).or_default().push(tag.clone()); }
    }
    let mut stacks=Vec::new();
    let creative=&game.creative_screen;
    for stack in creative.tabs.iter().filter(|t| !t.search && !t.inventory && !t.hotbar)
        .flat_map(|t| &t.items).chain(creative.search_items()) {
        let id=stack.item.as_ref();
        if stack.count==0 || id=="minecraft:air" {continue;}
        let components=horizon_client::item_data::effective_components(stack,items.component_defaults.get(id));
        let hidden=items.block_tags.get(jei::HIDDEN_TAG).is_some_and(|blocks|
            blocks.iter().any(|b|items.block_items.get(b).is_some_and(|s|s==id)));
        let index=stacks.len();
        let owner=id.split_once(':').map_or("minecraft",|(ns,_)|ns);
        if let Some(item)=rt.add_creative_item(index,id,component(&Tag::Compound(components)),owners.get(owner).copied().unwrap_or(owner),
            tags.get(id).map_or(&[],Vec::as_slice),hidden,||{
                stacks.push(stack.clone());
                game.stack_tooltip(stack).into_iter().map(|(line,_)|line.plain()).collect()
            }) {
            item.count=stack.count;
            item.damage=stack.damage;
        }
    }
    tags.clear();
    for (tag,members) in &items.fluid_tags {
        for id in members {tags.entry(id.as_str()).or_default().push(tag.clone());}
    }
    for id in fluid_sources(game.res.behaviours().fluid_definitions()) {
        let ns=id.split_once(':').unwrap().0;
        rt.add_fluid(id,true,Value::Object(Default::default()),jei::BUCKET_VOLUME,
            owners.get(ns).copied().unwrap_or(ns),tags.get(id).map_or(&[],Vec::as_slice),
            &horizon_client::fluid_tooltip::fluid_name(id));
    }
    let crafting=rt.category("minecraft:crafting",&["minecraft:crafting_table","minecraft:crafter"]);
    for (id,r) in &recipes.crafting {
        use horizon_client::crafting::Recipe;
        if matches!(r,Recipe::Shaped{..}|Recipe::Shapeless{..}) {
            crafting.recipes.push(recipe_id(id));
        }
    }
    for (kind,catalysts) in [
        ("minecraft:smelting",&["minecraft:furnace"][..]),
        ("minecraft:smoking",&["minecraft:smoker"]),
        ("minecraft:blasting",&["minecraft:blast_furnace"]),
        ("minecraft:campfire_cooking",&["minecraft:campfire","minecraft:soul_campfire"]),
    ] {
        let category=rt.category(kind,catalysts);
        category.recipes.extend(recipes.cooking.iter().filter(|r|r.kind==kind).map(|r|recipe_id(&r.id)));
    }
    rt.finish();
    jei::install(rt);
    stacks
}

fn recipe_id(id:&str)->String {
    if id.contains(':') {id.to_owned()} else {format!("minecraft:{id}")}
}

thread_local! {
    static CACHE:RefCell<([usize;5],u64,Vec<ItemStack>)>=RefCell::default();
}

pub(super) fn draw(game:&mut Game<'_>,batch:&mut HudBatch) {
    let Some(layout)=game.built_container(batch) else {return;};
    let right=layout.image[0]+layout.image[2];
    let excluded=layout.exclusion();
    game.refresh_creative_tabs();
    let recipes=game.synced_recipes().unwrap_or_else(||match &game.world_tables {
        Some(t)=>&t.recipes,
        None=>game.res.recipes(),
    });
    let creative=&game.creative_screen;
    let key=[creative.tabs.as_ptr() as usize,creative.search_items().as_ptr() as usize,
        recipes.crafting.as_ptr() as usize,recipes.cooking.as_ptr() as usize,
        Arc::as_ptr(&game.items().component_defaults) as usize];
    let revision=jei::revision();
    if CACHE.with_borrow(|(old,r,_)| *old!=key || *r!=revision) {
        jei::stop();
        let stacks=register(game,recipes);
        CACHE.with_borrow_mut(|cache| *cache=(key,revision,stacks));
    }
    let Some(frame)=jei::frame(right,batch.width,batch.height,&excluded) else {
        jei::ghost::cancel();
        return;
    };
    let [x,y,w,h]=frame.bounds;
    let atlas=&game.gui.atlas;
    batch.fill(atlas,x,y+h-18.,w,18.,if frame.focused {u32::MAX} else {0xff808080});
    batch.fill(atlas,x+1.,y+h-17.,w-2.,16.,0xff000000);
    let text=if frame.focused {format!("{}_",frame.text)} else {frame.text};
    let start=text.char_indices().rev().nth(((w-6.)/6.) as usize).map_or(0,|(i,c)|i+c.len_utf8());
    batch.text(atlas,&text[start..],x+3.,y+h-13.,u32::MAX,true);
    batch.text(atlas,"<",x+5.,y+5.,u32::MAX,true);
    batch.text(atlas,">",x+w-12.,y+5.,u32::MAX,true);
    let label=format!("{}/{}",frame.page,frame.pages);
    batch.text(atlas,&label,x+(w-label.len() as f32*6.)/2.,y+5.,u32::MAX,true);
    let (mx,my)=game.cursor;
    let hover=jei::item_under_mouse([mx,my], |i|i.handle);
    for (handle,left,top) in frame.slots {
        let stack=CACHE.with_borrow(|(_,_,stacks)| stacks[handle].clone());
        game.draw_item(batch,&stack,left,top);
    }
    let Some(rt)=jei::runtime() else {return;};
    for (index,left,top) in frame.fluid_slots {
        draw_fluid(batch,atlas,&rt.fluids[index],left,top);
    }
    if let Some(handle)=hover {
        let stack=CACHE.with_borrow(|(_,_,stacks)| stacks[handle].clone());
        game.draw_tooltip_lines(batch,&game.stack_tooltip(&stack),mx,my);
    } else if let Some((name,id))=jei::fluid_under_mouse([mx,my],|f|(f.display_name.clone(),f.id.clone())) {
        use horizon_client::text::Text;
        let mut lines=vec![(Text::literal(name),u32::MAX)];
        if game.options_advanced_tooltips() {
            lines.push((Text::literal(id),horizon_client::hud::rgba(85,85,85,255)));
        }
        game.draw_tooltip_lines(batch,&lines,mx,my);
    }
    for (sprite,[left,top]) in jei::ghost::ingredient_sprites([mx,my],batch.width) {
        match sprite {
            jei::ghost::Sprite::Item(handle)=>{
                let stack=CACHE.with_borrow(|(_,_,stacks)| stacks[handle].clone());
                game.draw_item(batch,&stack,left,top);
            }
            jei::ghost::Sprite::Fluid(i)=>draw_fluid(batch,atlas,&rt.fluids[i],left,top),
        }
    }
}
