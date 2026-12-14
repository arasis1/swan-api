//! KubeJS 2101.7.2-build.381 optional clientbound stage and server data channels.
use crate::{client, codec};
use mod_api::*;
use std::sync::Arc;

const FULL: &str = "kubejs:sync_stages";
const ADD: &str = "kubejs:add_stage";
const REMOVE: &str = "kubejs:remove_stage";
const SERVER_DATA: &str = "kubejs:sync_server_data";

enum Update {
    ServerData,
    Full,
    Change(bool),
}

impl IPayloadHandler for Update {
    fn handle(&self, bytes: PayloadBytes, ctx: &mut dyn IPayloadContext)
        -> Result<(), PayloadHandleError>
    {
        let host = ctx.client_host().map_err(|e| PayloadHandleError::Failed(format!("{e:?}")))?;
        match self {
            Self::ServerData => crate::viewer::receive(&bytes.0)
                .map_err(|e| PayloadHandleError::Failed(format!("{e:?}")))?,
            Self::Full => {
                let keys = codec::decode_full(&bytes).map_err(PayloadHandleError::Failed)?;
                client::replace(host, keys);
            }
            Self::Change(added) => {
                let (id, key) = codec::decode_change(&bytes).map_err(PayloadHandleError::Failed)?;
                client::change(host, id, key, *added);
            }
        }
        Ok(())
    }
}

pub(crate) fn register(r: &mut dyn Registrar) {
    r.payload_handlers().registrar("1").optional().executes_on(HandlerThread::Main)
        .play_to_client(PayloadId(SERVER_DATA.into()), Some(Arc::new(Update::ServerData)))
        .play_to_client(PayloadId(FULL.into()), Some(Arc::new(Update::Full)))
        .play_to_client(PayloadId(ADD.into()), Some(Arc::new(Update::Change(true))))
        .play_to_client(PayloadId(REMOVE.into()), Some(Arc::new(Update::Change(false))));
}

// A missing optional channel is normal. A refused packet is not an instruction
// to repeat the stage mutation or to undo a successful change on the server.
fn report(outcome: Result<PayloadAccepted, PayloadSendError>) {
    match outcome {
        Ok(_) | Err(PayloadSendError::UnsupportedPeer(_)) => {}
        Err(error) => eprintln!("KubeJS: clientbound payload refused: {error:?}"),
    }
}

// OnDatapackSyncEvent is scoped to the recipient, on join and on /reload.
// Send even an empty published view so old removals cannot survive a reload.
pub(crate) fn send_server_data(host: &mut dyn ServerHost, player: PlayerRef) {
    let Some(data) = crate::level_calls::viewer_removals() else { return };
    match data.encode() {
        Ok(body) => report(player.send_payload(host, &PayloadId(SERVER_DATA.into()), PayloadBytes(body))),
        Err(error) => eprintln!("KubeJS: server data encoding failed: {error:?}"),
    }
}

pub(crate) fn send_full(host: &mut dyn ServerHost, player: PlayerRef, keys: Vec<String>) {
    match codec::encode_full(&keys) {
        Ok(body) => report(player.send_payload(host, &PayloadId(FULL.into()), body)),
        Err(error) => eprintln!("KubeJS: stage list encoding failed: {error}"),
    }
}

pub(crate) fn send_change(host: &mut dyn ServerHost, id: u128, key: &str, added: bool) {
    let channel = if added { ADD } else { REMOVE };
    let body = match codec::encode_change(id, key) {
        Ok(body) => body,
        Err(error) => {
            eprintln!("KubeJS: stage change encoding failed: {error}");
            return;
        }
    };
    let players = host.players().server_players();
    for outcome in host.send_payload_to_players(&players, &PayloadId(channel.into()), body) {
        report(outcome);
    }
}
