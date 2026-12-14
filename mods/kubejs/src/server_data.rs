//! Temporary input for server reload listeners, independent of recipe edits.
//! The game constructs the context and immediately calls prepare on its owning
//! thread. Only the selected loose files of that listener have editable paths.
use crate::data_pack::{self, ServerDataFile};
use mod_api::Identifier;
use std::{cell::RefCell, collections::BTreeMap, path::{Path, PathBuf}};

#[derive(Default)]
struct Input {
    files: Vec<ServerDataFile>,
    archives: Vec<(String, PathBuf)>,
    listener: String,
    selected: BTreeMap<Identifier, PathBuf>,
}
thread_local! {
    static INPUT: RefCell<Input> = RefCell::new(Input::default());
}

pub(crate) fn clear() {
    INPUT.with(|slot| *slot.borrow_mut() = Input::default());
}

pub(crate) fn load(root: &Path) {
    match data_pack::server_archives(root) {
        Ok(packs) => INPUT.with(|slot| slot.borrow_mut().archives = packs),
        Err(e) => eprintln!("[KubeJS] {}: {e}", root.join("kubejs/data").display()),
    }
    match data_pack::server_files(root) {
        Ok(files) => INPUT.with(|slot| slot.borrow_mut().files = files),
        Err(e) => eprintln!("[KubeJS] {}: {e}", root.join("kubejs/data").display()),
    }
}

pub fn archives() -> Vec<(String, PathBuf)> {
    INPUT.with(|slot| slot.borrow().archives.clone())
}

/// ServerScriptManager computes both indices *before* inserting BEFORE_MODS.
/// Thus the last FilePackResources (or the last original if there is none)
/// and everything after it remain above the disk pack. Horizon folds vanilla
/// and installed mod data into one base, always below these loose resources.
pub fn insertion_index(count: usize, vanilla: bool, last_archive: Option<usize>) -> usize {
    last_archive.unwrap_or_else(|| count.saturating_sub(1)).max(usize::from(vanilla)).min(count)
}

/// The native adapter supplies the game's own converter. No suffix or mod
/// namespace is inferred here. Check higher layers by path, never by bytes.
pub fn for_listener(
    listener: &Identifier,
    mut convert: impl FnMut(&str) -> Option<Identifier>,
    mut overridden: impl FnMut(&str) -> bool,
) -> BTreeMap<String, Vec<u8>> {
    INPUT.with(|slot| {
        let mut input = slot.borrow_mut();
        let Input { files, selected, listener: active, .. } = &mut *input;
        *active = listener.to_string();
        selected.clear();
        let mut result = BTreeMap::new();
        for file in files {
            let relative = format!("{}/{}", file.namespace, file.path);
            let Some(id) = convert(&relative) else { continue };
            let path = format!("data/{relative}");
            if !overridden(&path) {
                selected.insert(id, file.source.clone());
            }
            result.insert(path, file.bytes.clone());
        }
        result
    })
}

/// During prepare only. Later consumers retain their own published metadata.
pub fn loose_source(listener: &str, id: &Identifier) -> Option<PathBuf> {
    INPUT.with(|slot| {
        let input = slot.borrow();
        if input.listener != listener { return None; }
        input.selected.get(id).cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_indices_precede_the_final_archive_or_last_pack() {
        assert_eq!(insertion_index(0, false, None), 0);
        assert_eq!(insertion_index(1, true, None), 1);
        assert_eq!(insertion_index(3, true, None), 2);
        assert_eq!(insertion_index(4, true, Some(1)), 1);
    }

    #[test]
    fn editable_only_for_the_winning_file_during_its_listener() {
        let key = Identifier::parse("test:machine").unwrap();
        let id = Identifier::parse("example:press").unwrap();
        let path = PathBuf::from("machine/press.json");
        INPUT.with(|slot| slot.borrow_mut().files.push(ServerDataFile {
            namespace: "example".into(), path: "machine/press.json".into(),
            bytes: b"{}".to_vec(), source: path.clone(),
        }));
        let convert = |p: &str| (p == "example/machine/press.json").then(|| id.clone());
        let file = "data/example/machine/press.json";
        assert_eq!(for_listener(&key, convert, |_| false)[file], b"{}");
        assert_eq!(loose_source("test:machine", &id), Some(path));
        assert!(loose_source("test:recipes", &id).is_none());
        // Both layers must still reach the game even if their bytes match.
        assert_eq!(for_listener(&key, convert, |p| p == file)[file], b"{}");
        assert!(loose_source("test:machine", &id).is_none());
        clear();
    }
}
