//! Random growth for owner blocks whose writes must be bracketed by CropGrow.
use mod_api::{BlockState, LevelWriteHost};
use std::sync::RwLock;

#[derive(Clone, Copy)]
pub struct Crop {
    /// Check eligibility and consume the normal roll. None skips even Pre.
    pub roll: fn(&mut dyn LevelWriteHost, [i32; 3], BlockState) -> Option<bool>,
    /// Finish all writes synchronously using the state passed to Pre.
    pub grow: fn(&mut dyn LevelWriteHost, [i32; 3], BlockState),
}

static CROPS: RwLock<Vec<(&'static str, Crop)>> = RwLock::new(Vec::new());

/// Register once with the owning block. This replaces its random growth
/// implementation only. Do not also grow it from BlockPart::random_tick.
pub fn register(block: &'static str, crop: Crop) -> Result<(), &'static str> {
    let mut crops = CROPS.write().unwrap();
    if crops.iter().any(|(id, _)| *id == block) {
        return Err("crop already has a random growth owner");
    }
    crops.push((block, crop));
    Ok(())
}

/// Copy out before entering any mod or performing reentrant world writes.
#[doc(hidden)]
pub fn owner(block: &str) -> Option<Crop> {
    CROPS.read().unwrap().iter().find(|(id, _)| *id == block).map(|(_, crop)| *crop)
}
