//! Collect once from the selected startup scripts. Publish only through the
//! package reader, after file and native declarations are available.
use crate::{BlockKind, StartupBlock, item_ownership::{Consumer, resolve_namespace_owner},
    recipes::startup_blocks::Registry};
use mod_api::{Block, DataPackFilesEvent, serde_json::json};
use std::{collections::BTreeMap, sync::{OnceLock, RwLock}};

static BLOCKS: OnceLock<Vec<StartupBlock>> = OnceLock::new();
static INSERTED: RwLock<Vec<&'static StartupBlock>> = RwLock::new(Vec::new());

fn compile<'a>(scripts: impl Iterator<Item = (&'a str, &'a str)>,
    mut report: impl FnMut(String)) -> Vec<StartupBlock> {
    let mut registry = Registry::default();
    for (location, source) in scripts {
        registry.collect(location, source, &mut report);
    }
    registry.into_blocks()
}

pub(crate) fn collect<'a>(scripts: impl Iterator<Item = (&'a str, &'a str)>) {
    BLOCKS.get_or_init(|| compile(scripts, |msg| eprintln!("[KubeJS] {msg}")));
}

impl StartupBlock {
    /// Use vanilla state/placement families, without copying their material
    /// defaults. The builder's final values reflect the script's call order.
    pub fn declaration(&self) -> Result<Block, String> {
        let template = match self.kind {
            BlockKind::Basic => "minecraft:honeycomb_block",
            BlockKind::Slab => "minecraft:stone_brick_slab",
            BlockKind::Fence => "minecraft:nether_brick_fence",
            BlockKind::Wall => "minecraft:cobblestone_wall",
            BlockKind::Stairs => "minecraft:stone_brick_stairs",
        };
        // Horizon takes a vanilla block id, not a SoundType name.
        let sound = match self.sound.as_deref().unwrap_or("stone").to_ascii_lowercase().as_str() {
            "stone" => "minecraft:stone",
            "wood" => "minecraft:oak_planks",
            "lodestone" => "minecraft:lodestone",
            "azalea_leaves" => "minecraft:azalea_leaves",
            "metal" => "minecraft:iron_block",
            "glass" => "minecraft:glass",
            "wool" => "minecraft:white_wool",
            "grass" => "minecraft:grass_block",
            "gravel" => "minecraft:gravel",
            "sand" => "minecraft:sand",
            s => return Err(format!("unsupported block sound type {s}")),
        };
        if self.no_valid_spawns || !self.suffocating || !self.view_blocking
            || !self.redstone_conductor || self.transparent {
            return Err("unsupported custom spawn, suffocation, vision, conductor or transparency predicate".into());
        }
        let mut block = Block::new(&self.id, template).with_item(self.item);
        let p = &mut block.properties;
        p.hardness = Some(self.hardness);
        p.explosion_resistance = Some(if self.resistance < 0. {
            self.hardness.max(0.)
        } else { self.resistance });
        p.light = Some(self.light);
        p.requires_tool = Some(self.requires_tool);
        p.sounds = Some(sound.into());
        p.map_color = Some(0);
        p.friction = Some(0.6);
        p.occludes = Some(!self.not_solid);
        Ok(block)
    }
}

fn route<'a>(rows: &'a [StartupBlock], kjs: usize, consumers: &[Consumer<'_>],
    mut insert: impl FnMut(usize, &StartupBlock) -> Result<(), String>,
    mut report: impl FnMut(String)) -> Vec<&'a StartupBlock> {
    let mut accepted = Vec::new();
    for row in rows {
        let (ns, _) = row.id.split_once(':').expect("validated startup block");
        let owner = if ns == "kubejs" { Ok(kjs) }
            else if consumers[kjs].namespaces.iter().any(|name| name == ns) {
                if consumers.iter().enumerate().any(|(i, c)| i != kjs
                    && (c.id == ns || c.namespaces.iter().any(|name| name == ns))) {
                    Err(format!("ambiguous namespace {ns}"))
                } else { Ok(kjs) }
            } else { resolve_namespace_owner(ns, consumers) };
        match owner.and_then(|index| insert(index, row)) {
            Ok(()) => accepted.push(row),
            Err(e) => report(format!("{}:{}: {}: {e}", row.location, row.line, row.id)),
        }
    }
    accepted
}

pub fn route_startup_blocks(kjs: usize, consumers: &[Consumer<'_>],
    insert: impl FnMut(usize, &StartupBlock) -> Result<(), String>) {
    let rows = BLOCKS.get().map(Vec::as_slice).unwrap_or_default();
    let accepted = route(rows, kjs, consumers, insert, |msg| eprintln!("[KubeJS] {msg}"));
    *INSERTED.write().unwrap() = accepted;
}

// DataPackFilesEvent uses tags/<namespace>:<registry>/<path>, not file paths.
fn data(rows: &[&StartupBlock]) -> Vec<(String, Vec<u8>)> {
    let mut tags = BTreeMap::<String, Vec<&str>>::new();
    let mut files = Vec::new();
    for row in rows {
        for (kind, keys) in [("block", &row.block_tags), ("item", &row.item_tags)] {
            if kind == "item" && !row.item { continue; }
            for key in keys {
                let (ns, path) = key.split_once(':').expect("validated startup tag");
                tags.entry(format!("tags/{ns}:{kind}/{path}")).or_default().push(&row.id);
            }
        }
        if row.item && !row.no_drops {
            let (ns, path) = row.id.split_once(':').unwrap();
            let loot = json!({"type":"minecraft:block", "pools":[{
                "rolls":1, "condition":{"type":"minecraft:survives_explosion"},
                "entries":[{"type":"minecraft:item","name":row.id}]
            }]});
            files.push((format!("loot_table/{ns}:blocks/{path}"), loot.to_string().into_bytes()));
        }
    }
    for (key, values) in tags {
        files.push((key, json!({"values": values}).to_string().into_bytes()));
    }
    files
}

pub(crate) fn contribute(event: &mut DataPackFilesEvent<'_>) {
    event.files.extend(data(&INSERTED.read().unwrap()));
}

// ClientAssetPacks.inject0 -> BuilderBase.generateLang -> StringUtilsWrapper.
fn title(path: &str) -> String {
    path.trim_end_matches('_').split('_').enumerate().map(|(i, word)| {
        let mut text = word.to_owned();
        if i == 0 || !matches!(word, "a" | "an" | "the" | "of" | "on" | "in" | "and" | "or" | "but" | "for") {
            if let Some(initial) = text.get_mut(..1) { initial.make_ascii_uppercase(); }
        }
        text
    }).collect::<Vec<_>>().join(" ")
}

pub(crate) fn add_languages(files: &mut Vec<(String, Vec<u8>)>,
    mut base: impl FnMut(&str) -> Option<Vec<u8>>) -> std::io::Result<()> {
    use mod_api::serde_json::{self, Map, Value};
    let mut names = BTreeMap::<String, Map<String, Value>>::new();
    for row in INSERTED.read().unwrap().iter() {
        let (ns, path) = row.id.split_once(':').unwrap();
        let key = format!("block.{ns}.{}", path.replace('/', "."));
        let name = row.display_name.clone().unwrap_or_else(|| title(path));
        names.entry(format!("assets/{ns}/lang/en_us.json")).or_default().insert(key, Value::String(name));
    }
    for (path, mut generated) in names {
        // Installed translations and the existing item-name layer have priority.
        let slot = files.iter_mut().find(|f| f.0 == path);
        let old = match &slot {
            Some(f) => Some(f.1.clone()),
            None => base(&path),
        };
        if let Some(bytes) = old {
            generated.extend(serde_json::from_slice::<Map<String, Value>>(&bytes)?);
        }
        let bytes = serde_json::to_vec(&generated)?;
        if let Some(f) = slot { f.1 = bytes; } else { files.push((path, bytes)); }
    }
    Ok(())
}

#[test]
fn linked_block_item_and_default_loot_are_independent() {
    assert_eq!(title("the_eye_of_the_storm"), "The Eye of the Storm");
    let source = r#"StartupEvents.registry('block', e => {
        e.create('local').tagBoth('demo:group').noItem()
        e.create('demo:quiet').noDrops().tagBoth('demo:group')
        e.create('demo:bright').lightLevel(1).soundType('wood').requiresTool()
        e.create('demo:barrier', 'fence').unbreakable().hardness(3).resistance(80)
    })"#;
    let rows = compile([("a.js", source)].into_iter(), |msg| panic!("{msg}"));
    let consumers = [
        Consumer { id: "kubejs", namespaces: &[], requires_kubejs: false },
        Consumer { id: "owner", namespaces: &["demo".into()], requires_kubejs: true },
    ];
    let mut drafts = Vec::new();
    let accepted = route(&rows, 0, &consumers, |index, row| {
        drafts.push((index, row.declaration()?));
        Ok(())
    }, |msg| panic!("{msg}"));
    assert_eq!(drafts.len(), 4);
    assert_eq!(drafts[0].0, 0);
    assert!(!drafts[0].1.item);
    assert!(drafts[1..].iter().all(|(owner, b)| *owner == 1 && b.item));
    let p = &drafts[2].1.properties;
    assert_eq!((p.light, p.requires_tool, p.sounds.as_deref()), (Some(15), Some(true), Some("minecraft:oak_planks")));
    assert_eq!(drafts[3].1.properties.hardness, Some(3.));
    assert_eq!(drafts[3].1.properties.explosion_resistance, Some(80.));
    let files: BTreeMap<_, _> = data(&accepted).into_iter().collect();
    assert_eq!(files.keys().filter(|k| k.starts_with("loot_table/")).count(), 2);
    assert!(files.contains_key("loot_table/demo:blocks/bright"));
    assert!(files.contains_key("loot_table/demo:blocks/barrier"));
    assert_eq!(files["tags/demo:item/group"], br#"{"values":["demo:quiet"]}"#);
    assert_eq!(files["tags/demo:block/group"], br#"{"values":["kubejs:local","demo:quiet"]}"#);
}

#[cfg(test)]
pub(crate) fn supplied_owner<'a>(scripts: impl Iterator<Item = (&'a str, &'a str)>, owner: std::path::PathBuf) {
    let rows = compile(scripts, |msg| panic!("{msg}"));
    let ns = [std::env::var("KJS_BLOCK_OWNER_NAMESPACE").unwrap()];
    let consumers = [
        Consumer { id: "kubejs", namespaces: &[], requires_kubejs: false },
        Consumer { id: "owner", namespaces: &ns, requires_kubejs: true },
    ];
    let mut conflicts = Vec::new();
    let mut drafts = BTreeMap::new();
    let accepted = route(&rows, 0, &consumers, |index, row| {
        assert_eq!(index, 1);
        let (ns, path) = row.id.split_once(':').unwrap();
        let root = owner.join("data").join(ns).join("horizon");
        if root.join(format!("block/{path}.json")).is_file() {
            return Err("static block".into());
        }
        assert!(!root.join(format!("item/{path}.json")).is_file());
        let block = row.declaration()?;
        assert!(drafts.insert(block.id.clone(), block).is_none());
        Ok(())
    }, |msg| {
        assert!(msg.ends_with(": static block"), "{msg}");
        conflicts.push(msg);
    });
    assert_eq!((rows.len(), conflicts.len(), drafts.len(), accepted.len()), (40, 7, 33, 33));
    assert!(drafts.values().all(|b| b.item));
    assert_eq!(drafts.values().filter(|b| b.template == "minecraft:nether_brick_fence").count(), 1);
    assert_eq!(data(&accepted).iter().filter(|(k, _)| k.starts_with("loot_table/")).count(), 33);
}
