use super::*;

fn compile(source: &str) -> Vec<StartupBlock> {
    let mut registry = Registry::default();
    registry.collect("startup_scripts:example.js", source, &mut |msg| panic!("{msg}"));
    registry.into_blocks()
}

#[test]
fn ordered_builders_and_associated_items() {
    let rows = compile(r#"
        StartupEvents.registry("item", e => e.create("demo:unrelated"))
        StartupEvents.registry("minecraft:block", e => {
            e.create("plain")
            e.create("demo:rock_slab", "slab").hardness(3).unbreakable().resistance(24)
            e.create("demo:f", "kubejs:fence").unbreakable().hardness(3).tagBoth("fences")
            e.create("demo:w", "wall").noItem()
            e.create("demo:s", "stairs").item(null).texture("side", "demo:block/rock")
        })
    "#);
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].id, "kubejs:plain");
    assert_eq!(rows[0].kind, BlockKind::Basic);
    assert_eq!((rows[0].hardness, rows[0].resistance), (1.5, 3.0));
    assert!(rows[0].item && !rows[0].no_drops);
    assert_eq!(rows[1].base_texture, "demo:block/rock");
    assert_eq!((rows[1].hardness, rows[1].resistance), (-1.0, 24.0));
    assert_eq!((rows[2].hardness, rows[2].resistance), (3.0, f32::MAX));
    assert_eq!(rows[2].item_tags, ["minecraft:fences", "c:fences"]);
    assert_eq!(rows[2].block_tags, rows[2].item_tags);
    assert_eq!(rows[3].block_tags, ["minecraft:walls"]);
    assert!(rows[3..].iter().all(|b| !b.item && b.no_drops && b.item_tags.is_empty()));
    assert_eq!(rows[4].textures["side"], "demo:block/rock");
    assert!(rows[1..].iter().all(|b| b.not_solid));
}

#[test]
fn loops_nested_guards_templates_and_only_called_properties() {
    let rows = compile(r#"
        let entries = [
          {id:"demo:a", hard:0, glass:false, resistance:17, tags:{block:["mineable/axe"]}},
          {id:"demo:b", glass:false, level:0.5},
        ]
        const n = 2
        for (let i = 1; i <= n; i++) {
          entries.push({id:`demo:piece_${i}`, tags:{both:["c:hidden"]}, locked:true})
        }
        StartupEvents.registry("block", (event) => {
          entries.forEach(row => {
            let b = event.create(row.id)
            b.hardness(row.hard !== undefined ? row.hard : 1)
            if (row.level !== undefined) b.lightLevel(row.level)
            if (row.locked) { b.unbreakable() }
            if (row.tags) {
              if (row.tags.block) row.tags.block.forEach(t => b.tagBlock(t))
              if (row.tags.both) row.tags.both.forEach((tag) => b.tagBoth(tag))
            }
            if (row.glass === false && b.noOcclusion) b.noOcclusion()
            if (row.glass === false && b.opaque) b.opaque(false)
            if (b.id == "demo:b") b.defaultTranslucent()
          })
        })
    "#);
    assert_eq!(rows.len(), 4);
    assert_eq!((rows[0].hardness, rows[0].resistance), (0., 3.));
    assert!(!rows[0].opaque && !rows[0].not_solid);
    assert_eq!(rows[0].block_tags, ["minecraft:mineable/axe"]);
    assert!(rows[0].item_tags.is_empty());
    assert_eq!((rows[1].hardness, rows[1].light), (1., 7));
    assert!(rows[1].transparent && !rows[1].suffocating && !rows[1].view_blocking);
    assert_eq!(rows[2].id, "demo:piece_1");
    assert_eq!(rows[3].id, "demo:piece_2");
    for b in &rows[2..] {
        assert_eq!(b.hardness, -1.);
        assert_eq!(b.item_tags, ["c:hidden"]);
        assert_eq!(b.block_tags, b.item_tags);
    }
}

#[test]
fn duplicate_aborts_listener_and_bad_syntax_rolls_back_only_its_file() {
    let mut registry = Registry::default();
    let mut messages = Vec::new();
    let mut report = |msg| messages.push(msg);
    registry.collect("first", "StartupEvents.registry('block', e => e.create('a'))", &mut report);
    for bad in ["e.create('../x')", "e.create('bad', 'unknown')", "e.create('z').unsupported()",
                "e.create('z').noItem().tagItem('foo')", "e.create(dynamic())"] {
        registry.collect("bad", &format!("StartupEvents.registry('block', e => {{ e.create('b'); {bad} }})"), &mut report);
    }
    registry.collect("next", r#"
        const names = ["b", "kubejs:a", "lost"]
        const next = ["c"]
        StartupEvents.registry("block", e => { names.forEach(name => e.create(name)) })
        StartupEvents.registry("block", e => next.forEach(name => e.create(name)))
    "#, &mut report);
    assert_eq!(messages.len(), 6);
    assert!(messages[5].contains("first:1"));
    let rows = registry.into_blocks();
    assert_eq!(rows.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["kubejs:a", "kubejs:b", "kubejs:c"]);
}

#[test]
fn original_block_registry() {
    let Some(root) = std::env::var_os("KJS_PACK_ROOT").map(std::path::PathBuf::from) else { return };
    let source = std::fs::read_to_string(root.join("kubejs/startup_scripts/registry/blocks.js")).unwrap();
    let rows = compile(&source);
    assert_eq!(rows.len(), 40);
    assert!(rows.iter().all(|b| b.item && !b.no_drops));
    assert!(rows[..36].iter().all(|b| b.kind == BlockKind::Basic && b.textures.len() == 7));
    assert_eq!(rows.iter().filter(|b| b.light == 15).count(), 1);
    assert_eq!(rows.iter().filter(|b| b.transparent).count(), 1);
    assert!(rows[27..36].iter().all(|b| b.hardness == -1. && b.item_tags.len() == 1 && b.item_tags == b.block_tags));
    assert_eq!(rows[36..].iter().map(|b| b.kind).collect::<Vec<_>>(),
        [BlockKind::Slab, BlockKind::Fence, BlockKind::Wall, BlockKind::Stairs]);
    assert_eq!(rows[36].hardness, -1.);
    assert_eq!(rows[37].hardness, 3.);
    assert_eq!(rows[38].hardness, 3.);
    assert_eq!(rows[39].textures.len(), 4);
}
