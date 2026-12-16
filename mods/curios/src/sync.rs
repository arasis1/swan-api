//! Client/server synchronization for Curios slot definitions, player slot
//! assignments, server menu limits, and synced `curios:inventory` attachments.
use crate::{
    config,
    equipment::Inventory,
    lifetime, reload,
    slots::{
        DropRule, Slot,
        validation::{Predicates, SlotResult},
    },
};
use mod_api::{
    ClientHost, EntityRef, Holder, Host, ItemStack, PayloadBytes, PayloadCodec, PayloadId,
    PlayerRef, ServerHost, encode_payload,
};
use std::sync::RwLock;

pub const SYNC_CHANNEL: &str = "curios:sync_data";
pub const MODIFIERS: &str = "curios:sync_modifiers";

// Inventory contents travel via the synced attachment. The packet preserves
// the per-tick update set even when two capacities round to the same integer.
#[derive(PayloadCodec)]
pub(crate) struct ModifierUpdates {
    pub entity: i32,
    pub types: Vec<String>,
}

pub(crate) fn send_updates(host: &mut dyn ServerHost, wearer: EntityRef, types: Vec<String>) {
    let packet = ModifierUpdates { entity: wearer.id() as i32, types };
    let Ok(bytes) = encode_payload(&packet, 1_048_576) else { return };
    let mut players = wearer.trackers(host).unwrap_or_default();
    if let Some(player) = host.players().server_players().into_iter().find(|p| p.entity() == wearer)
        && !players.contains(&player) {
        players.push(player);
    }
    for player in players {
        let _ = player.send_payload(host, &PayloadId(MODIFIERS.into()), PayloadBytes(bytes.clone()));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PayloadCodec)]
pub struct SyncSlot {
    pub id: String,
    pub size: i32,
    pub order: i32,
    pub icon: String,
    pub use_native_gui: bool,
    pub add_cosmetic: bool,
    pub render_toggle: bool,
    pub validators: Vec<String>,
}

impl From<&Slot> for SyncSlot {
    fn from(slot: &Slot) -> Self {
        Self {
            id: slot.id.clone(),
            size: slot.size,
            order: slot.order,
            icon: slot.icon.clone(),
            use_native_gui: slot.use_native_gui,
            add_cosmetic: slot.add_cosmetic,
            render_toggle: slot.render_toggle,
            validators: slot.validators.iter().cloned().collect(),
        }
    }
}

impl SyncSlot {
    pub fn to_slot(&self) -> Slot {
        Slot {
            id: self.id.clone(),
            size: self.size,
            order: self.order,
            icon: self.icon.clone(),
            drop_rule: DropRule::Default,
            use_native_gui: self.use_native_gui,
            add_cosmetic: self.add_cosmetic,
            render_toggle: self.render_toggle,
            validators: self.validators.iter().cloned().collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PayloadCodec)]
pub struct ClientSyncData {
    pub slots: Vec<SyncSlot>,
    pub player_slots: Vec<String>,
    pub minimum_columns: i32,
    pub max_slots_per_page: i32,
}

impl Default for ClientSyncData {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            player_slots: Vec::new(),
            minimum_columns: 1,
            max_slots_per_page: 48,
        }
    }
}

static CLIENT_DATA: RwLock<ClientSyncData> = RwLock::new(ClientSyncData {
    slots: Vec::new(),
    player_slots: Vec::new(),
    minimum_columns: 1,
    max_slots_per_page: 48,
});

pub fn apply_client_sync(data: ClientSyncData) {
    *CLIENT_DATA.write().unwrap() = data;
}

pub fn reset_client() {
    *CLIENT_DATA.write().unwrap() = ClientSyncData::default();
}

pub fn client_data() -> ClientSyncData {
    CLIENT_DATA.read().unwrap().clone()
}

pub fn build_sync_data(host: &dyn ServerHost) -> Option<ClientSyncData> {
    let generation = reload::current(host).ok()?;
    let server = config::server();
    let slots = generation.definitions.slots.iter().map(SyncSlot::from).collect();
    let player_slots = generation
        .assignments
        .by_entity
        .get("minecraft:player")
        .cloned()
        .unwrap_or_default();
    Some(ClientSyncData {
        slots,
        player_slots,
        minimum_columns: server.minimum_columns as i32,
        max_slots_per_page: server.max_slots_per_page as i32,
    })
}

pub fn send_to_player(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(data) = build_sync_data(host) else {
        return;
    };
    let Ok(bytes) = encode_payload(&data, 1_048_576) else {
        return;
    };
    let _ = player.send_payload(host, &PayloadId(SYNC_CHANNEL.into()), PayloadBytes(bytes));
}

pub fn broadcast_all(host: &mut dyn ServerHost) {
    let players = host.players().server_players();
    if players.is_empty() {
        return;
    }
    let Some(data) = build_sync_data(host) else {
        return;
    };
    let Ok(bytes) = encode_payload(&data, 1_048_576) else {
        return;
    };
    let channel = PayloadId(SYNC_CHANNEL.into());
    for player in players {
        let _ = player.send_payload(host, &channel, PayloadBytes(bytes.clone()));
    }
}

pub fn client_player_slots() -> Vec<Slot> {
    let data = client_data();
    data.slots
        .iter()
        .filter(|s| data.player_slots.contains(&s.id))
        .map(SyncSlot::to_slot)
        .collect()
}

pub fn client_all_slots() -> Vec<Slot> {
    client_data().slots.iter().map(SyncSlot::to_slot).collect()
}

/// Read the synced Curios inventory snapshot on the client from the `curios:inventory`
/// attachment (`sync: true`).
pub fn client_inventory(host: &mut dyn ClientHost, holder: Holder) -> Option<Inventory<ItemStack>> {
    let saved = lifetime::client_saved(host, holder)?;
    let slots = match holder {
        Holder::Player(_) => client_player_slots(),
        _ => client_all_slots(),
    };
    Inventory::load_nbt(host, &slots, &saved, |_, _| true)
        .ok()
        .map(|restored| restored.inventory)
}

pub fn item_tags(host: &dyn Host, stack: &ItemStack) -> Vec<String> {
    let service = host.tags();
    service
        .item_tags(stack.item())
        .and_then(|keys| {
            keys.into_iter()
                .map(|k| service.name(k).map(|id| id.to_string()))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default()
}

/// Returns the player-assigned slots that accept `stack` on the client.
pub fn matching_player_slots(
    host: &dyn Host,
    wearer: Option<&EntityRef>,
    stack: &ItemStack,
) -> Vec<Slot> {
    let all = client_all_slots();
    let assigned = client_player_slots();
    if assigned.is_empty() {
        return Vec::new();
    }
    let tags = item_tags(host, stack);
    let mut predicates: Predicates<'_, EntityRef, ItemStack> = Predicates::default();
    crate::extensions::apply_predicates(host, &mut predicates);
    let has_curio = crate::extensions::has_any_curio(host, stack);
    assigned
        .into_iter()
        .filter(|slot| {
            let result = SlotResult {
                id: &slot.id,
                entity: wearer,
                index: 0,
                cosmetic: false,
                visible: true,
                stack,
                tags: &tags,
            };
            predicates.is_stack_valid(&result, std::slice::from_ref(slot), &all, has_curio)
        })
        .collect()
}
