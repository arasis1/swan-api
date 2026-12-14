//! Server side of RecipeViewerData.collect and the connection-local view of
//! its two supported removal lists. The packet format is for Rust peers.
use crate::recipes::viewer_entries::ItemFilter;
use mod_api::{Identifier, PayloadCodec, PayloadDecodeError, PayloadEncodeError,
    PayloadReader, PayloadWriter, PAYLOAD_DECODE_BUDGET, PAYLOAD_MAX_LIST_ENTRIES,
    serde_json::Value};
use std::{collections::BTreeSet, sync::{Arc, Mutex}};

#[derive(Clone, Default)]
pub struct Removals {
    categories: Arc<BTreeSet<String>>,
    items: Arc<[ItemFilter]>,
}

impl Removals {
    pub fn hides_category(&self, id: &str) -> bool {
        self.categories.contains(id)
    }

    /// Pass resolved stack components, including the item's defaults.
    pub fn hides_item(&self, id: &str, components: &Value) -> bool {
        self.items.iter().any(|entry| entry.matches(id, components))
    }

    pub(crate) fn from_snapshot(snapshot: &crate::level_calls::Snapshot) -> Self {
        Self {
            categories: snapshot.removed_categories.clone(),
            items: snapshot.removed_item_entries.clone(),
        }
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, PayloadEncodeError> {
        let mut out = PayloadWriter::new(PAYLOAD_DECODE_BUDGET);
        let categories: Vec<_> = self.categories.iter().cloned().collect();
        categories.encode(&mut out);
        out.list(&self.items, PAYLOAD_MAX_LIST_ENTRIES, |w, entry| entry.encode(w));
        out.finish()
    }

    fn decode(bytes: &[u8]) -> Result<Self, PayloadDecodeError> {
        let mut input = PayloadReader::new(bytes);
        let categories = Vec::<String>::decode(&mut input)?;
        if categories.iter().any(|id| Identifier::parse(id).is_err()) {
            return Err(PayloadDecodeError::InvalidValue);
        }
        let items = Vec::<ItemFilter>::decode(&mut input)?;
        input.finish()?;
        Ok(Self { categories: Arc::new(categories.into_iter().collect()), items: items.into() })
    }
}

// KubeSessionData belongs to the connection. It survives a dimension change.
// Never consult the server's LIVE snapshot on an integrated client.
static REMOTE: Mutex<Option<Removals>> = Mutex::new(None);

/// Capture once per viewer refresh. Client-script removals are applied separately.
pub fn remote() -> Option<Removals> {
    REMOTE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn receive(bytes: &[u8]) -> Result<(), PayloadDecodeError> {
    let next = Removals::decode(bytes)?;
    let present = !next.items.is_empty() || !next.categories.is_empty();
    *REMOTE.lock().unwrap_or_else(|e| e.into_inner()) = present.then_some(next);
    #[cfg(feature = "jei")]
    jei::request_refresh();
    Ok(())
}

pub(crate) fn disconnect() {
    let _previous = REMOTE.lock().unwrap_or_else(|e| e.into_inner()).take();
    #[cfg(feature = "jei")]
    if _previous.is_some() { jei::request_refresh(); }
}
