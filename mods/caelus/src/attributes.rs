//! Entity attribute model for `caelus:fall_flying` and `caelus:elytra`.

use std::collections::BTreeMap;

use crate::ids;

/// Vanilla-compatible attribute modifier operation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeOperation {
    AddValue,
    AddMultipliedBase,
    AddMultipliedTotal,
}

/// An entity attribute modifier keyed by resource-location ID.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeModifier {
    pub id: String,
    pub amount: f64,
    pub operation: AttributeOperation,
}

impl AttributeModifier {
    pub fn new(id: impl Into<String>, amount: f64, operation: AttributeOperation) -> Self {
        Self {
            id: id.into(),
            amount,
            operation,
        }
    }
}

/// Ranged entity attribute metadata matching `net.minecraft.world.entity.ai.attributes.RangedAttribute`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangedAttribute {
    pub id: &'static str,
    pub description_id: &'static str,
    pub default_value: f64,
    pub min_value: f64,
    pub max_value: f64,
    pub syncable: bool,
}

impl RangedAttribute {
    pub fn sanitize_value(&self, value: f64) -> f64 {
        if value.is_nan() {
            self.min_value
        } else {
            value.clamp(self.min_value, self.max_value)
        }
    }
}

/// Upstream `CaelusApiImpl.FALL_FLYING` (`caelus:fall_flying`, default `0.1`, range `[0.0, 1.0]`, syncable).
pub const FALL_FLYING_ATTRIBUTE: RangedAttribute = RangedAttribute {
    id: ids::FALL_FLYING_ATTRIBUTE_ID,
    description_id: ids::FALL_FLYING_TRANSLATION_KEY,
    default_value: 0.1,
    min_value: 0.0,
    max_value: 1.0,
    syncable: true,
};

/// Returns the `caelus:fall_flying` attribute specification.
pub const fn fall_flying_attribute() -> RangedAttribute {
    FALL_FLYING_ATTRIBUTE
}

/// Returns the upstream `caelus:elytra` modifier (`+1.0`, `AddValue`).
pub fn elytra_modifier() -> AttributeModifier {
    AttributeModifier::new(ids::ELYTRA_MODIFIER_ID, 1.0, AttributeOperation::AddValue)
}

/// Per-entity attribute instance supporting permanent and transient modifiers.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeInstance {
    attribute: RangedAttribute,
    base_value: f64,
    permanent_modifiers: BTreeMap<String, AttributeModifier>,
    transient_modifiers: BTreeMap<String, AttributeModifier>,
}

impl AttributeInstance {
    pub fn new(attribute: RangedAttribute) -> Self {
        Self {
            base_value: attribute.default_value,
            attribute,
            permanent_modifiers: BTreeMap::new(),
            transient_modifiers: BTreeMap::new(),
        }
    }

    pub const fn attribute(&self) -> &RangedAttribute {
        &self.attribute
    }

    pub const fn base_value(&self) -> f64 {
        self.base_value
    }

    pub fn set_base_value(&mut self, value: f64) {
        self.base_value = value;
    }

    pub fn has_modifier(&self, id: &str) -> bool {
        self.permanent_modifiers.contains_key(id) || self.transient_modifiers.contains_key(id)
    }

    pub fn get_modifier(&self, id: &str) -> Option<&AttributeModifier> {
        self.transient_modifiers
            .get(id)
            .or_else(|| self.permanent_modifiers.get(id))
    }

    /// Adds a transient modifier if no modifier with the same ID is currently present.
    pub fn add_transient_modifier(&mut self, modifier: AttributeModifier) -> bool {
        if self.has_modifier(&modifier.id) {
            return false;
        }
        self.transient_modifiers.insert(modifier.id.clone(), modifier);
        true
    }

    /// Adds a permanent modifier if no modifier with the same ID is currently present.
    pub fn add_permanent_modifier(&mut self, modifier: AttributeModifier) -> bool {
        if self.has_modifier(&modifier.id) {
            return false;
        }
        self.permanent_modifiers.insert(modifier.id.clone(), modifier);
        true
    }

    /// Inserts or replaces a transient modifier with the same ID.
    pub fn add_or_update_transient_modifier(&mut self, modifier: AttributeModifier) {
        self.permanent_modifiers.remove(&modifier.id);
        self.transient_modifiers.insert(modifier.id.clone(), modifier);
    }

    /// Removes a modifier by ID from either transient or permanent storage.
    pub fn remove_modifier(&mut self, id: &str) -> Option<AttributeModifier> {
        self.transient_modifiers
            .remove(id)
            .or_else(|| self.permanent_modifiers.remove(id))
    }

    /// Evaluates the clamped attribute value using vanilla modifier operation order.
    pub fn value(&self) -> f64 {
        let mut d0 = self.base_value;
        for modifier in self.all_modifiers() {
            if modifier.operation == AttributeOperation::AddValue {
                d0 += modifier.amount;
            }
        }

        let mut d1 = d0;
        for modifier in self.all_modifiers() {
            if modifier.operation == AttributeOperation::AddMultipliedBase {
                d1 += d0 * modifier.amount;
            }
        }

        for modifier in self.all_modifiers() {
            if modifier.operation == AttributeOperation::AddMultipliedTotal {
                d1 *= 1.0 + modifier.amount;
            }
        }

        self.attribute.sanitize_value(d1)
    }

    fn all_modifiers(&self) -> impl Iterator<Item = &AttributeModifier> {
        self.permanent_modifiers
            .values()
            .chain(self.transient_modifiers.values())
    }
}
