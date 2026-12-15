use super::{Cursor, Element, Error, resource_id};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind { Basic, Slab, Fence, Wall, Stairs }

/// The item is the block's own BlockItem. Never create a second StartupItem.
#[derive(Debug)]
pub struct StartupBlock {
    pub id: String,
    pub location: String,
    pub line: usize,
    pub kind: BlockKind,
    pub item: bool,
    pub no_drops: bool,
    pub display_name: Option<String>,
    pub hardness: f32,
    pub resistance: f32,
    pub light: u8,
    pub requires_tool: bool,
    pub sound: Option<String>,
    pub render_type: String,
    pub opaque: bool,
    pub not_solid: bool,
    pub no_valid_spawns: bool,
    pub suffocating: bool,
    pub view_blocking: bool,
    pub redstone_conductor: bool,
    pub transparent: bool,
    pub base_texture: String,
    pub textures: BTreeMap<String, String>,
    pub block_tags: Vec<String>,
    pub item_tags: Vec<String>,
}

fn resource(c: &Cursor<'_>, raw: &str, default: &str) -> Result<String, Error> {
    let id = if raw.contains(':') { raw.to_owned() } else { format!("{default}:{raw}") };
    if !resource_id(&id) || id.split([':', '/']).any(|s| matches!(s, "" | "." | "..")) {
        return Err(c.error(format!("invalid resource ID {id}")));
    }
    Ok(id)
}

fn number(c: &Cursor<'_>, arg: &Element) -> Result<f32, Error> {
    match arg {
        Element::Integer(n) => Some(*n as f32),
        Element::Decimal(s) => s.parse::<f32>().ok(),
        _ => None,
    }.filter(|n| n.is_finite()).ok_or_else(|| c.error("expected finite block property"))
}

impl StartupBlock {
    pub(super) fn new(c: &Cursor<'_>, location: &str, line: usize, raw: &str, ty: Option<&str>) -> Result<Self, Error> {
        let id = resource(c, raw, "kubejs")?;
        let (kind, suffix, tags): (_, _, &[&str]) = match ty.map(|s| s.strip_prefix("kubejs:").unwrap_or(s)) {
            None => (BlockKind::Basic, "", &[]),
            Some("slab") => (BlockKind::Slab, "_slab", &["minecraft:slabs"]),
            Some("stairs") => (BlockKind::Stairs, "_stairs", &["minecraft:stairs"]),
            Some("wall") => (BlockKind::Wall, "_wall", &["minecraft:walls"]),
            Some("fence") => (BlockKind::Fence, "_fence", &["minecraft:fences", "c:fences"]),
            Some(other) => return Err(c.error(format!("unsupported block type {other}"))),
        };
        let (ns, path) = id.split_once(':').unwrap();
        let base_texture = path.strip_suffix(suffix)
            .map_or_else(|| "kubejs:block/unknown".into(), |p| format!("{ns}:block/{p}"));
        let block_tags: Vec<_> = tags.iter().map(|s| s.to_string()).collect();
        Ok(Self {
            id, location: location.into(), line, kind, item: true, no_drops: false,
            display_name: None, hardness: 1.5, resistance: 3., light: 0, requires_tool: false,
            sound: None, render_type: "solid".into(), opaque: true, not_solid: kind != BlockKind::Basic,
            no_valid_spawns: false, suffocating: true, view_blocking: true,
            redstone_conductor: true, transparent: false, base_texture, textures: BTreeMap::new(),
            item_tags: block_tags.clone(), block_tags,
        })
    }

    pub(super) fn apply(&mut self, c: &Cursor<'_>, method: &str, args: &[Element]) -> Result<(), Error> {
        use Element::{Bool, Null, Text};
        match (method, args) {
            ("noItem", []) | ("item", [Null]) => {
                self.item = false;
                self.item_tags.clear();
                self.no_drops = true;
            }
            ("noDrops", []) => self.no_drops = true,
            ("displayName", [Text(s)]) => self.display_name = Some(s.clone()),
            ("hardness", [arg]) => self.hardness = number(c, arg)?,
            ("resistance", [arg]) => self.resistance = number(c, arg)?,
            ("unbreakable", []) => {
                self.hardness = -1.;
                self.resistance = f32::MAX;
            }
            ("lightLevel", [arg]) => {
                let light = number(c, arg)?;
                if !(0.0..=1.0).contains(&light) { return Err(c.error("unsupported block light level")); }
                self.light = (light * 15.) as u8;
            }
            ("requiresTool", []) => self.requires_tool = true,
            ("requiresTool", [Bool(b)]) => self.requires_tool = *b,
            ("soundType", [Text(s)]) => self.sound = Some(s.clone()),
            ("opaque", [Bool(b)]) => self.opaque = *b,
            ("notSolid", []) => self.not_solid = true,
            ("noValidSpawns", [Bool(b)]) => self.no_valid_spawns = *b,
            ("suffocating", [Bool(b)]) => self.suffocating = *b,
            ("viewBlocking", [Bool(b)]) => self.view_blocking = *b,
            ("redstoneConductor", [Bool(b)]) => self.redstone_conductor = *b,
            ("transparent", [Bool(b)]) => self.transparent = *b,
            ("renderType", [Text(s)]) => {
                let ty = s.to_ascii_lowercase();
                if !matches!(ty.as_str(), "solid" | "cutout" | "cutout_mipped" | "translucent") {
                    return Err(c.error(format!("unknown block render type {s}")));
                }
                self.render_type = ty;
            }
            ("defaultCutout" | "defaultTranslucent", []) => {
                self.render_type = if method == "defaultCutout" { "cutout" } else { "translucent" }.into();
                self.not_solid = true;
                self.no_valid_spawns = true;
                self.suffocating = false;
                self.view_blocking = false;
                self.redstone_conductor = false;
                self.transparent = true;
            }
            ("texture", [Text(path)]) => self.base_texture = resource(c, path, "minecraft")?,
            ("texture", [Text(face), Text(path)]) => {
                self.textures.insert(face.clone(), resource(c, path, "minecraft")?);
            }
            ("tag" | "tagBoth" | "tagBlock" | "tagItem", [Text(raw)]) => {
                let tag = resource(c, raw, "minecraft")?;
                if method != "tagItem" && !self.block_tags.contains(&tag) {
                    self.block_tags.push(tag.clone());
                }
                if method != "tagBlock" {
                    if !self.item { return Err(c.error("block has no item to tag")); }
                    if !self.item_tags.contains(&tag) { self.item_tags.push(tag); }
                }
            }
            _ => return Err(c.error(format!("unsupported block builder call {}.{method}", self.id))),
        }
        Ok(())
    }
}
