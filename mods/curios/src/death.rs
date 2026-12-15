//! Player branch of CuriosEventHandler.playerDrops. The attachment copied on
//! respawn must already exclude every destroyed or handed-off stack.
use crate::{access, equipment::Context, lifetime::{change, Failure}, slots::DropRule};
use mod_api::*;

pub type Override = (Box<dyn Fn(&dyn Host, &ItemStack) -> bool>, DropRule);

/// Curios server configuration, DropRulesEvent, ICurio and CurioDropsEvent.
/// Both events use looting level zero in 9.6.1.
pub trait Events {
    /// None follows the world's keep_inventory rule.
    fn keep_curios(&self) -> Option<bool>;
    fn drop_rules(&self, host: &mut dyn ServerHost, wearer: EntityRef,
        source: &HurtSource<'_>, recently_hit: bool) -> Vec<Override>;
    fn item_rule(&self, host: &dyn Host, wearer: EntityRef, slot: Context<'_>,
        stack: &ItemStack, source: &HurtSource<'_>, recently_hit: bool) -> DropRule;
    fn curio_drops(&self, host: &mut dyn ServerHost, wearer: EntityRef,
        source: &HurtSource<'_>, recently_hit: bool, drops: &mut Vec<ItemDrop>) -> Flow;
}

// Mth samples a 65536-entry sine table. Calculate only the two entries used.
fn motion(random: &mut LegacyRandom) -> [f64; 3] {
    let speed = random.next_float() * 0.5;
    let angle = random.next_float() * std::f32::consts::TAU * 10430.378;
    let sample = |index: f32| {
        let i = (index as usize) & 65535;
        (i as f64 * std::f64::consts::TAU / 65536.0).sin() as f32
    };
    [(-sample(angle) * speed) as f64, 0.2_f32 as f64, (sample(angle + 16384.0) * speed) as f64]
}

pub(crate) fn player_drops(h: &mut dyn ServerHost, e: &mut LivingDropsEvent<'_>,
    events: &dyn Events) -> Result<(), Failure> {
    let Some(id) = e.player else { return Ok(()) };
    let player = h.player(id).ok_or(Failure::Unavailable)?.entity();
    if player.id() != e.entity { return Err(Failure::Changed) }
    if access::lookup(h, player).is_none() { return Ok(()) }
    let overrides = events.drop_rules(h, player, e.source, e.recently_hit);
    let level = player.level(h).ok_or(Failure::Unavailable)?;
    let keep = match events.keep_curios() {
        Some(value) => value,
        None => match level.game_rule(h, "minecraft:keep_inventory") {
            Ok(Some(GameRuleValue::Bool(value))) => value,
            _ => return Err(Failure::Unavailable),
        },
    };
    let effect = EnchantmentEffect::new("minecraft:prevent_equipment_drop").unwrap();
    let (mut drops, random) = change(h, player, |inv, _, host, _| {
        let mut drops = Vec::new();
        let mut random = None;
        let mut changed = false;
        for group in &mut inv.groups {
            for layer in 0..2 {
                for (index, cell) in group.cells.iter_mut().enumerate() {
                    let Some(stack) = &cell.stacks[layer] else { continue };
                    let ctx = cell.context(&group.slot.id, index, layer == 1);
                    let mut selected = None;
                    for (test, rule) in &overrides {
                        if test(host, stack) { selected = Some(*rule) }
                    }
                    let mut rule = selected.unwrap_or_else(||
                        events.item_rule(host, player, ctx, stack, e.source, e.recently_hit));
                    if rule == DropRule::Default { rule = group.slot.drop_rule }
                    if rule == DropRule::AlwaysKeep || (rule == DropRule::Default && keep) {
                        continue;
                    }
                    if rule != DropRule::Destroy && !ItemResource::of(stack).has_enchantment_effect(host, effect) {
                        let [x,y,z] = player.position(host).ok_or(Failure::Unavailable)?;
                        let height = player.eye_height(host).ok_or(Failure::Unavailable)?;
                        if random.is_none() { random = level.random(host) }
                        let velocity = motion(random.as_mut().ok_or(Failure::Unavailable)?);
                        drops.push(ItemDrop::new(stack.clone(), [x,y-0.3_f32 as f64+height,z], velocity, 40));
                    }
                    cell.stacks[layer] = None;
                    changed = true;
                }
            }
        }
        Ok(((drops, random), changed))
    })?;
    if let Some(random) = random { level.set_random(h, random); }
    // Cancellation only prevents merging this list. It never cancels vanilla
    // drops or resurrects a stack in the original player's attachment.
    if matches!(events.curio_drops(h, player, e.source, e.recently_hit, &mut drops), Flow::Continue) {
        e.drops.append(&mut drops);
    }
    Ok(())
}
