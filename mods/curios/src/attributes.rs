//! Curios 9.6.1 `curios:attribute_modifiers` component, attribute modifier sync,
//! and active equipment tick dispatch.
use crate::{
    equipment::{Context, Inventory, Tick},
    extensions,
    lifetime::{self, Failure},
};
use mod_api::{
    AttributeModifier, AttributeOperation, Components, EntityRef, Host, Identifier, ItemStack,
    LivingRef, ModifierLifetime, ServerHost, Tag,
};

pub const COMPONENT: &str = "curios:attribute_modifiers";

#[derive(Clone, Debug, PartialEq)]
pub struct CurioModifierEntry {
    pub id: String,
    pub attribute: String,
    pub amount: f64,
    pub operation: AttributeOperation,
    pub slot: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CurioAttributeModifiers {
    pub show_in_tooltip: bool,
    pub modifiers: Vec<CurioModifierEntry>,
}

fn tag_number(tag: &Tag) -> Option<f64> {
    match tag {
        Tag::Double(bits) => Some(f64::from_bits(*bits)),
        Tag::Float(bits) => Some(f64::from(f32::from_bits(*bits))),
        Tag::Int(n) => Some(f64::from(*n)),
        Tag::Long(n) => Some(*n as f64),
        Tag::Short(n) => Some(f64::from(*n)),
        Tag::Byte(n) => Some(f64::from(*n)),
        _ => None,
    }
}

fn tag_string(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

pub fn decode_component(tag: &Tag) -> Option<CurioAttributeModifiers> {
    let Tag::Compound(root) = tag else {
        return None;
    };
    let show_in_tooltip = match root.get(&"show_in_tooltip".into()) {
        Some(Tag::Byte(b)) => *b != 0,
        _ => true,
    };
    let mut modifiers = Vec::new();
    if let Some(Tag::List(entries)) = root.get(&"modifiers".into()) {
        for entry in entries {
            let Tag::Compound(c) = entry else {
                continue;
            };
            let Some(id) = c.get(&"id".into()).and_then(tag_string) else {
                continue;
            };
            let Some(attribute) = c.get(&"type".into()).and_then(tag_string) else {
                continue;
            };
            let Some(amount) = c.get(&"amount".into()).and_then(tag_number) else {
                continue;
            };
            if !amount.is_finite() {
                continue;
            }
            let op_raw = c
                .get(&"operation".into())
                .and_then(tag_string)
                .unwrap_or_else(|| "add_value".into());
            let operation = match op_raw.as_str() {
                "add_value" => AttributeOperation::AddValue,
                "add_multiplied_base" => AttributeOperation::AddMultipliedBase,
                "add_multiplied_total" => AttributeOperation::AddMultipliedTotal,
                _ => continue,
            };
            let slot = c.get(&"slot".into()).and_then(tag_string);
            modifiers.push(CurioModifierEntry {
                id,
                attribute,
                amount,
                operation,
                slot,
            });
        }
    }
    Some(CurioAttributeModifiers {
        show_in_tooltip,
        modifiers,
    })
}

pub fn read_modifiers(host: &dyn Host, stack: &ItemStack) -> Option<CurioAttributeModifiers> {
    if let Some(patch) = stack.components().map(Components::as_nbt) {
        if patch.contains_key(&"!curios:attribute_modifiers".into()) {
            return None;
        }
        if let Some(tag) = patch.get(&COMPONENT.into()) {
            return decode_component(tag);
        }
    }
    let default = host.item_default_component(stack.item(), COMPONENT)?;
    decode_component(&default)
}

pub fn scoped_modifier_id(raw_id: &str, slot_id: &str, index: usize) -> Option<Identifier> {
    let parsed = Identifier::parse(raw_id).ok()?;
    let suffix = format!("{}_{}_{}", parsed.path(), slot_id, index);
    Identifier::parse(&format!("{}:{}", parsed.namespace(), suffix)).ok()
}

/// CuriosImplMixinHooks.getAttributeModifiers builds the map before posting,
/// including when the component is absent. Component IDs become getSlotId(ctx).
pub(crate) fn resolve(side: extensions::Side, host: &dyn Host, wearer: Option<EntityRef>,
    ctx: Context<'_>, stack: &ItemStack) -> Vec<CurioModifierEntry> {
    let Ok(id) = Identifier::parse(&format!("curios:{}", ctx.id)) else { return vec![] };
    let entries = read_modifiers(host, stack).map(|v| v.modifiers).unwrap_or_default();
    let mut map = if entries.is_empty() {
        extensions::behavior_modifiers(host, wearer, ctx, stack, &id)
    } else {
        extensions::ModifierMap::new(entries.into_iter()
            .filter(|entry| entry.slot.as_deref() == Some(ctx.id))
            .map(|mut entry| { entry.id = id.to_string(); entry }))
    };
    extensions::attributes(side, host, wearer, ctx, stack, &id, &mut map);
    map.into_entries()
}

#[derive(Default)]
struct SlotChanges(Vec<(bool, CurioModifierEntry)>);

impl SlotChanges {
    fn modify(&mut self, host: &mut dyn ServerHost, wearer: EntityRef, ctx: Context<'_>,
        stack: &ItemStack, add: bool) {
        let living = LivingRef::new(wearer);
        for entry in resolve(extensions::Side::Server, host, Some(wearer), ctx, stack) {
            let Ok(id) = Identifier::parse(&entry.id) else { continue };
            if entry.attribute.starts_with("curios:") {
                self.0.push((add, entry));
            } else if add {
                living.replace_attribute_modifier(host, &entry.attribute,
                    AttributeModifier::new(id, entry.amount, entry.operation), ModifierLifetime::Transient);
            } else {
                living.remove_attribute_modifier(host, &entry.attribute, &id);
            }
        }
    }
}

pub fn apply_modifiers(host: &mut dyn ServerHost, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) {
    modify_live(host, wearer, ctx, stack, true);
}

pub fn remove_modifiers(host: &mut dyn ServerHost, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack) {
    modify_live(host, wearer, ctx, stack, false);
}

struct WearerTick<'a> {
    slots: SlotChanges,
    host: &'a mut dyn ServerHost,
    wearer: EntityRef,
    persist_changed: bool,
    diff_changed: bool,
}

impl Tick<ItemStack> for WearerTick<'_> {
    type Error = Failure;

    fn before_slots(&mut self, _: &mut Inventory<ItemStack>) -> Result<(), Self::Error> {
        Ok(())
    }

    fn active_changed(
        &mut self,
        ctx: Context<'_>,
        stack: Option<&ItemStack>,
    ) -> Result<(), Self::Error> {
        self.diff_changed = true;
        let (old, new) = if ctx.active { (None, stack) } else { (stack, None) };
        extensions::change(self.host, self.wearer, ctx, old, new);
        if let Some(stack) = stack {
            if ctx.active {
                self.slots.modify(self.host, self.wearer, ctx, stack, true);
                extensions::dispatch_on_equip(self.host, self.wearer, ctx, None, stack);
            } else {
                self.slots.modify(self.host, self.wearer, ctx, stack, false);
                extensions::dispatch_on_unequip(self.host, self.wearer, ctx, stack, None);
            }
        }
        Ok(())
    }

    fn inventory_tick(
        &mut self,
        _ctx: Context<'_>,
        _stack: &mut ItemStack,
        _slot: i32,
        _selected: bool,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    fn curio_tick(
        &mut self,
        ctx: Context<'_>,
        stack: &mut ItemStack,
    ) -> Result<(), Self::Error> {
        let before = stack.clone();
        extensions::dispatch_curio_tick(self.host, self.wearer, ctx, stack);
        if *stack != before {
            self.persist_changed = true;
        }
        Ok(())
    }

    fn sync(
        &mut self,
        _ctx: Context<'_>,
        _old: Option<&ItemStack>,
        _new: Option<&ItemStack>,
    ) -> Result<(), Self::Error> {
        self.diff_changed = true;
        Ok(())
    }

    fn change(
        &mut self,
        ctx: Context<'_>,
        old: Option<&ItemStack>,
        new: Option<&mut ItemStack>,
    ) -> Result<(), Self::Error> {
        self.diff_changed = true;
        extensions::change(self.host, self.wearer, ctx, old, new.as_deref());
        if let Some(old_stack) = old {
            self.slots.modify(self.host, self.wearer, ctx, old_stack, false);
            extensions::dispatch_on_unequip(
                self.host,
                self.wearer,
                ctx,
                old_stack,
                new.as_deref(),
            );
        }
        if let Some(new_stack) = new.as_deref() {
            self.slots.modify(self.host, self.wearer, ctx, new_stack, true);
            extensions::dispatch_on_equip(self.host, self.wearer, ctx, old, new_stack);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Updates {
    synced: Vec<String>,
    resized: Vec<String>,
}

impl SlotChanges {
    fn finish(mut self, inv: &mut Inventory, invalid: &mut Vec<ItemStack>,
        mut unequip: impl FnMut(Context<'_>, &ItemStack, &mut SlotChanges)) -> Result<Updates, Failure> {
        let mut updates = Updates::default();
        loop {
            let mut removed = SlotChanges::default();
            self.resize(inv, invalid, &mut updates, &mut removed, &mut unequip)?;
            if removed.0.is_empty() { return Ok(updates); }
            self = removed;
        }
    }

    fn resize(&self, inv: &mut Inventory, invalid: &mut Vec<ItemStack>, updates: &mut Updates,
        removed: &mut SlotChanges, unequip: &mut impl FnMut(Context<'_>, &ItemStack, &mut SlotChanges))
        -> Result<(), Failure> {
        for group in &mut inv.groups {
            let id = &group.slot.id;
            let deferred = group.pending_resize && updates.synced.contains(id);
            let clearing = std::mem::take(&mut group.clear_cache);
            if clearing { group.cached.clear(); }
            let mut dirty = clearing || std::mem::take(&mut group.pending_resize);
            for (add, entry) in &self.0 {
                if entry.attribute.strip_prefix("curios:") != Some(id.as_str()) { continue; }
                let different = |m: &mod_api::Compound| {
                    m.get(&"id".into()).and_then(tag_string).as_ref() != Some(&entry.id)
                };
                let before = group.cached.len() + group.persistent.len();
                group.cached.retain(different);
                if !add { group.persistent.retain(different); }
                dirty |= before != group.cached.len() + group.persistent.len();
                if *add {
                    let operation = match entry.operation {
                        AttributeOperation::AddValue => "add_value",
                        AttributeOperation::AddMultipliedBase => "add_multiplied_base",
                        AttributeOperation::AddMultipliedTotal => "add_multiplied_total",
                        _ => return Err(Failure::Schema("unknown slot modifier")),
                    };
                    group.cached.push([
                        ("id".into(), Tag::String(entry.id.as_str().into())),
                        ("amount".into(), Tag::Double(entry.amount.to_bits())),
                        ("operation".into(), Tag::String(operation.into())),
                    ].into_iter().collect());
                    dirty = true;
                }
            }
            if !dirty { continue; }
            if !updates.synced.contains(id) { updates.synced.push(id.clone()); }
            // CurioStacksHandler.update defers resizing during clearCacheTick.
            if clearing || deferred {
                group.pending_resize = true;
                continue;
            }
            let size = crate::persistence::capacity(group.slot.size,
                group.persistent.iter().chain(&group.cached).cloned()).map_err(Failure::Schema)?;
            if size == group.cells.len() as f64 { continue; }
            let n = size as usize;
            if n < group.cells.len() {
                for (offset, cell) in group.cells.drain(n..).enumerate() {
                    // loseStacks removes regular equipment without a CurioChangeEvent.
                    if let Some(stack) = &cell.stacks[0] {
                        let mut ctx = cell.context(id, n + offset, false);
                        ctx.visible = group.slot.use_native_gui;
                        unequip(ctx, stack, removed);
                    }
                    invalid.extend(cell.stacks.into_iter().flatten());
                }
            } else {
                group.cells.try_reserve(n - group.cells.len()).map_err(|_| Failure::Schema("slot capacity"))?;
                group.cells.resize_with(n, crate::equipment::Cell::default);
            }
            updates.resized.push(id.clone());
        }
        Ok(())
    }
}

fn modify_live(host: &mut dyn ServerHost, wearer: EntityRef, ctx: Context<'_>, stack: &ItemStack, add: bool) {
    let mut slots = SlotChanges::default();
    slots.modify(host, wearer, ctx, stack, add);
    if !slots.0.is_empty() { process(host, wearer, Some(slots)); }
}

#[cfg(test)]
#[test]
fn slot_changes_coalesce_and_defer_restored_cache() {
    let mut inv = Inventory::new(&[crate::tests::slot_def("ring", 1, 0)]);
    let entry = CurioModifierEntry {
        attribute: "curios:ring".into(), id: "curios:belt".into(),
        slot: None, amount: 1.0, operation: AttributeOperation::AddValue,
    };
    let mut run = |edits| {
        let updates = SlotChanges(edits).finish(&mut inv, &mut vec![], |_, _, _| unreachable!()).unwrap();
        (updates.synced, updates.resized, inv.groups[0].cells.len())
    };
    let ids = vec![String::from("ring")];
    assert_eq!(run(vec![(true, entry.clone())]), (ids.clone(), ids.clone(), 2));
    assert_eq!(run(vec![(false, entry.clone()), (true, entry.clone())]), (ids.clone(), vec![], 2));
    assert_eq!(run(vec![(false, entry.clone())]), (ids.clone(), ids.clone(), 1));
    inv.groups[0].clear_cache = true;
    let first = SlotChanges(vec![(true, entry)]).finish(&mut inv, &mut vec![], |_, _, _| unreachable!()).unwrap();
    assert!(first.resized.is_empty() && inv.needs_tick());
    let second = SlotChanges::default().finish(&mut inv, &mut vec![], |_, _, _| unreachable!()).unwrap();
    assert_eq!(second.resized, ids);
    assert_eq!(inv.groups[0].cells.len(), 2);
}

pub fn tick_wearer(host: &mut dyn ServerHost, wearer: EntityRef) {
    process(host, wearer, None);
}

fn process(host: &mut dyn ServerHost, wearer: EntityRef, direct: Option<SlotChanges>) {
    let mut updates = Updates::default();
    let result = lifetime::tick_live(host, wearer, direct.is_some(), |inv, h, invalid| {
        let tick = direct.is_none();
        let mut runner = WearerTick {
            slots: direct.unwrap_or_default(),
            host: h,
            wearer,
            persist_changed: false,
            diff_changed: false,
        };
        if tick { inv.tick(true, &mut runner)?; }
        updates = runner.slots.finish(inv, invalid, |ctx, stack, removed| {
            removed.modify(runner.host, wearer, ctx, stack, false);
            extensions::dispatch_on_unequip(runner.host, wearer, ctx, stack, None);
        })?;
        Ok((runner.persist_changed || !updates.synced.is_empty(), runner.diff_changed))
    });
    if lifetime::report(result).is_some() {
        for id in &updates.resized {
            extensions::updated(extensions::Side::Server, host, wearer, std::slice::from_ref(id));
        }
        if !updates.synced.is_empty() {
            crate::sync::send_updates(host, wearer, updates.synced);
        }
    }
}
