use crate::{
    attributes, client,
    common,
    config::{self, ButtonCorner, KeepCurios},
    equipment::{Inventory, Mode, Stack, may_remove},
    extensions,
    menu::{MenuLayout, inventory_slot, menu_title},
    slots::{
        DropRule, Size, Slot, SlotFields, SlotFile, merge_slots,
        validation::{EquipResult, Predicates, SlotResult},
    },
    sync::{ClientSyncData, SyncSlot},
};
use mod_api::{
    AttributeOperation, Hooks, Tag, decode_payload, encode_payload, hook_ids, serde_json::json,
};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FakeStack {
    id: &'static str,
    count: u32,
    bound: bool,
}

impl FakeStack {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            count: 1,
            bound: false,
        }
    }
}

impl Stack for FakeStack {
    fn count(&self) -> u32 {
        self.count
    }

    fn with_count(&self, count: u32) -> Self {
        Self {
            id: self.id,
            count,
            bound: self.bound,
        }
    }

    fn compatible(&self, other: &Self) -> bool {
        self.id == other.id && self.bound == other.bound
    }
}

pub(crate) fn slot_def(id: &str, size: i32, order: i32) -> Slot {
    Slot {
        id: id.into(),
        size,
        order,
        icon: "curios:slot/empty_curio_slot".into(),
        drop_rule: DropRule::Default,
        use_native_gui: true,
        add_cosmetic: true,
        render_toggle: true,
        validators: BTreeSet::from(["curios:tag".into()]),
    }
}

#[test]
fn config_parsing_and_clamping_match_curios_defaults() {
    let common_cfg = config::parse_common(
        r#"slots = ["id=geas;order=99", "id=curio;order=9999"]"#,
    )
    .unwrap();
    assert_eq!(common_cfg.slots.len(), 2);
    let parsed_geas = common::entry(&common_cfg.slots[0]).unwrap();
    assert_eq!(parsed_geas.id, "geas");
    assert_eq!(parsed_geas.fields.order, Some(99));
    let parsed_curio = common::entry(&common_cfg.slots[1]).unwrap();
    assert_eq!(parsed_curio.id, "curio");
    assert_eq!(parsed_curio.fields.order, Some(9999));

    let srv_on = config::parse_server(
        "keepCurios = \"ON\"\n[menu]\nminimumColumns = 99\nmaxSlotsPerPage = 0\n",
    )
    .unwrap();
    assert_eq!(srv_on.keep_curios, KeepCurios::On);
    assert_eq!(srv_on.keep_curios.as_override(), Some(true));
    assert_eq!(srv_on.minimum_columns, 8);
    assert_eq!(srv_on.max_slots_per_page, 1);

    let srv_off = config::parse_server("keepCurios = \"OFF\"\n").unwrap();
    assert_eq!(srv_off.keep_curios.as_override(), Some(false));
    assert_eq!(srv_off.max_slots_per_page, 48);

    let cli = config::parse_client(
        "[client]\nrenderCurios = false\nenableButton = false\nbuttonXOffset = -250\nbuttonYOffset = 250\ncreativeButtonXOffset = 12\ncreativeButtonYOffset = -7\nbuttonCorner = \"BOTTOM_RIGHT\"\n",
    )
    .unwrap();
    assert!(!cli.render_curios);
    assert!(!cli.enable_button);
    assert_eq!(cli.button_x_offset, -100);
    assert_eq!(cli.button_y_offset, 100);
    assert_eq!(cli.creative_button_x_offset, 12);
    assert_eq!(cli.creative_button_y_offset, -7);
    assert_eq!(cli.button_corner, ButtonCorner::BottomRight);
}

#[test]
fn neoforge_conditions_eval_correctly_and_fail_closed() {
    let loaded = BTreeSet::from(["ars_nouveau".to_string(), "malum".to_string()]);
    assert!(extensions::eval_conditions(&json!({}), &loaded).unwrap());
    assert!(
        extensions::eval_conditions(
            &json!({"neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "ars_nouveau"}]}),
            &loaded
        )
        .unwrap()
    );
    assert!(
        !extensions::eval_conditions(
            &json!({"neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "missing_mod"}]}),
            &loaded
        )
        .unwrap()
    );
    assert!(
        extensions::eval_conditions(
            &json!({"neoforge:conditions": [{
                "type": "neoforge:and",
                "values": [
                    {"type": "neoforge:true"},
                    {"type": "neoforge:not", "value": {"type": "neoforge:false"}},
                    {"type": "neoforge:or", "values": [
                        {"type": "neoforge:mod_loaded", "modid": "absent"},
                        {"type": "neoforge:mod_loaded", "modid": "minecraft"}
                    ]}
                ]
            }]}),
            &loaded
        )
        .unwrap()
    );
    assert!(
        extensions::eval_conditions(
            &json!({"neoforge:conditions": [{"type": "other:custom"}]}),
            &loaded
        )
        .is_err()
    );
}

#[test]
fn menu_layout_pagination_and_inventory_slot_mapping() {
    let single = MenuLayout::compute(14, 0, 48);
    assert_eq!(single.total_pages, 1);
    assert_eq!(single.page_len, 14);
    assert_eq!(single.total_rows, 3);
    assert_eq!(single.ctrl_start, 18);
    let size = single.total_rows as usize * 9;
    assert_eq!(inventory_slot(size, size as i32), Some(9));
    assert_eq!(inventory_slot(size, size as i32 + 26), Some(35));
    assert_eq!(inventory_slot(size, size as i32 + 27), Some(0));
    assert_eq!(inventory_slot(size, size as i32 + 35), Some(8));
    assert_eq!(inventory_slot(size, 5), None);

    let paged = MenuLayout::compute(60, 1, 48);
    assert_eq!(paged.total_pages, 2);
    assert_eq!(paged.page, 1);
    assert_eq!(paged.start, 45);
    assert_eq!(paged.page_len, 15);
    assert_eq!(paged.total_rows, 3);
    assert_eq!(menu_title(false, 0, 2), "Curios (Page 1/2)");
    assert_eq!(menu_title(true, 1, 2), "Curios - Cosmetics (Page 2/2)");
}

#[test]
fn pre_equip_unequip_rejection_and_ring_duplicate_rules() {
    let defs = merge_slots(
        &[SlotFile {
            namespace: "curios".into(),
            path: "ring".into(),
            replace: false,
            fields: SlotFields {
                size: Some(Size::Set(2)),
                order: Some(160),
                ..Default::default()
            },
            validators: vec!["curios:tag".into()],
        }],
        &[],
        &[],
    );
    let mut inv = Inventory::new(&defs.slots);
    let predicates = Predicates::<(), FakeStack>::default();
    let lesser = FakeStack::new("ars_nouveau:ring_of_lesser_discount");
    let greater = FakeStack::new("ars_nouveau:ring_of_greater_discount");
    let other_ring = FakeStack::new("curios:plain_ring");
    let ring_tags = vec!["curios:ring".to_string()];

    let discount_rings = [
        "ars_nouveau:ring_of_lesser_discount",
        "ars_nouveau:ring_of_greater_discount",
    ];
    let check_equip = |inv: &Inventory<FakeStack>, index: usize, stack: &FakeStack| -> bool {
        let result = SlotResult {
            id: "ring",
            entity: Some(&()),
            index: index as i32,
            cosmetic: false,
            visible: true,
            stack,
            tags: &ring_tags,
        };
        predicates.is_item_valid(
            &result,
            &defs.slots,
            &defs.slots,
            None,
            |_| true,
            |res, initial| {
                if discount_rings.contains(&res.stack.id)
                    && inv
                        .equipped(true)
                        .any(|(_, s)| discount_rings.contains(&s.id))
                {
                    EquipResult::False
                } else {
                    initial
                }
            },
        )
    };

    // First discount ring equips into ring slot 0.
    assert!(check_equip(&inv, 0, &lesser));
    assert!(
        inv.insert("ring", 0, false, lesser.clone(), 1, Mode::Commit, |_, _| true)
            .is_none()
    );
    // Second discount ring is rejected in ring slot 1 by ring duplicate rule.
    assert!(!check_equip(&inv, 1, &greater));
    // Non-discount ring is still allowed in ring slot 1.
    assert!(check_equip(&inv, 1, &other_ring));
    assert!(
        inv.insert("ring", 1, false, other_ring, 1, Mode::Commit, |_, _| true)
            .is_none()
    );

    // Unequip 3-state rules: event FALSE overrides creative; creative bypasses binding; Default checks can_remove.
    let mut bound = FakeStack::new("curios:bound_ring");
    bound.bound = true;
    assert!(!may_remove(
        Some(&bound),
        false,
        |_| EquipResult::Default,
        |s| s.bound,
        |_| true
    ));
    assert!(may_remove(
        Some(&bound),
        true,
        |_| EquipResult::Default,
        |s| s.bound,
        |_| true
    ));
    assert!(!may_remove(
        Some(&bound),
        true,
        |_| EquipResult::False,
        |s| s.bound,
        |_| true
    ));
    assert!(may_remove(
        Some(&bound),
        false,
        |_| EquipResult::True,
        |s| s.bound,
        |_| false
    ));
}

#[test]
fn clear_normal_layer_preserves_inactive_flags_and_cosmetics() {
    let mut inv = Inventory::new(&[slot_def("ring", 2, 0)]);
    let cosmetic = FakeStack::new("cosmetic");
    for cell in &mut inv.groups[0].cells {
        cell.stacks = [Some(FakeStack::new("ring")), Some(cosmetic.clone())];
    }
    inv.flags("ring", 1, false, false);
    assert!(inv.clear_equipped());
    assert!(!inv.clear_equipped());
    for i in 0..2 {
        assert!(inv.get("ring", i, false).is_none());
        assert_eq!(inv.get("ring", i, true), Some(&cosmetic));
        assert_eq!(inv.groups[0].cells[i].active, i == 0);
        assert_eq!(inv.groups[0].cells[i].render, i == 0);
    }
}

#[test]
fn native_edits_keep_original_and_wrapper_snapshots_separate() {
    let entry = attributes::CurioModifierEntry {
        attribute: "minecraft:armor".into(), id: "curios:ring".into(),
        slot: None, amount: 1.0, operation: AttributeOperation::AddValue,
    };
    let mut map = extensions::ModifierMap::new([entry.clone(), entry.clone()]);
    assert_eq!(map.original(), std::slice::from_ref(&entry));
    let mut wrapper = map.entries().to_vec();
    wrapper.clear();
    assert!(!map.insert(entry.clone()));
    assert!(map.remove(&entry.attribute, &entry.id));
    assert!(map.entries().is_empty());
    assert_eq!(map.original(), std::slice::from_ref(&entry));
    assert!(map.insert(entry.clone()));
    assert_eq!(map.into_entries(), vec![entry]);
}

#[test]
fn attribute_modifiers_decode_and_scope_per_slot_index() {
    let tag = Tag::compound([
        ("show_in_tooltip", Tag::Byte(1)),
        (
            "modifiers",
            Tag::List(vec![
                Tag::compound([
                    ("id", Tag::String("ftb:event_item".into())),
                    ("amount", Tag::Double(2.5_f64.to_bits())),
                    ("operation", Tag::String("add_value".into())),
                    ("type", Tag::String("minecraft:generic.max_health".into())),
                    ("slot", Tag::String("stick".into())),
                ]),
                Tag::compound([
                    ("id", Tag::String("ftb:echo_boost".into())),
                    ("amount", Tag::Double(0.15_f64.to_bits())),
                    ("operation", Tag::String("add_multiplied_base".into())),
                    ("type", Tag::String("minecraft:generic.movement_speed".into())),
                    ("slot", Tag::String("player_upgrade".into())),
                ]),
            ]),
        ),
    ]);
    let decoded = attributes::decode_component(&tag).unwrap();
    assert!(decoded.show_in_tooltip);
    assert_eq!(decoded.modifiers.len(), 2);
    assert_eq!(
        decoded.modifiers[0].operation,
        AttributeOperation::AddValue
    );
    assert_eq!(
        decoded.modifiers[1].operation,
        AttributeOperation::AddMultipliedBase
    );
    assert_eq!(
        attributes::scoped_modifier_id("ftb:event_item", "ring", 0)
            .unwrap()
            .to_string(),
        "ftb:event_item_ring_0"
    );
    assert_ne!(
        attributes::scoped_modifier_id("ftb:event_item", "ring", 0),
        attributes::scoped_modifier_id("ftb:event_item", "ring", 1)
    );
}

#[test]
fn client_sync_payload_roundtrip_and_button_rect_visibility() {
    let slot = slot_def("ring", 2, 160);
    let payload = ClientSyncData {
        slots: vec![SyncSlot::from(&slot)],
        player_slots: vec!["ring".into()],
        minimum_columns: 2,
        max_slots_per_page: 36,
    };
    let bytes = encode_payload(&payload, 65_536).unwrap();
    let roundtrip: ClientSyncData = decode_payload(&bytes).unwrap();
    assert_eq!(roundtrip, payload);
    assert_eq!(roundtrip.slots[0].to_slot().id, "ring");

    crate::sync::apply_client_sync(roundtrip);
    let rect = client::button_rect_for("inventory", false, false, [100.0, 50.0, 176.0, 166.0]).unwrap();
    assert_eq!(rect, [126.0, 64.0, 10.0, 10.0]);
    assert!(client::button_rect_for("inventory", true, false, [100.0, 50.0, 176.0, 166.0]).is_none());
    let creative_rect =
        client::button_rect_for("creative", false, false, [100.0, 50.0, 195.0, 136.0]).unwrap();
    assert_eq!(creative_rect, [173.0, 57.0, 10.0, 10.0]);
    crate::sync::reset_client();
    assert!(client::button_rect_for("inventory", false, false, [100.0, 50.0, 176.0, 166.0]).is_none());
}

#[test]
fn curios_hooks_subscribe_all_runtime_paths_and_highest_death_priority() {
    let mod_instance = crate::Curios::default();
    let subs: Vec<Option<usize>> = mod_instance
        .subscribed()
        .iter()
        .map(|h| h.map(|id| id as usize))
        .collect();
    for required in [
        hook_ids::register,
        hook_ids::register_configs,
        hook_ids::config_loading,
        hook_ids::config_reloading,
        hook_ids::config_unloading,
        hook_ids::component_types,
        hook_ids::add_server_reload_listeners,
        hook_ids::tags_updated,
        hook_ids::datapack_sync,
        hook_ids::player_logged_in,
        hook_ids::player_respawned,
        hook_ids::player_clone,
        hook_ids::living_drops,
        hook_ids::entity_tick_listened,
        hook_ids::entity_tick_post,
        hook_ids::player_tick_post,
        hook_ids::server_tick,
        hook_ids::menu_clicked,
        hook_ids::menu_closed,
        hook_ids::right_click_item,
        hook_ids::input_key,
        hook_ids::item_tooltip,
        hook_ids::screen_render_post,
        hook_ids::screen_mouse_button_pressed_pre,
        hook_ids::client_player_logging_out,
        hook_ids::client_disconnecting,
    ] {
        assert!(
            subs.contains(&required.map(|id| id as usize)),
            "missing hook subscription"
        );
    }
    let drops_id = hook_ids::living_drops.map(|id| id as usize);
    let drops_listener = mod_instance
        .listeners()
        .iter()
        .find(|l| l.hook.map(|id| id as usize) == drops_id)
        .expect("living_drops listener");
    assert_eq!(drops_listener.priority, i32::MAX);
    assert!(!drops_listener.receive_cancelled);
}

#[test]
fn builtin_slot_jsons_decode_cleanly() {
    let builtins = [
        ("back", include_bytes!("../data/curios/curios/slots/back.json").as_slice()),
        ("belt", include_bytes!("../data/curios/curios/slots/belt.json").as_slice()),
        ("body", include_bytes!("../data/curios/curios/slots/body.json").as_slice()),
        ("bracelet", include_bytes!("../data/curios/curios/slots/bracelet.json").as_slice()),
        ("charm", include_bytes!("../data/curios/curios/slots/charm.json").as_slice()),
        ("curio", include_bytes!("../data/curios/curios/slots/curio.json").as_slice()),
        ("hands", include_bytes!("../data/curios/curios/slots/hands.json").as_slice()),
        ("head", include_bytes!("../data/curios/curios/slots/head.json").as_slice()),
        ("necklace", include_bytes!("../data/curios/curios/slots/necklace.json").as_slice()),
        ("ring", include_bytes!("../data/curios/curios/slots/ring.json").as_slice()),
    ];
    let mut files = Vec::new();
    for (name, bytes) in builtins {
        let decoded = crate::resources::decode_slot("curios", name, bytes, |_| Ok(true)).unwrap();
        assert!(decoded.diagnostics.is_empty(), "diagnostics for {name}");
        files.push(decoded.file.unwrap());
    }
    let defs = merge_slots(&files, &[], &[]);
    assert_eq!(defs.slots.len(), 10);
    assert_eq!(defs.slots[0].id, "curio");
    assert_eq!(defs.slots[0].order, 20);
}

struct ConfigPhaseHost;
impl mod_api::Host for ConfigPhaseHost {}
impl mod_api::ServerHost for ConfigPhaseHost {}
mod_api::impl_host_areas!(ConfigPhaseHost);
mod_api::impl_server_host_areas!(ConfigPhaseHost, except(config, services));

impl mod_api::prelude::ConfigServerHost for ConfigPhaseHost {
    fn reload_resources(&self) -> &dyn mod_api::ServerReloadResources {
        panic!("mod API reload_resources is unavailable during Config");
    }
}

impl mod_api::prelude::ServicesServerHost for ConfigPhaseHost {
    fn players(&self) -> &dyn mod_api::Players {
        self
    }
}

impl mod_api::Players for ConfigPhaseHost {
    fn server_players(&self) -> Vec<mod_api::PlayerRef> {
        Vec::new()
    }
}

#[test]
fn config_loading_and_empty_broadcast_do_not_touch_reload_resources() {
    let curios = crate::Curios::default();
    let mut host = ConfigPhaseHost;

    // 1. config_loading during Config phase must load server config without calling reload_resources.
    let server_cfg: mod_api::ConfigFile = mod_api::__private::built::ConfigFile {
        mod_id: "curios".into(),
        kind: mod_api::ConfigKind::Server,
        file: "curios-server.toml".into(),
        text: "keepCurios = \"ON\"\n[menu]\nminimumColumns = 3\nmaxSlotsPerPage = 24\n".into(),
    }
    .into();
    let mut load_event = mod_api::ConfigLoadingEvent {
        config: &server_cfg,
    };
    curios.config_loading(mod_api::HostSide::Server(&mut host), &mut load_event);
    let loaded = config::server();
    assert_eq!(loaded.keep_curios, KeepCurios::On);
    assert_eq!(loaded.minimum_columns, 3);
    assert_eq!(loaded.max_slots_per_page, 24);

    // 2. broadcast_all with zero connected players returns early before build_sync_data / reload_resources.
    crate::sync::broadcast_all(&mut host);

    // 3. config_unloading resets server config without calling reload_resources.
    let mut unload_event = mod_api::ConfigUnloadingEvent {
        config: &server_cfg,
    };
    curios.config_unloading(&mut host, &mut unload_event);
    assert_eq!(config::server(), config::ServerConfig::default());
}

struct ReloadingPhaseHost;
impl mod_api::Host for ReloadingPhaseHost {}
impl mod_api::ServerHost for ReloadingPhaseHost {}
mod_api::impl_host_areas!(ReloadingPhaseHost);
mod_api::impl_server_host_areas!(ReloadingPhaseHost, except(config, services));

impl mod_api::prelude::ConfigServerHost for ReloadingPhaseHost {
    fn reload_resources(&self) -> &dyn mod_api::ServerReloadResources {
        panic!("mod API reload_resources is unavailable during Reloading");
    }
}

impl mod_api::prelude::ServicesServerHost for ReloadingPhaseHost {
    fn players(&self) -> &dyn mod_api::Players {
        panic!("mod API players is unavailable during Reloading");
    }
}

#[test]
fn tags_updated_during_reloading_does_not_touch_world_only_apis() {
    let curios = crate::Curios::default();

    let mut config_host = ConfigPhaseHost;
    let mut startup_event = mod_api::TagsUpdatedEvent {
        cause: mod_api::TagsUpdateCause::ServerDataLoad { reload: false },
    };
    curios.tags_updated(mod_api::HostSide::Server(&mut config_host), &mut startup_event);

    let mut reloading_host = ReloadingPhaseHost;
    let mut initial_load = mod_api::TagsUpdatedEvent {
        cause: mod_api::TagsUpdateCause::ServerDataLoad { reload: false },
    };
    curios.tags_updated(mod_api::HostSide::Server(&mut reloading_host), &mut initial_load);

    let mut live_reload = mod_api::TagsUpdatedEvent {
        cause: mod_api::TagsUpdateCause::ServerDataLoad { reload: true },
    };
    curios.tags_updated(mod_api::HostSide::Server(&mut reloading_host), &mut live_reload);
}
