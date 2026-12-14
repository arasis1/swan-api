//! Literal StartupEvents.registry("fluid") registrations, evaluated once before content load.
use super::{Cursor, Error, event::resource_id};
use mod_api::WorldFluid;
use std::collections::HashSet;

#[derive(Debug)]
pub struct Fluid {
    pub id: String,
    pub tint: u32,
    pub still: String,
    pub flowing: String,
    pub world: WorldFluid,
    pub resistance: f32,
    pub light: Option<u8>,
}

fn resource(c: &mut Cursor<'_>, namespace: &str) -> Result<String, Error> {
    let mut value = c.string()?;
    if !value.contains(':') {
        value = format!("{namespace}:{value}");
    }
    if !resource_id(&value) || value.split([':', '/']).any(|s| matches!(s, "" | "." | "..")) {
        return Err(c.error(format!("expected namespaced fluid resource, got {value}")));
    }
    Ok(value)
}

// ColorWrapper wraps nonzero numbers as opaque RGB. LoadedTexture.tint uses
// string ARGB alpha as blend strength and preserves the sprite's own alpha.
fn tint(c: &mut Cursor<'_>) -> Result<u32, Error> {
    c.skip()?;
    if c.remaining().starts_with(['\'', '"']) {
        let s = c.string()?;
        if matches!(s.as_str(), "NONE" | "none" | "" | "-" | "transparent") {
            return Ok(u32::MAX);
        }
        let hex = s.strip_prefix('#').filter(|v| (1..=8).contains(&v.len())
            && v.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| c.error("expected a hexadecimal # color"))?;
        let argb = u32::from_str_radix(hex, 16).map_err(|_| c.error("invalid tint"))?;
        if hex.len() == 6 { return Ok(0xff00_0000 | argb); }
        let alpha = argb >> 24;
        let blend = |shift: u32| 255 - alpha + alpha * ((argb >> shift) & 255) / 255;
        return Ok(0xff00_0000 | (blend(16) << 16) | (blend(8) << 8) | blend(0));
    }
    let rgb = if c.eat("0x")? || c.eat("0X")? {
        let len = c.remaining().bytes().take_while(u8::is_ascii_hexdigit).count();
        let value = u32::from_str_radix(&c.remaining()[..len], 16)
            .map_err(|_| c.error("invalid hexadecimal tint"))?;
        c.pos += len;
        value
    } else {
        let n = c.number()?.parse::<i64>().map_err(|_| c.error("expected integer tint"))?;
        if !(i32::MIN as i64..=u32::MAX as i64).contains(&n) {
            return Err(c.error("tint outside 32-bit range"));
        }
        n as u32
    };
    Ok(if rgb == 0 { u32::MAX } else { 0xff00_0000 | rgb })
}

impl Fluid {
    fn new(c: &mut Cursor<'_>) -> Result<Self, Error> {
        let id = resource(c, "kubejs")?;
        if c.eat(",")? {
            let kind = resource(c, "kubejs")?;
            // BuilderTypeRegistryHandler.namedType falls back to the path.
            // ThinFluidBuilder and ThickFluidBuilder set FluidType properties
            // beyond WorldFluid and FluidModel, even with explicit textures.
            let missing = match kind.split_once(':').unwrap().1 {
                "thin" => "translucent render layer and fallDistanceModifier",
                "thick" => "lava bucket sounds, canSwim, canDrown, density and viscosity",
                _ => return Err(c.error(format!("unknown fluid builder {kind}"))),
            };
            return Err(c.error(format!("unsupported FluidBuilder preset {kind} for {id}: Horizon cannot represent {missing}")));
        }
        let (ns, path) = id.split_once(':').unwrap();
        Ok(Self {
            still: format!("{ns}:block/{path}_still"),
            flowing: format!("{ns}:block/{path}_flow"),
            id, tint: u32::MAX, world: WorldFluid::default(), resistance: 1., light: None,
        })
    }

    fn type_callback(&mut self, c: &mut Cursor<'_>) -> Result<(), Error> {
        let parens = c.eat("(")?;
        let param = c.ident()?;
        if parens { c.expect(")")?; }
        c.expect("=>")?;
        let block = c.eat("{")?;
        loop {
            if block && c.eat("}")? { break; }
            if c.ident()? != param { return Err(c.error("expected FluidTypeBuilder parameter")); }
            self.chain(c, true)?;
            if !block { break; }
            c.eat(";")?;
        }
        Ok(())
    }

    fn chain(&mut self, c: &mut Cursor<'_>, typed: bool) -> Result<(), Error> {
        while c.eat(".")? {
            let call = c.ident()?;
            c.expect("(")?;
            match call.as_str() {
                "tint" => self.tint = tint(c)?,
                "stillTexture" => self.still = resource(c, "minecraft")?,
                "flowingTexture" => self.flowing = resource(c, "minecraft")?,
                "canConvertToSource" if typed => self.world.source_conversion = match c.ident()?.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(c.error("expected boolean canConvertToSource")),
                },
                "lightLevel" if typed => self.light = Some(c.number()?.parse::<u8>().ok()
                    .filter(|n| *n <= 15).ok_or_else(|| c.error("lightLevel requires 0..15"))?),
                "renderType" | "translucent" if !typed || call == "renderType" =>
                    return Err(c.error(format!("{call}: Horizon FluidModel has no render layer selector"))),
                _ if typed => return Err(c.error(format!("unsupported FluidTypeBuilder.{call}"))),
                "type" => self.type_callback(c)?,
                "noBucket" => self.world.bucket = false,
                "noBlock" => return Err(c.error("FluidBuilder.noBlock requires a flowing fluid without a world block, unavailable in Horizon")),
                "tag" => return Err(c.error("FluidBuilder.tag requires a reload tag operation for both source and flowing IDs")),
                "displayName" => return Err(c.error("FluidBuilder.displayName requires language entries for the fluid, block and optional bucket")),
                "tickRate" | "levelDecreasePerBlock" | "slopeFindDistance" => {
                    let field = match call.as_str() {
                        "tickRate" => &mut self.world.tick_delay,
                        "levelDecreasePerBlock" => &mut self.world.drop_off,
                        _ => &mut self.world.slope_find_distance,
                    };
                    *field = c.number()?.parse().map_err(|_| c.error(format!("expected integer {call}")))?;
                }
                "explosionResistance" => self.resistance = c.number()?.parse::<f32>().ok()
                    .filter(|v| v.is_finite() && *v >= 0.)
                    .ok_or_else(|| c.error("expected finite nonnegative explosionResistance"))?,
                _ => return Err(c.error(format!("unsupported FluidBuilder.{call}"))),
            }
            c.expect(")")?;
        }
        Ok(())
    }
}

pub fn compile(source: &str) -> Result<Vec<Fluid>, Error> {
    let mut c = Cursor::new(source.trim_start_matches('\u{feff}'));
    let mut fluids = Vec::new();
    let mut names = HashSet::new();
    c.skip()?;
    while !c.remaining().is_empty() {
        c.expect("StartupEvents")?;
        c.expect(".")?;
        c.expect("registry")?;
        c.expect("(")?;
        if c.string()? != "fluid" { return Err(c.error("expected fluid registry")); }
        c.expect(",")?;
        let parens = c.eat("(")?;
        let event = c.ident()?;
        if parens { c.expect(")")?; }
        c.expect("=>")?;
        c.expect("{")?;
        while !c.eat("}")? {
            if c.ident()? != event { return Err(c.error("expected fluid registry event")); }
            c.expect(".")?;
            c.expect("create")?;
            c.expect("(")?;
            let mut row = Fluid::new(&mut c)?;
            c.expect(")")?;
            let id = &row.id;
            let (ns, path) = id.split_once(':').unwrap();
            if !names.insert(id.clone()) || !names.insert(format!("{ns}:flowing_{path}")) {
                return Err(c.error(format!("duplicate source or flowing ID for {id}")));
            }
            row.chain(&mut c, false)?;
            row.world.check().map_err(|why| c.error(format!("{}: {why}", row.id)))?;
            fluids.push(row);
            c.eat(";")?;
        }
        c.expect(")")?;
        c.eat(";")?;
        c.skip()?;
    }
    Ok(fluids)
}

#[test]
fn literal_fluid_registration_is_atomic() {
    let source = r#"StartupEvents.registry('fluid', e => {
        // e.create('pack:disabled')
        e.create('pack:metal').tint(0x012345).stillTexture('a:rest').flowingTexture('a:flow')
    })"#;
    let rows = compile(source).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tint, 0xff012345);
    assert!(!compile(&source.replace(".tint", ".noBucket().tint")).unwrap()[0].world.bucket);
    assert!(compile(&format!("{source};{source}")).is_err());
}

#[test]
fn defaults_and_overrides_follow_builder_order() {
    let rows = compile(r#"StartupEvents.registry('fluid', e => {
        e.create('oil')
        e.create('a:syrup').slopeFindDistance(2).tickRate(0).tickRate(13)
            .type((t) => {
                t.canConvertToSource(true).lightLevel(7);
                t.stillTexture('block/rest').flowingTexture('a:moving').tint('#abcdef')
            }).levelDecreasePerBlock(2).explosionResistance(3.5).noBucket()
            .type(t => t.lightLevel(15)).tint('#80000000')
    })"#).unwrap();
    let base = &rows[0];
    assert_eq!(base.id, "kubejs:oil");
    assert_eq!(base.still, "kubejs:block/oil_still");
    assert_eq!(base.flowing, "kubejs:block/oil_flow");
    assert_eq!((base.tint, base.resistance), (u32::MAX, 1.));
    assert_eq!((base.world.tick_delay, base.world.slope_find_distance, base.world.drop_off), (5, 4, 1));
    assert!(base.world.bucket && !base.world.source_conversion);
    let syrup = &rows[1];
    assert_eq!((syrup.still.as_str(), syrup.flowing.as_str()), ("minecraft:block/rest", "a:moving"));
    assert_eq!((syrup.light, syrup.resistance, syrup.tint), (Some(15), 3.5, 0xff7f7f7f));
    assert_eq!((syrup.world.tick_delay, syrup.world.slope_find_distance, syrup.world.drop_off), (13, 2, 2));
    assert!(!syrup.world.bucket && syrup.world.source_conversion);
}

#[test]
fn presets_reject_the_whole_event_even_with_explicit_look_and_flow() {
    for (kind, missing) in [("thin", "fallDistanceModifier"), ("thick", "viscosity")] {
        for prefix in ["", "kubejs:", "other:"] {
            let source = format!(r#"StartupEvents.registry('fluid', e => {{
                e.create('a:valid')
                e.create('a:custom', '{prefix}{kind}').tickRate(20).slopeFindDistance(2)
                    .tint(0x3f76e4).stillTexture('a:rest').flowingTexture('a:flow')
            }})"#);
            let err = compile(&source).unwrap_err();
            assert_eq!(err.line, 3);
            assert!(err.message.contains("unsupported FluidBuilder preset"));
            assert!(err.message.contains(missing) && err.message.contains("a:custom"));
        }
    }
}

#[test]
fn invalid_or_unrepresentable_options_reject_the_whole_event() {
    for suffix in [
        "tickRate(0)", "levelDecreasePerBlock(8)", "slopeFindDistance(5)",
        "explosionResistance(-1)", "noBlock()", "renderType('cutout')",
        "type(t=>t.lightLevel(16))", "type(t=>t.noBucket())", "type(t=>t.viscosity(1))",
        "displayName('Bad')", "tag('a:b')", "tint(0x)", "type(t=>other.tint(1))",
    ] {
        let source = format!("StartupEvents.registry('fluid',e=>{{e.create('a');\ne.create('b').{suffix}}})");
        assert_eq!(compile(&source).unwrap_err().line, 2, "{suffix}");
    }
    assert!(compile("StartupEvents.registry('fluid',e=>{e.create('oil');e.create('kubejs:flowing_oil')})").is_err());
}

#[test]
fn numeric_zero_differs_from_explicit_black() {
    let rows = compile("StartupEvents.registry('fluid',e=>{e.create('a').tint(0); e.create('b').tint('#000000')})").unwrap();
    assert_eq!((rows[0].tint, rows[1].tint), (u32::MAX, 0xff000000));
}
