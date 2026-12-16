use super::*;
use horizon_core::nbt::Tag;
use mod_api::serde_json::Value;
use std::cell::RefCell;
use std::time::Instant;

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
        Tag::Compound(map) => Value::Object(
            map.iter().map(|(k, v)| (k.to_string_lossy().to_string(), component(v))).collect(),
        ),
        Tag::ByteArray(a) => a.clone().into(),
        Tag::IntArray(a) => a.clone().into(),
        Tag::LongArray(a) => a.clone().into(),
    }
}

fn stack_components(stack: &ItemStack, items: &horizon_client::items::Items) -> Value {
    let comp = horizon_client::item_data::effective_components(
        stack,
        items.component_defaults.get(stack.item.as_ref()),
    );
    if comp.is_empty() {
        Value::Null
    } else {
        component(&Tag::Compound(comp))
    }
}

fn fluid_sources(
    definitions: &std::collections::HashMap<String, horizon_world::fluid_definitions::FluidDefinition>,
) -> impl Iterator<Item = &'static str> + '_ {
    use horizon_world::fluid::{FluidKind, mod_fluids};
    // ModFluidType stores the source and flowing ids separately. TankOnly
    // identities have no default world state and require their owner's data.
    FluidKind::ALL
        .into_iter()
        .map(FluidKind::name)
        .filter(|id| definitions.get(*id).is_some_and(|d| d.default.is_source()))
        .chain(mod_fluids().into_iter().map(|(_, ty)| ty.id.as_str()))
}

fn draw_fluid(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    f: &jei::Fluid,
    x: f32,
    y: f32,
) {
    let Some(look) = horizon_client::fluid_models::item_appearance(&f.id) else {
        return;
    };
    let name = look.still.strip_prefix("minecraft:").unwrap_or(&look.still);
    let Some(mut rect) = atlas.sprites.get(name).copied() else {
        return;
    };
    let [a, r, g, b] = look.tint.to_be_bytes();
    let tint = horizon_client::hud::rgba(r, g, b, if a == 0 { 255 } else { a });
    let height = (u64::from(f.amount) * 16 / u64::from(jei::BUCKET_VOLUME)).clamp(1, 16) as f32;
    rect.v0 = rect.v1 - (rect.v1 - rect.v0) * height / 16.0;
    batch.rect_uv(x, y + 16.0 - height, 16.0, height, rect, tint);
}

fn draw_fluid_by_id(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    id: &str,
    amount: u32,
    x: f32,
    y: f32,
) {
    let Some(look) = horizon_client::fluid_models::item_appearance(id) else {
        batch.fill(atlas, x, y, 16.0, 16.0, horizon_client::hud::rgba(64, 128, 220, 220));
        return;
    };
    let name = look.still.strip_prefix("minecraft:").unwrap_or(&look.still);
    let Some(mut rect) = atlas.sprites.get(name).copied() else {
        let [a, r, g, b] = look.tint.to_be_bytes();
        batch.fill(atlas, x, y, 16.0, 16.0, horizon_client::hud::rgba(r, g, b, if a == 0 { 255 } else { a }));
        return;
    };
    let [a, r, g, b] = look.tint.to_be_bytes();
    let tint = horizon_client::hud::rgba(r, g, b, if a == 0 { 255 } else { a });
    let height = (u64::from(amount) * 16 / u64::from(jei::BUCKET_VOLUME)).clamp(1, 16) as f32;
    rect.v0 = rect.v1 - (rect.v1 - rect.v0) * height / 16.0;
    batch.rect_uv(x, y + 16.0 - height, 16.0, height, rect, tint);
}

fn ingredient_slot(
    ing: &horizon_client::crafting::Ingredient,
    items: &horizon_client::items::Items,
) -> jei::RecipeSlot {
    if let Some(shown) = &ing.shown {
        let alts: Vec<_> = shown
            .iter()
            .filter(|s| s.count > 0 && s.item.as_ref() != "minecraft:air")
            .map(|s| jei::RecipeIngredient::item(s.item.as_ref(), s.count, stack_components(s, items)))
            .collect();
        if !alts.is_empty() {
            return jei::RecipeSlot { alternatives: alts, chance: None };
        }
    }
    let alts: Vec<_> = ing
        .order
        .iter()
        .filter(|id| id.as_str() != "minecraft:air")
        .map(|id| jei::RecipeIngredient::item(id.as_str(), 1, Value::Null))
        .collect();
    jei::RecipeSlot { alternatives: alts, chance: None }
}

fn stack_slot(stack: &ItemStack, items: &horizon_client::items::Items) -> jei::RecipeSlot {
    if stack.count == 0 || stack.item.as_ref() == "minecraft:air" {
        return jei::RecipeSlot::empty();
    }
    jei::RecipeSlot::single(jei::RecipeIngredient::item(
        stack.item.as_ref(),
        stack.count,
        stack_components(stack, items),
    ))
}

fn register(game: &Game<'_>, recipes: &horizon_client::crafting::Recipes) -> Vec<ItemStack> {
    let mut rt = jei::Runtime::begin();
    let items = game.items();
    let packages = mod_api::__private::loaded_mods();
    let mut owners = std::collections::HashMap::new();
    for package in packages.iter() {
        owners.insert(package.id(), package.name());
        for ns in package.namespaces() {
            owners.entry(ns).or_insert(package.name());
        }
    }
    let mut tags = std::collections::HashMap::<&str, Vec<String>>::new();
    for (tag, members) in &items.item_tags {
        for id in members {
            tags.entry(id.as_str()).or_default().push(tag.clone());
        }
    }
    let mut stacks = Vec::new();
    let creative = &game.creative_screen;
    jei::set_collecting(true);
    for stack in creative
        .tabs
        .iter()
        .filter(|t| !t.search && !t.inventory && !t.hotbar)
        .flat_map(|t| &t.items)
        .chain(creative.search_items())
    {
        let id = stack.item.as_ref();
        if stack.count == 0 || id == "minecraft:air" {
            continue;
        }
        let components =
            horizon_client::item_data::effective_components(stack, items.component_defaults.get(id));
        let hidden = items.block_tags.get(jei::HIDDEN_TAG).is_some_and(|blocks| {
            blocks.iter().any(|b| items.block_items.get(b).is_some_and(|s| s == id))
        });
        let index = stacks.len();
        let owner = id.split_once(':').map_or("minecraft", |(ns, _)| ns);
        if let Some(item) = rt.add_creative_item(
            index,
            id,
            component(&Tag::Compound(components)),
            owners.get(owner).copied().unwrap_or(owner),
            tags.get(id).map_or(&[], Vec::as_slice),
            hidden,
            || {
                stacks.push(stack.clone());
                game.stack_tooltip(stack).into_iter().map(|(line, _)| line.plain()).collect()
            },
        ) {
            item.count = stack.count;
            item.damage = stack.damage;
        }
    }
    jei::set_collecting(false);

    tags.clear();
    for (tag, members) in &items.fluid_tags {
        for id in members {
            tags.entry(id.as_str()).or_default().push(tag.clone());
        }
    }
    for id in fluid_sources(game.res.behaviours().fluid_definitions()) {
        let ns = id.split_once(':').map_or("minecraft", |(ns, _)| ns);
        rt.add_fluid(
            id,
            true,
            Value::Object(Default::default()),
            jei::BUCKET_VOLUME,
            owners.get(ns).copied().unwrap_or(ns),
            tags.get(id).map_or(&[], Vec::as_slice),
            &horizon_client::fluid_tooltip::fluid_name(id),
        );
    }

    // Register vanilla categories with their catalysts first.
    rt.category("minecraft:crafting", &["minecraft:crafting_table", "minecraft:crafter"]);
    for (kind, catalysts) in [
        ("minecraft:smelting", &["minecraft:furnace"][..]),
        ("minecraft:smoking", &["minecraft:smoker"]),
        ("minecraft:blasting", &["minecraft:blast_furnace"]),
        ("minecraft:campfire_cooking", &["minecraft:campfire", "minecraft:soul_campfire"]),
        ("minecraft:stonecutting", &["minecraft:stonecutter"]),
        ("minecraft:smithing", &["minecraft:smithing_table"]),
        ("minecraft:brewing", &["minecraft:brewing_stand"]),
    ] {
        rt.category(kind, catalysts);
    }

    // 1. Live synced crafting recipes.
    for (id, r) in &recipes.crafting {
        use horizon_client::crafting::Recipe;
        match r {
            Recipe::Shaped { width, height, cells, result } => {
                let out = result.create();
                let rid = recipe_id(id);
                let inputs = cells
                    .iter()
                    .map(|c| c.as_ref().map_or_else(jei::RecipeSlot::empty, |i| ingredient_slot(i, items)))
                    .collect();
                rt.add_recipe(jei::RecipeEntry {
                    id: rid,
                    category: "minecraft:crafting".into(),
                    kind: jei::RecipeKind::CraftingShaped,
                    width: (*width).clamp(1, 3) as u8,
                    height: (*height).clamp(1, 3) as u8,
                    inputs,
                    outputs: vec![stack_slot(&out, items)],
                    cooking_time: None,
                    experience: None,
                    note: String::new(),
                });
            }
            Recipe::Shapeless { ingredients, result } => {
                let out = result.create();
                let rid = recipe_id(id);
                let inputs = ingredients.iter().map(|i| ingredient_slot(i, items)).collect();
                rt.add_recipe(jei::RecipeEntry {
                    id: rid,
                    category: "minecraft:crafting".into(),
                    kind: jei::RecipeKind::CraftingShapeless,
                    width: 0,
                    height: 0,
                    inputs,
                    outputs: vec![stack_slot(&out, items)],
                    cooking_time: None,
                    experience: None,
                    note: String::new(),
                });
            }
            _ => {}
        }
    }

    // 2. Live synced cooking recipes (smelting, blasting, smoking, campfire).
    for c in &recipes.cooking {
        let kind = match c.kind.as_str() {
            "minecraft:smelting" => jei::RecipeKind::Smelting,
            "minecraft:blasting" => jei::RecipeKind::Blasting,
            "minecraft:smoking" => jei::RecipeKind::Smoking,
            "minecraft:campfire_cooking" => jei::RecipeKind::Campfire,
            _ => continue,
        };
        rt.add_recipe(jei::RecipeEntry {
            id: recipe_id(&c.id),
            category: c.kind.clone(),
            kind,
            width: 1,
            height: 1,
            inputs: vec![ingredient_slot(&c.ingredient, items)],
            outputs: vec![stack_slot(&c.result, items)],
            cooking_time: Some(c.time),
            experience: Some(c.experience),
            note: String::new(),
        });
    }

    // 3. Station recipes (stonecutting, smithing, brewing).
    let stations = game.stations();
    for s in &stations.recipes.stonecutting {
        rt.add_recipe(jei::RecipeEntry {
            id: recipe_id(&s.id),
            category: "minecraft:stonecutting".into(),
            kind: jei::RecipeKind::Stonecutting,
            width: 1,
            height: 1,
            inputs: vec![ingredient_slot(&s.input, items)],
            outputs: vec![stack_slot(&s.result, items)],
            cooking_time: None,
            experience: None,
            note: String::new(),
        });
    }
    for s in &stations.recipes.smithing {
        use horizon_client::stations::Smithing;
        let (id, inputs, outputs) = match s {
            Smithing::Transform { id, template, base, addition, result } => (
                id,
                vec![
                    template.as_ref().map_or_else(jei::RecipeSlot::empty, |i| ingredient_slot(i, items)),
                    ingredient_slot(base, items),
                    addition.as_ref().map_or_else(jei::RecipeSlot::empty, |i| ingredient_slot(i, items)),
                ],
                vec![stack_slot(&result.create(), items)],
            ),
            Smithing::Trim { id, template, base, addition, .. } => (
                id,
                vec![
                    ingredient_slot(template, items),
                    ingredient_slot(base, items),
                    ingredient_slot(addition, items),
                ],
                vec![ingredient_slot(base, items)],
            ),
        };
        rt.add_recipe(jei::RecipeEntry {
            id: recipe_id(id),
            category: "minecraft:smithing".into(),
            kind: jei::RecipeKind::Smithing,
            width: 3,
            height: 1,
            inputs,
            outputs,
            cooking_time: None,
            experience: None,
            note: String::new(),
        });
    }
    for b in &stations.brewing.recipes {
        let potion_slot = |p: &horizon_client::brewing::PotionIngredient| -> jei::RecipeSlot {
            let mut item_ids: Vec<&String> = p.items.iter().collect();
            item_ids.sort();
            let mut potions: Vec<&String> = p.potions.iter().flatten().collect();
            potions.sort();
            let mut alts = Vec::new();
            for item in item_ids {
                if potions.is_empty() {
                    alts.push(jei::RecipeIngredient::item(item.as_str(), 1, Value::Null));
                } else {
                    for pot in &potions {
                        alts.push(jei::RecipeIngredient::item(
                            item.as_str(),
                            1,
                            mod_api::serde_json::json!({"minecraft:potion_contents": {"potion": pot}}),
                        ));
                    }
                }
            }
            jei::RecipeSlot { alternatives: alts, chance: None }
        };
        rt.add_recipe(jei::RecipeEntry {
            id: recipe_id(&b.id),
            category: "minecraft:brewing".into(),
            kind: jei::RecipeKind::Brewing,
            width: 1,
            height: 2,
            inputs: vec![potion_slot(&b.input), potion_slot(&b.reagent)],
            outputs: vec![stack_slot(&b.output, items)],
            cooking_time: None,
            experience: None,
            note: String::new(),
        });
    }

    // 4. Pack-agnostic custom/mod recipe types from synced `recipes.by_type`.
    let tag_lookup = |tag: &str| -> Vec<String> {
        let key = if tag.contains(':') { tag.to_owned() } else { format!("minecraft:{tag}") };
        items
            .item_tags
            .get(&key)
            .map(|members| members.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    };
    let mut custom_types: Vec<&String> = recipes
        .by_type
        .keys()
        .filter(|k| !k.starts_with("minecraft:"))
        .collect();
    custom_types.sort();
    for kind in custom_types {
        let Some(snaps) = recipes.by_type.get(kind) else { continue; };
        for snap in snaps.iter() {
            if let Some(entry) = jei::recipes::parse_generic_recipe(&snap.id, kind, &snap.json, &tag_lookup) {
                rt.add_recipe(entry);
            }
        }
    }

    rt.finish();
    jei::install(rt);
    stacks
}

fn recipe_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

thread_local! {
    static CACHE: RefCell<([usize; 5], u64, Vec<ItemStack>)> = RefCell::default();
    static START: Instant = Instant::now();
}

fn draw_box(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    rect: [f32; 4],
    bg: u32,
    border: u32,
) {
    let [x, y, w, h] = rect;
    batch.fill(atlas, x, y, w, h, bg);
    batch.fill(atlas, x, y, w, 1.0, border);
    batch.fill(atlas, x, y + h - 1.0, w, 1.0, border);
    batch.fill(atlas, x, y + 1.0, 1.0, (h - 2.0).max(0.0), border);
    batch.fill(atlas, x + w - 1.0, y + 1.0, 1.0, (h - 2.0).max(0.0), border);
}

fn draw_beveled_panel(batch: &mut HudBatch, atlas: &horizon_client::hud::HudAtlas, rect: [f32; 4]) {
    use horizon_client::hud::rgba;
    let [x, y, w, h] = rect;
    let outer = rgba(0, 0, 0, 235);
    let hi = rgba(255, 255, 255, 255);
    let mid = rgba(198, 198, 198, 255);
    let lo = rgba(85, 85, 85, 255);
    batch.fill(atlas, x, y, w, h, outer);
    batch.fill(atlas, x + 1.0, y + 1.0, w - 2.0, h - 2.0, mid);
    batch.fill(atlas, x + 1.0, y + 1.0, w - 3.0, 2.0, hi);
    batch.fill(atlas, x + 1.0, y + 1.0, 2.0, h - 3.0, hi);
    batch.fill(atlas, x + 2.0, y + h - 3.0, w - 3.0, 2.0, lo);
    batch.fill(atlas, x + w - 3.0, y + 2.0, 2.0, h - 3.0, lo);
}

fn draw_slot_well(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    rect: [f32; 4],
    hovered: bool,
) {
    use horizon_client::hud::rgba;
    let [x, y, w, h] = rect;
    batch.fill(atlas, x, y, w, 1.0, rgba(55, 55, 55, 255));
    batch.fill(atlas, x, y, 1.0, h, rgba(55, 55, 55, 255));
    batch.fill(atlas, x + 1.0, y + h - 1.0, w - 1.0, 1.0, rgba(255, 255, 255, 255));
    batch.fill(atlas, x + w - 1.0, y + 1.0, 1.0, h - 1.0, rgba(255, 255, 255, 255));
    batch.fill(atlas, x + 1.0, y + 1.0, w - 2.0, h - 2.0, rgba(139, 139, 139, 255));
    if hovered {
        batch.fill(atlas, x + 1.0, y + 1.0, w - 2.0, h - 2.0, rgba(255, 255, 255, 110));
    }
}

fn draw_arrow(batch: &mut HudBatch, atlas: &horizon_client::hud::HudAtlas, rect: [f32; 4]) {
    use horizon_client::hud::rgba;
    let [x, y, w, h] = rect;
    let col = rgba(96, 96, 96, 255);
    let cy = y + (h * 0.5).floor();
    let shaft_w = (w - 7.0).max(4.0);
    batch.fill(atlas, x, cy - 2.0, shaft_w, 4.0, col);
    for step in 0..6 {
        let half = (6 - step) as f32;
        batch.fill(atlas, x + shaft_w + step as f32, cy - half, 1.0, half * 2.0, col);
    }
}

fn draw_flame(batch: &mut HudBatch, atlas: &horizon_client::hud::HudAtlas, rect: [f32; 4]) {
    use horizon_client::hud::rgba;
    let [x, y, w, h] = rect;
    let cx = x + (w * 0.5).floor();
    batch.fill(atlas, cx - 4.0, y + h - 5.0, 8.0, 4.0, rgba(235, 110, 20, 255));
    batch.fill(atlas, cx - 3.0, y + h - 9.0, 6.0, 5.0, rgba(250, 165, 30, 255));
    batch.fill(atlas, cx - 1.5, y + h - 12.0, 3.0, 4.0, rgba(255, 225, 80, 255));
}

fn draw_button(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    rect: [f32; 4],
    label: &str,
    hovered: bool,
    enabled: bool,
) {
    use horizon_client::hud::rgba;
    let bg = if !enabled {
        rgba(50, 50, 50, 170)
    } else if hovered {
        rgba(95, 115, 145, 220)
    } else {
        rgba(65, 65, 65, 210)
    };
    let border = if hovered && enabled {
        rgba(235, 235, 235, 255)
    } else {
        rgba(30, 30, 30, 235)
    };
    let fg = if enabled { u32::MAX } else { rgba(130, 130, 130, 255) };
    draw_box(batch, atlas, rect, bg, border);
    let tx = rect[0] + ((rect[2] - label.len() as f32 * 6.0) * 0.5).max(1.0);
    let ty = rect[1] + ((rect[3] - 8.0) * 0.5).max(1.0);
    batch.text(atlas, label, tx, ty, fg, true);
}

fn draw_ingredient_stack(
    game: &Game<'_>,
    batch: &mut HudBatch,
    handle: Option<usize>,
    id: &str,
    count: u32,
    x: f32,
    y: f32,
) {
    let mut stack = match handle {
        Some(h) => CACHE.with_borrow(|(_, _, stacks)| stacks.get(h).cloned()),
        None => None,
    }
    .unwrap_or_else(|| ItemStack {
        item: id.into(),
        count: count.clamp(1, 99),
        damage: 0,
        extra: None,
    });
    stack.count = count.clamp(1, 99);
    game.draw_item(batch, &stack, x, y);
}

fn inside_rect(p: [f32; 2], r: [f32; 4]) -> bool {
    p[0] >= r[0] && p[0] < r[0] + r[2] && p[1] >= r[1] && p[1] < r[1] + r[3]
}

fn fluid_tooltip_lines(
    game: &Game<'_>,
    rt: &jei::Runtime,
    id: &str,
    name: &str,
    amount: u32,
    mod_name: &str,
    components: &Value,
) -> Vec<(horizon_client::text::Text, u32)> {
    use horizon_client::hud::rgba;
    use horizon_client::text::Text;
    let mut lines = vec![(Text::literal(name), u32::MAX)];
    lines.push((Text::literal(format!("{amount} mB")), rgba(170, 170, 170, 255)));
    if game.options_advanced_tooltips() {
        lines.push((Text::literal(id), rgba(85, 85, 85, 255)));
    }
    if !mod_name.is_empty() {
        lines.push((Text::literal(mod_name), rgba(85, 85, 255, 255)));
    }
    if jei::hints_enabled() {
        let counts = rt.fluid_counts(id, components);
        if counts.recipes > 0 {
            lines.push((Text::literal(format!("R: Recipes ({})", counts.recipes)), rgba(170, 170, 170, 255)));
        }
        if counts.uses > 0 {
            lines.push((Text::literal(format!("U: Uses ({})", counts.uses)), rgba(170, 170, 170, 255)));
        }
        if jei::is_bookmarked(jei::BookmarkKind::Fluid, id, components) {
            lines.push((Text::literal("* Bookmarked"), rgba(255, 255, 85, 255)));
        }
    }
    lines
}

pub(super) fn draw(game: &mut Game<'_>, batch: &mut HudBatch) {
    // A custom screen has no container. Build the same catalog even when
    // the player opens it before ever visiting the inventory.
    let container = if game.mod_screen().is_some() {
        None
    } else if let Some(layout) = game.built_container(batch) {
        Some((layout.image[0], layout.image[0] + layout.image[2], layout.exclusion()))
    } else {
        return;
    };
    game.refresh_creative_tabs();
    let recipes = game.synced_recipes().unwrap_or_else(|| match &game.world_tables {
        Some(t) => &t.recipes,
        None => game.res.recipes(),
    });
    let creative = &game.creative_screen;
    let key = [
        creative.tabs.as_ptr() as usize,
        creative.search_items().as_ptr() as usize,
        recipes.crafting.as_ptr() as usize,
        recipes.cooking.as_ptr() as usize,
        Arc::as_ptr(&game.items().component_defaults) as usize,
    ];
    let revision = jei::revision();
    if CACHE.with_borrow(|(old, r, _)| *old != key || *r != revision) {
        jei::stop();
        let stacks = register(game, recipes);
        CACHE.with_borrow_mut(|cache| *cache = (key, revision, stacks));
    }

    let elapsed_ms = START.with(|s| s.elapsed().as_millis() as u64);
    let tick_sec = elapsed_ms / 1000;
    let caret_on = (elapsed_ms / 500) % 2 == 0;
    let (mx, my) = game.cursor;
    let mouse = [mx, my];
    let overlay = if let Some((left, right, excluded)) = container {
        jei::overlay_frame(left, right, batch.width, batch.height, &excluded, mouse, tick_sec)
    } else if let Some(owner) = game.mod_screen() {
        let Some(frame) = jei::mod_screen_frame(owner, batch.width, batch.height, mouse, tick_sec) else {
            return;
        };
        frame
    } else {
        return;
    };

    if overlay.grid.is_none() && overlay.bookmarks.is_none() && overlay.viewer.is_none() {
        jei::ghost::cancel();
        return;
    }

    let Some(rt) = jei::runtime() else {
        return;
    };
    let atlas = &game.gui.atlas;

    // 1. Right-side ingredient grid.
    if let Some(frame) = &overlay.grid {
        let [x, y, w, h] = frame.bounds;
        use horizon_client::hud::rgba;
        draw_box(batch, atlas, [x - 1.0, y, w + 2.0, h], rgba(16, 16, 20, 125), rgba(70, 70, 80, 180));

        // Top paging header.
        let prev_r = [x + 1.0, y + 1.0, 16.0, 16.0];
        let next_r = [x + w - 17.0, y + 1.0, 16.0, 16.0];
        draw_button(batch, atlas, prev_r, "<", inside_rect(mouse, prev_r), frame.pages > 1);
        draw_button(batch, atlas, next_r, ">", inside_rect(mouse, next_r), frame.pages > 1);
        let label = format!("{}/{}", frame.page, frame.pages);
        batch.text(atlas, &label, x + (w - label.len() as f32 * 6.0) * 0.5, y + 5.0, u32::MAX, true);

        // Slot hover highlight.
        if let Some([hx, hy, hw, hh]) = overlay.hovered_grid_slot {
            batch.fill(atlas, hx, hy, hw, hh, rgba(255, 255, 255, 95));
        }

        // Items and fluids.
        for &(handle, sx, sy) in &frame.slots {
            let stack = CACHE.with_borrow(|(_, _, stacks)| stacks[handle].clone());
            game.draw_item(batch, &stack, sx, sy);
        }
        for &(index, sx, sy) in &frame.fluid_slots {
            draw_fluid(batch, atlas, &rt.fluids[index], sx, sy);
        }

        // Bottom search box.
        let search_r = [x, y + h - 18.0, w, 18.0];
        let border = if frame.focused {
            rgba(255, 255, 255, 255)
        } else {
            rgba(128, 128, 128, 255)
        };
        draw_box(batch, atlas, search_r, rgba(0, 0, 0, 235), border);
        if frame.text.is_empty() && !frame.focused {
            batch.text(atlas, "Search...", x + 4.0, y + h - 13.0, rgba(120, 120, 120, 255), true);
        } else {
            if overlay.search_selected {
                let sel_w = ((frame.text.chars().count() as f32) * 6.0).min(w - 8.0);
                batch.fill(atlas, x + 3.0, y + h - 15.0, sel_w, 12.0, rgba(50, 90, 180, 180));
            }
            let display = if frame.focused && caret_on {
                let mut s = frame.text.clone();
                let byte = s
                    .char_indices()
                    .nth(overlay.search_cursor)
                    .map_or(s.len(), |(b, _)| b);
                s.insert(byte, '|');
                s
            } else {
                frame.text.clone()
            };
            let max_chars = ((w - 6.0) / 6.0).max(1.0) as usize;
            let start = display
                .char_indices()
                .rev()
                .nth(max_chars)
                .map_or(0, |(i, c)| i + c.len_utf8());
            batch.text(atlas, &display[start..], x + 3.0, y + h - 13.0, u32::MAX, true);
        }
    }

    // 2. Left-side bookmark bar.
    if let Some(bar) = &overlay.bookmarks {
        use horizon_client::hud::rgba;
        let [bx, by, bw, _bh] = bar.bounds;
        draw_box(batch, atlas, bar.bounds, rgba(16, 16, 20, 130), rgba(70, 70, 80, 180));
        if let Some(pr) = bar.prev_rect {
            draw_button(batch, atlas, pr, "<", inside_rect(mouse, pr), true);
        }
        if let Some(nr) = bar.next_rect {
            draw_button(batch, atlas, nr, ">", inside_rect(mouse, nr), true);
        }
        let header = if bar.pages > 1 {
            format!("{}/{}", bar.page, bar.pages)
        } else {
            "*".into()
        };
        batch.text(
            atlas,
            &header,
            bx + (bw - header.len() as f32 * 6.0) * 0.5,
            by + 5.0,
            rgba(255, 225, 95, 255),
            true,
        );
        for cell in &bar.cells {
            let is_hl = bar.hovered == Some(cell.bookmark_index)
                || bar.dragging == Some(cell.bookmark_index);
            if is_hl {
                batch.fill(atlas, cell.x - 1.0, cell.y - 1.0, 18.0, 18.0, rgba(255, 255, 255, 95));
            }
            match cell.kind {
                jei::BookmarkKind::Item => {
                    draw_ingredient_stack(game, batch, cell.handle, &cell.id, 1, cell.x, cell.y);
                }
                jei::BookmarkKind::Fluid => {
                    if let Some(fi) = cell.fluid_index {
                        draw_fluid(batch, atlas, &rt.fluids[fi], cell.x, cell.y);
                    } else {
                        draw_fluid_by_id(batch, atlas, &cell.id, jei::BUCKET_VOLUME, cell.x, cell.y);
                    }
                }
            }
        }
    }

    // 3. Centered Recipe / Usage Viewer modal.
    if let Some(viewer) = &overlay.viewer {
        use horizon_client::hud::rgba;
        // Draw inactive tabs first, then panel, then active tab on top so it merges cleanly.
        for tab in viewer.tabs.iter().filter(|t| !t.active) {
            draw_box(batch, atlas, tab.rect, rgba(145, 145, 145, 255), rgba(0, 0, 0, 235));
            if let Some(cid) = &tab.catalyst_id {
                draw_ingredient_stack(game, batch, tab.catalyst_handle, cid, 1, tab.rect[0] + 4.0, tab.rect[1] + 3.0);
            }
        }
        draw_beveled_panel(batch, atlas, viewer.panel);
        for tab in viewer.tabs.iter().filter(|t| t.active) {
            let [tx, ty, tw, th] = tab.rect;
            batch.fill(atlas, tx, ty, tw, th, rgba(0, 0, 0, 235));
            batch.fill(atlas, tx + 1.0, ty + 1.0, tw - 2.0, th + 1.0, rgba(198, 198, 198, 255));
            batch.fill(atlas, tx + 1.0, ty + 1.0, tw - 3.0, 2.0, rgba(255, 255, 255, 255));
            batch.fill(atlas, tx + 1.0, ty + 1.0, 2.0, th, rgba(255, 255, 255, 255));
            if let Some(cid) = &tab.catalyst_id {
                draw_ingredient_stack(game, batch, tab.catalyst_handle, cid, 1, tx + 4.0, ty + 3.0);
            }
        }

        // Header controls.
        draw_button(batch, atlas, viewer.back_rect, "<", inside_rect(mouse, viewer.back_rect), viewer.can_go_back);
        draw_button(batch, atlas, viewer.close_rect, "X", inside_rect(mouse, viewer.close_rect), true);
        let title_x = viewer.title_rect[0]
            + ((viewer.title_rect[2] - viewer.title.len() as f32 * 6.0) * 0.5).max(0.0);
        batch.text(atlas, &viewer.title, title_x, viewer.title_rect[1] + 4.0, rgba(50, 50, 50, 255), false);

        // Recipe cards.
        for card in &viewer.cards {
            draw_box(batch, atlas, card.rect, rgba(182, 182, 182, 255), rgba(115, 115, 115, 255));
            if let Some(arrow) = card.arrow {
                draw_arrow(batch, atlas, arrow);
            }
            if let Some(flame) = card.flame {
                draw_flame(batch, atlas, flame);
            }
            for slot in &card.slots {
                let hovered = inside_rect(mouse, slot.rect);
                draw_slot_well(batch, atlas, slot.rect, hovered);
                let pad_x = (slot.rect[2] - 16.0) * 0.5;
                let pad_y = (slot.rect[3] - 16.0) * 0.5;
                match &slot.ingredient {
                    Some(jei::RecipeIngredient::Item { id, count, .. }) => {
                        draw_ingredient_stack(
                            game,
                            batch,
                            slot.catalog_item_handle,
                            id,
                            *count,
                            slot.rect[0] + pad_x,
                            slot.rect[1] + pad_y,
                        );
                    }
                    Some(jei::RecipeIngredient::Fluid { id, amount, .. }) => {
                        if let Some(fi) = slot.catalog_fluid_index {
                            draw_fluid(batch, atlas, &rt.fluids[fi], slot.rect[0] + pad_x, slot.rect[1] + pad_y);
                        } else {
                            draw_fluid_by_id(batch, atlas, id, *amount, slot.rect[0] + pad_x, slot.rect[1] + pad_y);
                        }
                    }
                    None => {}
                }
                if let Some(chance) = slot.chance.filter(|&c| c < 99.9) {
                    let ch = format!("{:.0}%", chance);
                    batch.text(
                        atlas,
                        &ch,
                        slot.rect[0] + 1.0,
                        slot.rect[1] + slot.rect[3] + 1.0,
                        rgba(64, 64, 64, 255),
                        false,
                    );
                }
            }
            if !card.badge.is_empty() {
                batch.text(
                    atlas,
                    &card.badge,
                    card.rect[0] + card.rect[2] - card.badge.len() as f32 * 6.0 - 4.0,
                    card.rect[1] + 4.0,
                    rgba(85, 85, 85, 255),
                    false,
                );
            }
            if !card.caption.is_empty() {
                batch.text(
                    atlas,
                    &card.caption,
                    card.rect[0] + card.rect[2] - card.caption.len() as f32 * 6.0 - 4.0,
                    card.rect[1] + card.rect[3] - 11.0,
                    rgba(75, 75, 75, 255),
                    false,
                );
            }
        }

        // Footer pagination.
        draw_button(batch, atlas, viewer.prev_rect, "<", inside_rect(mouse, viewer.prev_rect), viewer.pages > 1);
        draw_button(batch, atlas, viewer.next_rect, ">", inside_rect(mouse, viewer.next_rect), viewer.pages > 1);
        let plabel = format!("{}/{}", viewer.page, viewer.pages);
        let px = viewer.panel[0] + (viewer.panel[2] - plabel.len() as f32 * 6.0) * 0.5;
        batch.text(atlas, &plabel, px, viewer.prev_rect[1] + 3.0, rgba(50, 50, 50, 255), false);
    }

    // 4. Ghost drag sprites on top of panels.
    for (sprite, [left_x, top_y]) in jei::ghost::ingredient_sprites(mouse, batch.width) {
        match sprite {
            jei::ghost::Sprite::Item(handle) => {
                let stack = CACHE.with_borrow(|(_, _, stacks)| stacks[handle].clone());
                game.draw_item(batch, &stack, left_x, top_y);
            }
            jei::ghost::Sprite::Fluid(i) => draw_fluid(batch, atlas, &rt.fluids[i], left_x, top_y),
        }
    }

    // 5. Tooltips last so nothing occludes them.
    if let Some(tip) = overlay.tooltip {
        use horizon_client::hud::rgba;
        use horizon_client::text::Text;
        match tip {
            jei::TooltipTarget::ItemHandle(handle) => {
                let stack = CACHE.with_borrow(|(_, _, stacks)| stacks[handle].clone());
                game.draw_tooltip_lines(batch, &game.stack_tooltip(&stack), mx, my);
            }
            jei::TooltipTarget::FluidIndex(i) => {
                let f = &rt.fluids[i];
                let lines = fluid_tooltip_lines(game, &rt, &f.id, &f.display_name, f.amount, f.mod_name(), &f.components);
                game.draw_tooltip_lines(batch, &lines, mx, my);
            }
            jei::TooltipTarget::BookmarkItem { handle, id } => {
                let mut lines = match handle {
                    Some(h) => {
                        let stack = CACHE.with_borrow(|(_, _, stacks)| stacks[h].clone());
                        game.stack_tooltip(&stack)
                    }
                    None => vec![(Text::literal(rt.item_display_name(&id).unwrap_or(&id)), u32::MAX)],
                };
                lines.push((
                    Text::literal("Left: Recipes | Right: Uses | A/Shift: Remove | Drag: Reorder"),
                    rgba(150, 150, 150, 255),
                ));
                game.draw_tooltip_lines(batch, &lines, mx, my);
            }
            jei::TooltipTarget::BookmarkFluid { fluid_index, id } => {
                let mut lines = if let Some(fi) = fluid_index {
                    let f = &rt.fluids[fi];
                    fluid_tooltip_lines(game, &rt, &f.id, &f.display_name, f.amount, f.mod_name(), &f.components)
                } else {
                    fluid_tooltip_lines(
                        game,
                        &rt,
                        &id,
                        &horizon_client::fluid_tooltip::fluid_name(&id),
                        jei::BUCKET_VOLUME,
                        "",
                        &Value::Null,
                    )
                };
                lines.push((
                    Text::literal("Left: Recipes | Right: Uses | A/Shift: Remove | Drag: Reorder"),
                    rgba(150, 150, 150, 255),
                ));
                game.draw_tooltip_lines(batch, &lines, mx, my);
            }
            jei::TooltipTarget::ViewerSlot(slot) => match slot.ingredient {
                Some(jei::RecipeIngredient::Item { id, count, .. }) => {
                    let stack = match slot.catalog_item_handle {
                        Some(h) => CACHE.with_borrow(|(_, _, stacks)| stacks.get(h).cloned()),
                        None => None,
                    }
                    .unwrap_or_else(|| ItemStack {
                        item: id.as_str().into(),
                        count: count.clamp(1, 99),
                        damage: 0,
                        extra: None,
                    });
                    game.draw_tooltip_lines(batch, &game.stack_tooltip(&stack), mx, my);
                }
                Some(jei::RecipeIngredient::Fluid { id, amount, components }) => {
                    let (name, mod_name) = slot
                        .catalog_fluid_index
                        .and_then(|fi| rt.fluids.get(fi))
                        .map(|f| (f.display_name.clone(), f.mod_name().to_owned()))
                        .unwrap_or_else(|| (horizon_client::fluid_tooltip::fluid_name(&id), String::new()));
                    let lines = fluid_tooltip_lines(game, &rt, &id, &name, amount, &mod_name, &components);
                    game.draw_tooltip_lines(batch, &lines, mx, my);
                }
                None => {}
            },
            jei::TooltipTarget::ViewerTab(tab) => {
                let lines = vec![
                    (Text::literal(tab.title), u32::MAX),
                    (Text::literal(format!("{} recipes", tab.recipe_count)), rgba(170, 170, 170, 255)),
                ];
                game.draw_tooltip_lines(batch, &lines, mx, my);
            }
        }
    }
}
