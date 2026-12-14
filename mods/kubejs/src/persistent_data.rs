//! Server-thread state shared by server.persistentData and level.persistentData.
use mod_api::{Compound, Tag};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

#[path = "persistent_data/inventory.rs"]
mod inventory;
pub(crate) use inventory::has_pending;
pub use inventory::{CapturedInventory, RestoreEvent, capture_inventory, restore_captured_inventory};

type Reader = fn(&Path) -> Result<Compound, String>;
type Writer = fn(&Path, Compound) -> Result<(), String>;

struct World {
    file: PathBuf,
    root: Compound,
    inventories: Compound,
    write: Writer,
    pending: Option<JoinHandle<()>>,
}

thread_local! {
    static OPEN: RefCell<Option<(PathBuf, Reader, Writer)>> = const { RefCell::new(None) };
    static WORLD: RefCell<Option<World>> = const { RefCell::new(None) };
}

// The native config hook has the save root before the host exposes world_dir().
pub fn prepare(world: &Path, read: Reader, write: Writer) {
    stop();
    OPEN.set(Some((world.join("kubejs_persistent_data.nbt"), read, write)));
}

pub(crate) fn start() {
    let Some((file, read, write)) = OPEN.take() else {
        eprintln!("[kubejs] missing persistent data world path");
        return;
    };
    let mut root = match read(&file) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("[kubejs] cannot load persistent data: {error}");
            return;
        }
    };
    let Some(inventories) = inventory::load(&mut root) else {
        eprintln!("[kubejs] invalid captured inventory map, persistent data file left untouched");
        return;
    };
    WORLD.set(Some(World { file, root, inventories, write, pending: None }));
}

/// Read the live server compound, including any previously accessed dimensions.
pub fn server<R>(read: impl FnOnce(&Compound) -> R) -> Result<R, &'static str> {
    WORLD.with(|cell| {
        let state = cell.try_borrow().map_err(|_| "persistent data already borrowed")?;
        Ok(read(&state.as_ref().ok_or("persistent data unavailable")?.root))
    })
}

/// Use the level's full dimension ID. First access also installs an empty compound
/// when getCompound would return a new tag for a missing or non-compound key.
pub fn level<R>(dimension: &str, edit: impl FnOnce(&mut Compound) -> R) -> Result<R, &'static str> {
    if dimension == inventory::KEY {
        return Err("reserved inventory key");
    }
    WORLD.with(|cell| {
        let mut state = cell.try_borrow_mut().map_err(|_| "persistent data already borrowed")?;
        let root = &mut state.as_mut().ok_or("persistent data unavailable")?.root;
        let tag = root.entry(dimension.into()).or_insert(Tag::End);
        if !matches!(tag, Tag::Compound(_)) {
            *tag = Tag::Compound(Compound::new());
        }
        let Tag::Compound(data) = tag else { unreachable!() };
        Ok(edit(data))
    })
}

impl World {
    fn finish(&mut self) {
        if let Some(job) = self.pending.take() && job.join().is_err() {
            eprintln!("[kubejs] persistent data writer panicked");
        }
    }
}

pub(crate) fn save(dimension: &str) {
    if dimension != "minecraft:overworld" {
        return;
    }
    WORLD.with_borrow_mut(|state| {
        let Some(world) = state else { return };
        world.finish();
        let (file, mut snapshot, write) = (world.file.clone(), world.root.clone(), world.write);
        if !world.inventories.is_empty() {
            snapshot.insert(inventory::KEY.into(), Tag::Compound(world.inventories.clone()));
        }
        match std::thread::Builder::new().spawn(move || {
            if let Err(error) = write(&file, snapshot) {
                eprintln!("[kubejs] cannot save persistent data: {error}");
            }
        }) {
            Ok(job) => world.pending = Some(job),
            Err(error) => eprintln!("[kubejs] cannot start persistent data writer: {error}"),
        }
    });
}

pub(crate) fn stop() {
    OPEN.take();
    if let Some(mut world) = WORLD.take() {
        world.finish();
    }
}
