// Keep the pack's extra namespaces with their declaring owner. Never use a
// dependency on KubeJS to take over a different mod's primary namespace.
fn kubejs_fluid_content(
    requests: &[(&std::path::Path, &horizon_mod_package::Manifest, Vec<String>)],
    mut results: Vec<Result<horizon_mod_package::Content, String>>,
) -> Vec<Result<horizon_mod_package::Content, String>> {
    use horizon_mod_package::content::{FluidLook, WorldFluid};
    let Some(kjs) = requests.iter().position(|(_, m, _)| m.id == "kubejs" && m.native.is_some())
        else { return results };
    if results[kjs].is_err() { return results; }
    let mut additions = Vec::new();
    for row in kubejs::startup_fluids() {
        let (ns, _) = row.id.split_once(':').expect("validated KubeJS fluid id");
        let owner = if ns == "kubejs" { Some(kjs) } else {
            requests.iter().position(|(_, m, _)| m.id != ns
                && m.namespaces.iter().any(|n| n == ns)
                && m.dependencies.get("kubejs").is_some_and(|d| !d.details().optional))
        };
        let Some(index) = owner else {
            results[kjs] = Err(format!("kubejs: {} requires an explicit namespace owner depending on kubejs", row.id));
            return results;
        };
        let Ok(content) = &results[index] else { return results };
        let look = FluidLook {
            id: row.id.clone(),
            sprite: Some(row.still.clone()),
            tint: Some(row.tint),
            world: Some(WorldFluid {
                tick_delay: row.world.tick_delay,
                drop_off: row.world.drop_off,
                slope_find_distance: row.world.slope_find_distance,
                source_conversion: row.world.source_conversion,
                bucket: row.world.bucket,
            }),
        };
        let mut bucket = look.world_bucket();
        if let Some(item) = &mut bucket {
            item.max_stack_size = Some(1);
        }
        let mut block = look.world_block().expect("world fluid");
        block.properties.hardness = Some(100.);
        block.properties.explosion_resistance = Some(row.resistance);
        block.properties.light = row.light;
        let flowing = look.flowing_id();
        if content.fluids.iter().any(|f| f.id == look.id || f.id == flowing
            || (f.world.is_some() && f.flowing_id() == look.id))
            || content.blocks.iter().any(|b| b.id == block.id)
            || bucket.as_ref().is_some_and(|bucket|
                content.blocks.iter().any(|b| b.item && b.id == bucket.id)
                || content.items.iter().any(|i| i.id == bucket.id))
        {
            results[index] = Err(format!("kubejs: conflicting world fluid {}", row.id));
            return results;
        }
        additions.push((index, look, block, bucket));
    }
    for (index, look, block, bucket) in additions {
        if let Ok(content) = &mut results[index] {
            content.fluids.push(look);
            content.blocks.push(block);
            content.items.extend(bucket);
        }
    }
    // Native declarations are known, and each package has read its files.
    // Check synthesized buckets too, before asking for any item builder.
    use crate::game::api_values::TryIntoEngine;
    use kubejs::item_ownership::{Consumer, check_declaration};
    let consumers: Vec<_> = requests.iter().map(|(_, m, _)| Consumer {
        id: &m.id,
        namespaces: &m.namespaces,
        requires_kubejs: m.dependencies.get("kubejs").is_some_and(|d| !d.details().optional),
    }).collect();
    // The request includes native items only. Native blocks join later in
    // accept_declared, so consult the very same frozen host snapshot for them.
    let declared = native_declared();
    kubejs::route_startup_blocks(kjs, &consumers, |index, row| {
        let (_, owner, native) = &requests[index];
        let content = results[index].as_mut()
            .map_err(|e| format!("{} content unavailable: {e}", owner.id))?;
        if declared.blocks.iter().any(|b| b.id == row.id) {
            return Err(format!("{}: already declared as native block", owner.id));
        }
        if content.blocks.iter().any(|b| b.id == row.id) {
            let kind = if content.fluids.iter().any(|f| f.id == row.id && f.world.is_some()) {
                "world fluid block"
            } else { "static block" };
            return Err(format!("{}: already declared as {kind}", owner.id));
        }
        if row.item {
            check_declaration(&row.id, native,
                content.items.iter().map(|i| i.id.as_str()), std::iter::empty(),
                content.fluids.iter().map(|f| f.bucket_id()),
            ).map_err(|e| format!("{}: block item {e}", owner.id))?;
        }
        let block = row.declaration()?.try_into_engine(&())?;
        content.declare(&[block], &[])
    });
    kubejs::route_startup_items(&requests[kjs].1.namespaces, &consumers, |index, row| {
        let (_, owner, native) = &requests[index];
        let content = results[index].as_mut()
            .map_err(|e| format!("{} content unavailable: {e}", owner.id))?;
        if declared.blocks.iter().any(|b| b.item && b.id == row.id) {
            return Err(format!("{}: already declared as native block item", owner.id));
        }
        check_declaration(&row.id, native,
            content.items.iter().map(|i| i.id.as_str()),
            content.blocks.iter().map(|b| (b.id.as_str(), b.item)),
            content.fluids.iter().map(|f| f.bucket_id()),
        ).map_err(|e| format!("{}: {e}", owner.id))?;
        let item = row.declaration()?.try_into_engine(&())?;
        content.declare(&[], &[item])
    });
    results
}
