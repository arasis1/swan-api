//! CuriosJSCapabilityBuilder attachment parser and runtime capability behavior.
use crate::{events::{self, Condition, Event}, native::{literal, tokens}};
use curios::{extensions::CurioBehavior, equipment::Context, slots::{DropRule, validation::SlotResult}};
use mod_api::{EntityRef, Host, HurtSource, ItemStack, ServerHost, Text};
use std::{collections::HashMap, sync::{Arc, Mutex, OnceLock, RwLock}};

#[derive(Default, Debug)]
pub struct Capability {
    id: String,
    equip: Option<Condition>,
    unequip: Option<Condition>,
    use_item: Option<Condition>,
    drop: Option<Condition>,
    messages: HashMap<String, String>,
}

impl Capability {
    fn drop_for(&self, event: &Event<'_>) -> DropRule {
        match &self.drop {
            None => DropRule::Default,
            Some(p) if p.matches(event) => DropRule::AlwaysDrop,
            Some(_) => DropRule::AlwaysKeep,
        }
    }

    fn send(&self, host: &mut dyn ServerHost, entity: EntityRef, method: &str) {
        if let Some(key) = self.messages.get(method)
            && let Some(player) = host.players().server_players().into_iter().find(|p| p.entity() == entity)
            && let Err(e) = player.action_bar(host, Text::translate(key.clone(), vec![])) {
            eprintln!("[kubejs_curios] {method}: {e:?}");
        }
    }
}

impl CurioBehavior for Capability {
    fn matches(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        stack.item().id(host).to_string() == self.id
    }

    fn can_equip(&self, host: &dyn Host, target: &SlotResult<'_, EntityRef, ItemStack>) -> bool {
        self.equip.as_ref().is_none_or(|p| p.matches(&Event::target(host, target)))
    }

    fn can_unequip(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) -> bool {
        self.unequip.as_ref().is_none_or(|p| p.matches(&Event::equipped(host, wearer, ctx, Some(stack), None, false)))
    }

    fn can_equip_from_use(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) -> bool {
        // CapabilityCurios$1 explicitly returns true when the callback is absent.
        self.use_item.as_ref().is_none_or(|p| p.matches(&Event::equipped(host, wearer, ctx, Some(stack), None, false)))
    }

    fn drop_rule(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack,
        source: &HurtSource<'_>, hit: bool) -> DropRule {
        self.drop_for(&Event::equipped(host, wearer, ctx, Some(stack), Some(source.damage_type), hit))
    }

    fn on_equip(&self, h: &mut dyn ServerHost, e: EntityRef, _: Context<'_>, _: Option<&ItemStack>, _: &ItemStack) {
        self.send(h, e, "onEquip");
    }

    fn on_unequip(&self, h: &mut dyn ServerHost, e: EntityRef, _: Context<'_>, _: &ItemStack, _: Option<&ItemStack>) {
        self.send(h, e, "onUnequip");
    }

    fn on_equip_from_use(&self, h: &mut dyn ServerHost, e: EntityRef, _: Context<'_>, _: &mut ItemStack) {
        self.send(h, e, "onEquipFromUse");
    }

    fn curio_tick(&self, h: &mut dyn ServerHost, e: EntityRef, _: Context<'_>, _: &mut ItemStack) {
        self.send(h, e, "curioTick");
    }
}

// CuriosImplMixinHooks.registerCurio replaces by item. Horizon appends
// behaviors, so keep one registered handle and swap its entire callback set.
struct Attached {
    id: String,
    active: RwLock<Arc<Capability>>,
}

impl Attached {
    fn new(capability: Capability) -> Self {
        Self {
            id: capability.id.clone(),
            active: RwLock::new(Arc::new(capability)),
        }
    }

    fn current(&self) -> Arc<Capability> {
        Arc::clone(&self.active.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn replace(&self, capability: Capability) {
        *self.active.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(capability);
    }
}

impl CurioBehavior for Attached {
    fn matches(&self, host: &dyn Host, stack: &ItemStack) -> bool {
        stack.item().id(host).to_string() == self.id
    }

    fn can_equip(&self, host: &dyn Host, target: &SlotResult<'_, EntityRef, ItemStack>) -> bool {
        self.current().can_equip(host, target)
    }

    fn can_unequip(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) -> bool {
        self.current().can_unequip(host, wearer, ctx, stack)
    }

    fn can_equip_from_use(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) -> bool {
        self.current().can_equip_from_use(host, wearer, ctx, stack)
    }

    fn drop_rule(&self, host: &dyn Host, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack,
        source: &HurtSource<'_>, hit: bool) -> DropRule {
        self.current().drop_rule(host, wearer, ctx, stack, source, hit)
    }

    fn on_equip(&self, h: &mut dyn ServerHost, e: EntityRef, ctx: Context<'_>, old: Option<&ItemStack>, new: &ItemStack) {
        self.current().on_equip(h, e, ctx, old, new);
    }

    fn on_unequip(&self, h: &mut dyn ServerHost, e: EntityRef, ctx: Context<'_>, old: &ItemStack, new: Option<&ItemStack>) {
        self.current().on_unequip(h, e, ctx, old, new);
    }

    fn on_equip_from_use(&self, h: &mut dyn ServerHost, e: EntityRef, ctx: Context<'_>, stack: &mut ItemStack) {
        self.current().on_equip_from_use(h, e, ctx, stack);
    }

    fn curio_tick(&self, h: &mut dyn ServerHost, e: EntityRef, ctx: Context<'_>, stack: &mut ItemStack) {
        self.current().curio_tick(h, e, ctx, stack);
    }
}

#[derive(Default)]
struct Registry {
    items: Mutex<HashMap<String, Arc<Attached>>>,
}

impl Registry {
    fn publish(&self, capability: Capability, register: impl FnOnce(Arc<Attached>)) -> Arc<Attached> {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = items.get(&capability.id) {
            existing.replace(capability);
            return Arc::clone(existing);
        }
        let id = capability.id.clone();
        let attached = Arc::new(Attached::new(capability));
        items.insert(id, Arc::clone(&attached));
        drop(items);
        register(Arc::clone(&attached));
        attached
    }
}

static REGISTRY: OnceLock<Registry> = OnceLock::new();

pub(super) fn publish(capability: Capability) {
    REGISTRY.get_or_init(Registry::default).publish(capability, |behavior| {
        curios::extensions::register_curio_behavior(behavior);
    });
}

fn builder<'a>(id: String, mut words: &'a [&'a str]) -> Result<Capability, String> {
    let mut cap = Capability { id, ..Default::default() };
    while !words.is_empty() {
        let [".", method, "(", "(", ctx, ",", rest @ ..] = words else {
            return Err("expected Curios capability callback".into());
        };
        let (source, stack, hit, body) = match (*method, rest) {
            ("canDrop", [source, ",", hit, ",", stack, ")", "=>", body @ ..])
                if source != ctx && source != hit && source != stack && hit != ctx && hit != stack =>
                (Some(*source), *stack, Some(*hit), body),
            ("onEquip" | "onUnequip", [_, ",", stack, ")", "=>", body @ ..]) => (None, *stack, None, body),
            ("canEquip" | "canUnequip" | "canEquipFromUse" | "onEquipFromUse" | "curioTick",
                [stack, ")", "=>", body @ ..]) => (None, *stack, None, body),
            _ => return Err(format!("unsupported capability callback {method}")),
        };
        if matches!(*method, "onEquip" | "onUnequip" | "onEquipFromUse" | "curioTick") {
            let [arg, ".", "entity", ".", "sendSystemMessage", "(", "Text", ".", "translate",
                "(", key, ")", ",", "true", ")", ")", tail @ ..] = body else {
                return Err(format!("unsupported {method} action"));
            };
            if arg != ctx { return Err("unbound slot context".into()); }
            cap.messages.insert(method.to_string(), literal(key)?);
            words = tail;
            continue;
        }
        if stack == *ctx { return Err(format!("duplicate {method} parameter")); }
        let (predicate, tail) = events::predicate(body, ctx, stack, source, hit)
            .map_err(|e| format!("{method}: {e}"))?;
        match *method {
            "canEquip" => cap.equip = Some(predicate),
            "canUnequip" => cap.unequip = Some(predicate),
            "canEquipFromUse" => cap.use_item = Some(predicate),
            "canDrop" => cap.drop = Some(predicate),
            _ => unreachable!(),
        }
        words = tail;
    }
    Ok(cap)
}

pub(super) fn attachment(item_id: &str, argument: &str) -> Result<Capability, String> {
    let words = tokens(argument);
    let ["CuriosJSCapabilityBuilder", ".", "create", "(", ")", chain @ ..] = words.as_slice() else {
        return Err("expected CuriosJSCapabilityBuilder.create()".into());
    };
    builder(item_id.to_owned(), chain)
}

#[test]
fn attached_predicates() {
    let arg = "CuriosJSCapabilityBuilder.create()
        .canEquip((slot, stack) => slot.identifier === 'ring')
        .canDrop((slot, source, hit, stack) => hit)
        .onEquip((slot, old, item) => slot.entity.sendSystemMessage(Text.translate('test.worn'), true))
        .canEquipFromUse((s, item) => false)";
    let c = attachment("test:band", arg).unwrap();
    assert_eq!(c.id, "test:band");
    let ring = Context { id: "ring", index: 1, cosmetic: false, visible: true, active: true };
    let other = Context { id: "necklace", ..ring };
    assert!(c.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(!c.equip.as_ref().unwrap().matches(&Event::slot(other, None, false)));
    assert!(!c.use_item.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert_eq!(c.messages["onEquip"], "test.worn");
    assert_eq!(c.drop_for(&Event::slot(ring, None, true)), DropRule::AlwaysDrop);
    assert_eq!(c.drop_for(&Event::slot(ring, None, false)), DropRule::AlwaysKeep);
    assert_eq!(Capability::default().drop_for(&Event::slot(ring, None, true)), DropRule::Default);
    assert!(attachment("test:band", &arg.replace("canDrop", "unknown")).is_err());
}

#[test]
fn bound_slot_conditions() {
    let arg = "CuriosJSCapabilityBuilder.create()
        .canEquip((s, item) => s.identifier() === 'ring' && (s.index === 1 || s.cosmetic()))
        .canUnequip((ctx, current) => !ctx.cosmetic && ctx.visible())
        .canEquipFromUse((slot, held) => slot.visible || slot.entity().isPlayer() && held.id === 'test:band')
        .canDrop((at, cause, struck, worn) => struck && !at.cosmetic || at.index() !== 1)";
    let c = attachment("test:band", arg).unwrap();
    let ring = Context { id: "ring", index: 1, cosmetic: false, visible: true, active: true };
    let cosmetic = Context { cosmetic: true, ..ring };
    let second = Context { index: 2, ..ring };
    let equip = c.equip.as_ref().unwrap();
    assert!(equip.matches(&Event::slot(ring, None, false)));
    assert!(!equip.matches(&Event::slot(second, None, false)));
    assert!(!equip.matches(&Event::slot(Context { id: "head", ..cosmetic }, None, false)));
    assert!(equip.matches(&Event::slot(Context { index: 2, ..cosmetic }, None, false)));
    let remove = c.unequip.as_ref().unwrap();
    assert!(remove.matches(&Event::slot(ring, None, false)));
    assert!(!remove.matches(&Event::slot(cosmetic, None, false)));
    assert!(!remove.matches(&Event::slot(Context { visible: false, ..ring }, None, false)));
    assert!(c.use_item.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert_eq!(c.drop_for(&Event::slot(ring, None, true)), DropRule::AlwaysDrop);
    assert_eq!(c.drop_for(&Event::slot(cosmetic, None, true)), DropRule::AlwaysKeep);
    assert_eq!(c.drop_for(&Event::slot(second, None, false)), DropRule::AlwaysDrop);
    for invalid in [
        "cause.id === 'test:band'",
        "cause.damageType === 'minecraft:lava'",
        "cause.getMsgId() === 'lava'",
        "cause.typeHolder.getRegisteredName() === 'minecraft:lava'",
        "cause.typeHolder().getRegisteredName === 'minecraft:lava'",
        "!cause.typeHolder().getRegisteredName() === 'minecraft:lava'",
        "at.recentlyHit",
        "other.visible",
        "at.result == null",
        "true &&",
    ] {
        assert!(attachment("test:band", &arg.replace("struck && !at.cosmetic", invalid)).is_err(), "{invalid}");
    }
    assert!(attachment("test:band", &arg.replace("held.id", "item.id")).is_err());
    assert!(attachment("test:band", &arg.replace("cause, struck", "struck, struck")).is_err());
    assert!(attachment("test:band", &arg.replace("!ctx.cosmetic", "cause.typeHolder().getRegisteredName() === 'minecraft:lava'")).is_err());
}

#[test]
fn drop_source_conditions() {
    let arg = "CuriosJSCapabilityBuilder.create()
        .canDrop((at, cause, struck, worn) =>
            cause.typeHolder().getRegisteredName() === 'minecraft:lava' && at.identifier === 'ring' && struck
            || cause.typeHolder().getRegisteredName() !== 'minecraft:in_fire' && at.cosmetic)";
    let c = attachment("test:band", arg).unwrap();
    let ring = Context { id: "ring", index: 0, cosmetic: false, visible: true, active: true };
    let head = Context { id: "head", ..ring };
    let cosmetic = Context { cosmetic: true, ..ring };
    assert_eq!(c.drop_for(&Event::slot(ring, Some("minecraft:lava"), true)), DropRule::AlwaysDrop);
    assert_eq!(c.drop_for(&Event::slot(ring, Some("minecraft:fall"), true)), DropRule::AlwaysKeep);
    assert_eq!(c.drop_for(&Event::slot(ring, None, true)), DropRule::AlwaysKeep);
    assert_eq!(c.drop_for(&Event::slot(ring, Some("minecraft:lava"), false)), DropRule::AlwaysKeep);
    assert_eq!(c.drop_for(&Event::slot(head, Some("minecraft:lava"), true)), DropRule::AlwaysKeep);
    assert_eq!(c.drop_for(&Event::slot(cosmetic, Some("minecraft:fall"), false)), DropRule::AlwaysDrop);
    assert_eq!(c.drop_for(&Event::slot(cosmetic, Some("minecraft:in_fire"), false)), DropRule::AlwaysKeep);
}

#[test]
fn independent_item_ids_and_empty_create_chain() {
    let empty = attachment("test:empty_ring", "CuriosJSCapabilityBuilder.create()").unwrap();
    assert_eq!(empty.id, "test:empty_ring");
    assert!(empty.equip.is_none());
    assert!(empty.unequip.is_none());
    assert!(empty.use_item.is_none());
    assert!(empty.drop.is_none());
    assert!(empty.messages.is_empty());
    let ring = Context { id: "ring", index: 0, cosmetic: false, visible: true, active: true };
    assert_eq!(empty.drop_for(&Event::slot(ring, None, true)), DropRule::Default);

    let chain = "CuriosJSCapabilityBuilder.create().canEquip((s, item) => s.identifier === 'ring')";
    let first = attachment("mod_a:band", chain).unwrap();
    let second = attachment("mod_b:charm", chain).unwrap();
    assert_eq!(first.id, "mod_a:band");
    assert_eq!(second.id, "mod_b:charm");
    assert!(first.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(second.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
}

#[test]
fn rejects_malformed_and_trailing_arguments() {
    for invalid in [
        "",
        "   ",
        "CuriosJSCapabilityBuilder.create",
        "CuriosJSCapabilityBuilder.create(1)",
        "OtherBuilder.create()",
        "CuriosJSCapabilityBuilder.create().",
        "CuriosJSCapabilityBuilder.create();",
        "CuriosJSCapabilityBuilder.create())",
        "CuriosJSCapabilityBuilder.create(), extra",
        "CuriosJSCapabilityBuilder.create(), CuriosJSCapabilityBuilder.create()",
        "CuriosJSCapabilityBuilder.create() CuriosJSCapabilityBuilder.create()",
        "CuriosJSCapabilityBuilder.create().canEquip((slot, stack) => true",
        "CuriosJSCapabilityBuilder.create().canEquip((slot, stack) => true);",
        "CuriosJSCapabilityBuilder.create().canEquip((slot, stack) => true), extra",
        "CuriosJSCapabilityBuilder.create().canEquip((slot, stack) => true, extra)",
        "CuriosJSCapabilityBuilder.create().canEquip((slot, stack) => true) extra",
        "CuriosJSCapabilityBuilder.create().unsupported((slot, stack) => true)",
        "ItemEvents.modification(e => { e.modify('test:band', i => { i.attachCuriosCapability(CuriosJSCapabilityBuilder.create()); }); })",
    ] {
        assert!(attachment("test:band", invalid).is_err(), "{invalid}");
    }
}

#[test]
fn prepared_action_registers_only_on_publication() {
    let id = "kubejs:startup_test";
    let build = crate::prepare_attachment(id,
        "CuriosJSCapabilityBuilder.create().canEquip((slot, item) => false)").unwrap();
    let modify = crate::prepare_attachment(id, "CuriosJSCapabilityBuilder.create()").unwrap();
    let registered = || REGISTRY.get()?.items.lock().unwrap().get(id).cloned();
    assert!(registered().is_none());
    build();
    let handle = registered().unwrap();
    assert!(handle.current().equip.is_some());
    modify();
    assert!(Arc::ptr_eq(&handle, &registered().unwrap()));
    assert!(handle.current().equip.is_none());
}

#[test]
fn later_attachment_replaces_same_item_behavior() {
    let registry = Registry::default();
    let mut published = Vec::new();
    let ring = Context { id: "ring", index: 0, cosmetic: false, visible: true, active: true };
    let necklace = Context { id: "necklace", ..ring };

    let from_builder = attachment(
        "test:band",
        "CuriosJSCapabilityBuilder.create()
            .canEquip((slot, stack) => slot.identifier === 'ring')
            .canDrop((slot, source, hit, stack) => hit)
            .onEquip((slot, old, item) => slot.entity.sendSystemMessage(Text.translate('test.builder'), true))
            .canEquipFromUse((slot, stack) => false)",
    ).unwrap();
    let first = registry.publish(from_builder, |behavior| published.push(behavior));
    assert_eq!(published.len(), 1);
    assert!(Arc::ptr_eq(&first, &published[0]));
    let active = published[0].current();
    assert!(active.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(!active.equip.as_ref().unwrap().matches(&Event::slot(necklace, None, false)));
    assert!(!active.use_item.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert_eq!(active.drop_for(&Event::slot(ring, None, true)), DropRule::AlwaysDrop);
    assert_eq!(active.messages.get("onEquip").map(String::as_str), Some("test.builder"));

    let from_modification = attachment(
        "test:band",
        "CuriosJSCapabilityBuilder.create()
            .canEquip((slot, stack) => slot.identifier === 'necklace')
            .canUnequip((slot, stack) => false)",
    ).unwrap();
    let second = registry.publish(from_modification, |behavior| published.push(behavior));
    assert_eq!(published.len(), 1);
    assert!(Arc::ptr_eq(&first, &second));
    let active = published[0].current();
    assert!(!active.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(active.equip.as_ref().unwrap().matches(&Event::slot(necklace, None, false)));
    assert!(!active.unequip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(active.use_item.is_none());
    assert_eq!(active.drop_for(&Event::slot(ring, None, true)), DropRule::Default);
    assert!(active.messages.is_empty());

    let cleared = attachment("test:band", "CuriosJSCapabilityBuilder.create()").unwrap();
    let third = registry.publish(cleared, |behavior| published.push(behavior));
    assert_eq!(published.len(), 1);
    assert!(Arc::ptr_eq(&first, &third));
    let active = published[0].current();
    assert!(active.equip.is_none());
    assert!(active.unequip.is_none());
    assert!(active.use_item.is_none());
    assert!(active.drop.is_none());
    assert!(active.messages.is_empty());
}

#[test]
fn replacement_is_isolated_per_item() {
    let registry = Registry::default();
    let mut published = Vec::new();
    let ring = Context { id: "ring", index: 0, cosmetic: false, visible: true, active: true };
    let charm = Context { id: "charm", ..ring };

    let band = attachment(
        "mod_a:band",
        "CuriosJSCapabilityBuilder.create().canEquip((s, item) => s.identifier === 'ring')",
    ).unwrap();
    let trinket = attachment(
        "mod_b:charm",
        "CuriosJSCapabilityBuilder.create()
            .canEquip((s, item) => s.identifier === 'charm')
            .canDrop((s, src, hit, item) => false)",
    ).unwrap();

    let band_handle = registry.publish(band, |behavior| published.push(behavior));
    let charm_handle = registry.publish(trinket, |behavior| published.push(behavior));
    assert_eq!(published.len(), 2);
    assert_eq!(band_handle.id, "mod_a:band");
    assert_eq!(charm_handle.id, "mod_b:charm");

    let replacement = attachment(
        "mod_a:band",
        "CuriosJSCapabilityBuilder.create().canEquip((s, item) => s.identifier === 'charm')",
    ).unwrap();
    let updated_band = registry.publish(replacement, |behavior| published.push(behavior));
    assert_eq!(published.len(), 2);
    assert!(Arc::ptr_eq(&band_handle, &updated_band));
    assert!(!Arc::ptr_eq(&band_handle, &charm_handle));

    let band_active = published[0].current();
    assert!(!band_active.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert!(band_active.equip.as_ref().unwrap().matches(&Event::slot(charm, None, false)));

    let charm_active = published[1].current();
    assert!(charm_active.equip.as_ref().unwrap().matches(&Event::slot(charm, None, false)));
    assert!(!charm_active.equip.as_ref().unwrap().matches(&Event::slot(ring, None, false)));
    assert_eq!(charm_active.drop_for(&Event::slot(charm, None, true)), DropRule::AlwaysKeep);
}
