//! Curios 9.6.1 slot definitions and entity assignments, one generation at a time.
//! Inputs are decoded, condition-matched resources in original pack encounter order.
//! Supply the winning value once per full resource ID, at its first encounter.
//! Slot IDs are paths. Entity, tag, icon and validator IDs are namespaced.

use std::collections::{BTreeMap, BTreeSet};

#[path = "validation.rs"]
pub mod validation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DropRule {
    #[default]
    Default,
    AlwaysDrop,
    AlwaysKeep,
    Destroy,
}

/// Magnitudes are validated nonnegative Java ints at the input boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Set(i32),
    Add(i32),
    Remove(i32),
}

/// Absent fields must remain absent until SlotType.Builder.build.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotFields {
    pub size: Option<Size>,
    pub order: Option<i32>,
    pub icon: Option<String>,
    pub drop_rule: Option<DropRule>,
    pub use_native_gui: Option<bool>,
    pub add_cosmetic: Option<bool>,
    pub render_toggle: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotFile {
    pub namespace: String,
    pub path: String,
    pub replace: bool,
    pub fields: SlotFields,
    pub validators: Vec<String>,
}

/// One LegacySlotManager.getImcBuilders entry, after message and preset resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImcSlot {
    pub id: String,
    pub size: i32,
    pub order: Option<i32>,
    pub icon: Option<String>,
    pub visible: bool,
    pub cosmetic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigSlot {
    pub id: String,
    pub fields: SlotFields,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub id: String,
    pub size: i32,
    pub order: i32,
    pub icon: String,
    pub drop_rule: DropRule,
    pub use_native_gui: bool,
    pub add_cosmetic: bool,
    pub render_toggle: bool,
    pub validators: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definitions {
    /// SlotType.compareTo order, including zero-size definitions.
    pub slots: Vec<Slot>,
    pub config_slots: BTreeSet<String>,
}

const DEFAULT_ICON: &str = "curios:slot/empty_curio_slot";

#[derive(Default)]
struct Builder {
    base: Option<i32>,
    adjustment: i32,
    order: Option<i32>,
    icon: Option<String>,
    drop_rule: DropRule,
    gui: Option<bool>,
    cosmetic: Option<bool>,
    toggle: Option<bool>,
    validators: BTreeSet<String>,
}

fn merge_field<T: Copy>(field: &mut Option<T>, next: Option<T>, replace: bool, merge: fn(T, T) -> T) {
    if let Some(value) = next {
        *field = Some(match *field {
            Some(old) if !replace => merge(old, value),
            _ => value,
        });
    }
}

impl Builder {
    fn apply(&mut self, fields: &SlotFields, replace: bool) {
        // SET replaces the base and clears sizeMod only on explicit replacement.
        // Replacing ADD/REMOVE changes sizeMod alone. Java int arithmetic wraps.
        if let Some(size) = fields.size {
            if replace {
                self.adjustment = 0;
            }
            match size {
                Size::Set(n) => merge_field(&mut self.base, Some(n), replace, i32::max),
                Size::Add(n) => self.adjustment = self.adjustment.wrapping_add(n),
                Size::Remove(n) => self.adjustment = self.adjustment.wrapping_sub(n),
            }
        }
        merge_field(&mut self.order, fields.order, replace, i32::min);
        merge_field(&mut self.gui, fields.use_native_gui, replace, |a, b| a && b);
        merge_field(&mut self.cosmetic, fields.add_cosmetic, replace, |a, b| a || b);
        merge_field(&mut self.toggle, fields.render_toggle, replace, |a, b| a && b);
        if let Some(icon) = &fields.icon {
            self.icon = Some(icon.clone());
        }
        if let Some(rule) = fields.drop_rule {
            self.drop_rule = rule;
        }
    }

    fn build(mut self, id: String) -> Slot {
        if self.validators.is_empty() {
            self.validators.insert("curios:tag".into());
        }
        Slot {
            id,
            size: self.base.unwrap_or(1).wrapping_add(self.adjustment).max(0),
            order: self.order.unwrap_or(1000),
            icon: self.icon.unwrap_or_else(|| DEFAULT_ICON.into()),
            drop_rule: self.drop_rule,
            use_native_gui: self.gui.unwrap_or(true),
            add_cosmetic: self.cosmetic.unwrap_or(false),
            render_toggle: self.toggle.unwrap_or(true),
            validators: self.validators,
        }
    }
}

fn apply_files(builders: &mut BTreeMap<String, Builder>, files: &[SlotFile], builtin: bool) {
    for file in files {
        if (file.namespace == "curios") != builtin || (!builtin && file.path.starts_with('_')) {
            continue;
        }
        let slot = builders.entry(file.path.clone()).or_default();
        slot.apply(&file.fields, file.replace);
        // fromJson calls validator() for every entry even with replace=true.
        slot.validators.extend(file.validators.iter().cloned());
    }
}

/// CuriosSlotManager.apply. Common entries override just the supplied fields.
pub fn merge_slots(files: &[SlotFile], imc: &[ImcSlot], common: &[ConfigSlot]) -> Definitions {
    let mut builders = BTreeMap::new();
    apply_files(&mut builders, files, true);
    for legacy in imc {
        // Builder.apply also copies a legacy builder's initialized icon and drop rule.
        let fields = SlotFields {
            size: Some(Size::Set(legacy.size)),
            order: legacy.order,
            icon: Some(legacy.icon.clone().unwrap_or_else(|| DEFAULT_ICON.into())),
            drop_rule: Some(DropRule::Default),
            use_native_gui: Some(legacy.visible),
            add_cosmetic: Some(legacy.cosmetic),
            render_toggle: None,
        };
        builders.entry(legacy.id.clone()).or_default().apply(&fields, false);
    }
    apply_files(&mut builders, files, false);
    let mut config_slots = BTreeSet::new();
    for entry in common {
        builders.entry(entry.id.clone()).or_default().apply(&entry.fields, true);
        config_slots.insert(entry.id.clone());
    }
    let mut slots: Vec<_> = builders.into_iter().map(|(id, b)| b.build(id)).collect();
    slots.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    Definitions { slots, config_slots }
}

/// Direct IDs have already passed entity registry lookup. Tags keep their own
/// identity until all replace operations have been applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityFile {
    pub path: String,
    pub entities: Vec<String>,
    pub tags: Vec<String>,
    pub slots: Vec<String>,
    pub replace: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assignments {
    /// IDs in definition order. No copies of mutable inventory state.
    pub by_entity: BTreeMap<String, Vec<String>>,
    pub unknown_slots: BTreeSet<String>,
    pub missing_tags: BTreeSet<String>,
}

/// CuriosEntityManager builds each resolved tag with ImmutableMap.Builder.build,
/// unlike direct entity maps which use buildKeepingLast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateTagSlot {
    pub tag: String,
    pub slot: String,
}

/// Pass the externally resolved entity tag membership for this generation.
/// A present empty tag differs from an absent tag. No registry or tag reads here.
pub fn merge_entities(
    definitions: &Definitions,
    files: &[EntityFile],
    tag_members: &BTreeMap<String, Vec<String>>,
) -> Result<Assignments, DuplicateTagSlot> {
    let known: BTreeSet<_> = definitions.slots.iter().map(|s| s.id.as_str()).collect();
    let mut result = Assignments::default();
    let mut direct: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut tagged: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for file in files.iter().filter(|f| !f.path.starts_with('_')) {
        let mut slots = BTreeSet::new();
        for id in &file.slots {
            if known.contains(id.as_str()) {
                slots.insert(id.as_str());
            } else {
                result.unknown_slots.insert(id.clone());
            }
        }
        for entity in &file.entities {
            let ids = direct.entry(entity).or_default();
            if file.replace {
                ids.clear();
            }
            ids.extend(slots.iter().copied());
        }
        for tag in file.tags.iter().collect::<BTreeSet<_>>() {
            let ids = tagged.entry(tag).or_default();
            if file.replace {
                ids.clear();
            }
            ids.extend(slots.iter().copied());
        }
    }
    direct.entry("minecraft:player").or_default()
        .extend(definitions.config_slots.iter().map(String::as_str));
    for (tag, ids) in tagged {
        let Some(members) = tag_members.get(tag) else {
            result.missing_tags.insert(tag.into());
            continue;
        };
        let mut unique = BTreeSet::new();
        for id in ids {
            if !unique.insert(id) {
                return Err(DuplicateTagSlot { tag: tag.into(), slot: id.into() });
            }
        }
        for entity in members {
            direct.entry(entity).or_default().extend(unique.iter().copied());
        }
    }
    for (entity, ids) in direct {
        let ordered = definitions.slots.iter()
            .filter(|s| ids.contains(s.id.as_str())).map(|s| s.id.clone()).collect();
        result.by_entity.insert(entity.into(), ordered);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(namespace: &str, path: &str, fields: SlotFields) -> SlotFile {
        SlotFile {
            namespace: namespace.into(), path: path.into(), fields,
            replace: false, validators: vec![],
        }
    }

    fn set(size: i32) -> SlotFields {
        SlotFields { size: Some(Size::Set(size)), ..Default::default() }
    }

    fn order(id: &str, n: i32) -> ConfigSlot {
        ConfigSlot {
            id: id.into(),
            fields: SlotFields { order: Some(n), ..Default::default() },
        }
    }

    fn assignment(entity: &str, slots: &[&str]) -> EntityFile {
        EntityFile {
            path: "player".into(), entities: vec![entity.into()], tags: vec![],
            slots: slots.iter().map(|id| String::from(*id)).collect(), replace: false,
        }
    }

    #[test]
    fn pack_ring_geas_and_curio_preserve_explicit_zero_and_order_only_overrides() {
        // data/<namespace>/curios/slots plus config/curios-common.toml.
        let files = [
            file("ars_nouveau", "ring", set(2)),
            file("irregular_implements", "ring", set(1)),
            file("curios", "ring", SlotFields {
                order: Some(160), icon: Some("curios:slot/empty_ring_slot".into()),
                ..Default::default()
            }),
            file("malum", "geas", SlotFields {
                icon: Some("malum:slot/empty_geas_slot".into()),
                render_toggle: Some(false), ..set(0)
            }),
            file("curios", "curio", SlotFields {
                order: Some(20), icon: Some(DEFAULT_ICON.into()), ..Default::default()
            }),
            file("draconicevolution", "curio", set(2)),
            file("relics", "curio", set(1)),
        ];
        let defs = merge_slots(&files, &[], &[order("geas", 99), order("curio", 9999)]);
        let summary: Vec<_> = defs.slots.iter().map(|s| (s.id.as_str(), s.size, s.order)).collect();
        assert_eq!(summary, [("geas", 0, 99), ("ring", 2, 160), ("curio", 2, 9999)]);
        assert!(!defs.slots[0].render_toggle);
        assert_eq!(defs.slots[1].icon, "curios:slot/empty_ring_slot");
        let assignments = merge_entities(&defs, &[], &BTreeMap::new()).unwrap();
        assert_eq!(assignments.by_entity["minecraft:player"], ["geas", "curio"]);
    }

    #[test]
    fn ftb_additional_slots_do_not_leak_into_a_later_generation() {
        let mut files = vec![
            file("artifacts", "belt", SlotFields {
                add_cosmetic: Some(true), ..Default::default()
            }),
            file("malum", "belt", SlotFields { add_cosmetic: Some(false), ..set(1) }),
            file("curios", "belt", SlotFields {
                order: Some(180), icon: Some("curios:slot/empty_belt_slot".into()),
                ..Default::default()
            }),
        ];
        let base = merge_slots(&files, &[], &[]);
        for (id, n) in [("stick", 800), ("player_upgrade", 850)] {
            let mut slot = file("ftb", id, SlotFields {
                order: Some(n), icon: Some(format!("ftb:slot/empty_{id}_slot")), ..set(1)
            });
            slot.validators.push("curios:tag".into());
            files.push(slot);
        }
        let with_pack = merge_slots(&files, &[], &[]);
        assert!(with_pack.slots[0].add_cosmetic);
        let player = "minecraft:player";
        let mut extra = assignment(player, &["stick", "player_upgrade"]);
        extra.path = "additional_slots".into();
        let entries = [assignment(player, &["belt"]), extra];
        let tags = BTreeMap::new();
        let joined = merge_entities(&with_pack, &entries, &tags).unwrap();
        assert_eq!(joined.by_entity[player], ["belt", "stick", "player_upgrade"]);
        let again = merge_entities(&base, &entries[..1], &tags).unwrap();
        assert_eq!(again.by_entity[player], ["belt"]);
        let unresolved = merge_entities(&base, &entries, &tags).unwrap();
        assert_eq!(unresolved.unknown_slots.len(), 2);
        assert_eq!(unresolved.by_entity, again.by_entity);
    }

    #[test]
    fn replace_operates_on_supplied_fields_and_size_adjustment_only() {
        let mut first = file("curios", "ring", SlotFields { order: Some(160), ..set(2) });
        first.validators.push("curios:tag".into());
        let add = file("a", "ring", SlotFields {
            size: Some(Size::Add(3)), order: Some(180), ..Default::default()
        });
        let mut remove = file("b", "ring", SlotFields {
            size: Some(Size::Remove(1)), ..Default::default()
        });
        remove.replace = true;
        remove.validators.push("curios:all".into());
        let files = [first, add, remove];
        let defs = merge_slots(&files, &[], &[]);
        assert_eq!((defs.slots[0].size, defs.slots[0].order), (1, 160));
        assert_eq!(defs.slots[0].validators.len(), 2);
        let config = [ConfigSlot { id: "ring".into(), fields: set(1) }];
        assert_eq!(merge_slots(&files[..2], &[], &config).slots[0].size, 1);
        let mut clamp = files;
        clamp[2].fields.size = Some(Size::Remove(7));
        assert_eq!(merge_slots(&clamp, &[], &[]).slots[0].size, 0);
    }

    #[test]
    fn legacy_builder_applies_between_builtin_and_other_namespaces() {
        let builtin = file("curios", "ring", SlotFields {
            order: Some(160), icon: Some("curios:slot/empty_ring_slot".into()),
            ..Default::default()
        });
        let imc = [ImcSlot {
            id: "ring".into(), size: 1, order: Some(170), icon: None,
            visible: false, cosmetic: true,
        }];
        let addon = file("other", "ring", SlotFields {
            icon: Some("other:slot/ring".into()), use_native_gui: Some(true),
            add_cosmetic: Some(false), render_toggle: Some(false), ..set(2)
        });
        let files = [addon, builtin];
        let legacy = merge_slots(&files[1..], &imc, &[]);
        assert_eq!(legacy.slots[0].icon, DEFAULT_ICON);
        let merged = merge_slots(&files, &imc, &[]);
        let ring = &merged.slots[0];
        assert_eq!((ring.order, ring.size), (160, 2));
        assert_eq!(ring.icon, "other:slot/ring");
        assert!(ring.add_cosmetic && !ring.use_native_gui && !ring.render_toggle);
        assert_eq!(ring.validators, BTreeSet::from(["curios:tag".into()]));
    }

    #[test]
    fn entity_and_tag_replacements_have_separate_scopes() {
        let defs = merge_slots(&[
            file("ars_nouveau", "ring", set(2)), file("ars_nouveau", "belt", set(1)),
        ], &[], &[]);
        let mob = "minecraft:skeleton";
        let mut tagged = assignment(mob, &["belt", "belt"]);
        tagged.entities.clear();
        tagged.tags.push("minecraft:skeletons".into());
        let mut direct = assignment(mob, &["ring"]);
        direct.replace = true;
        let members = BTreeMap::from([("minecraft:skeletons".into(), vec![mob.into()])]);
        let mut files = vec![tagged.clone(), direct];
        let result = merge_entities(&defs, &files, &members).unwrap();
        assert_eq!(result.by_entity[mob], ["belt", "ring"]);
        files.push(tagged.clone());
        assert_eq!(merge_entities(&defs, &files, &members).unwrap_err().slot, "belt");
        tagged.replace = true;
        tagged.slots.clear();
        files.push(tagged);
        assert_eq!(merge_entities(&defs, &files, &members).unwrap().by_entity[mob], ["ring"]);
    }
}
