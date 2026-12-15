//! Curios 9.6.1 CuriosImplMixinHooks and DynamicStackHandler.isItemValid.
//! The caller supplies resolved tags and the actual stack, including components.
use super::Slot;
use std::collections::BTreeMap;

pub struct SlotResult<'a, E, S> {
    pub id: &'a str,
    pub entity: Option<&'a E>,
    pub index: i32,
    pub cosmetic: bool,
    pub visible: bool,
    pub stack: &'a S,
    pub tags: &'a [String],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EquipResult {
    True,
    False,
    Default,
}

type Predicate<'a, E, S> = dyn Fn(&SlotResult<'_, E, S>) -> bool + 'a;

pub struct Predicates<'a, E, S> {
    registered: BTreeMap<String, Box<Predicate<'a, E, S>>>,
}

impl<E, S> Default for Predicates<'_, E, S> {
    fn default() -> Self {
        let mut registry = Self { registered: BTreeMap::new() };
        registry.register("curios:all", |_| true);
        registry.register("curios:none", |_| false);
        registry.register("curios:tag", |result| {
            result.tags.iter().any(|tag| {
                tag == "curios:curio" || tag.strip_prefix("curios:") == Some(result.id)
            })
        });
        registry
    }
}

impl<'a, E, S> Predicates<'a, E, S> {
    /// Canonical predicate IDs. Curios registers its builtins first (putIfAbsent).
    pub fn register(&mut self, id: &str, test: impl Fn(&SlotResult<'_, E, S>) -> bool + 'a) {
        self.registered.entry(id.into()).or_insert_with(|| Box::new(test));
    }

    pub fn test(&self, slot: &Slot, result: &SlotResult<'_, E, S>) -> bool {
        slot.validators.iter().any(|id| {
            self.registered.get(id).is_some_and(|test| test(result))
        })
    }

    /// Candidates are the entity's assigned definitions, or all definitions on
    /// the querying side for an entity-less lookup. Fallback always uses server slots.
    pub fn is_stack_valid<'s>(
        &self,
        target: &SlotResult<'_, E, S>,
        candidates: impl IntoIterator<Item = &'s Slot>,
        server_slots: &[Slot],
        has_curio: bool,
    ) -> bool {
        let mut matched = false;
        let mut compatible = false;
        // getItemStackSlots filters the entire map before testing its keys.
        for slot in candidates {
            let probe = SlotResult {
                id: &slot.id,
                index: 0,
                cosmetic: false,
                visible: true,
                ..*target
            };
            if self.test(slot, &probe) {
                matched = true;
                compatible |= target.id == "curio" || slot.id == target.id || slot.id == "curio";
            }
        }
        if matched || target.id != "curio" {
            return compatible;
        }
        target.tags.iter().any(|tag| tag.starts_with("curios:"))
            || server_slots.iter().any(|slot| self.test(slot, target))
            || has_curio
    }

    /// None means the stack has no ITEM capability. Dispatch even on failure.
    pub fn is_item_valid<'s>(
        &self,
        target: &SlotResult<'_, E, S>,
        candidates: impl IntoIterator<Item = &'s Slot>,
        server_slots: &[Slot],
        can_equip: Option<&Predicate<'_, E, S>>,
        base_valid: impl FnOnce(&SlotResult<'_, E, S>) -> bool,
        post: impl FnOnce(&SlotResult<'_, E, S>, EquipResult) -> EquipResult,
    ) -> bool {
        let allowed = self.is_stack_valid(target, candidates, server_slots, can_equip.is_some())
            && can_equip.is_none_or(|check| check(target))
            && base_valid(target);
        let initial = if allowed { EquipResult::True } else { EquipResult::False };
        post(target, initial) != EquipResult::False
    }
}
