//! KubeJS 2101.7.2-build.381, KubeFileResourcePack(SERVER_DATA).
//! ServerScriptManager.createPackResources inserts file packs at the original
//! findAfterModsIndex + 3, after AFTER_MODS. Root .zip packs (case-insensitive
//! ID order) precede this directory pack. LAST is appended to the whole list.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// packId(), distinct from location().id() ("kubejs").
pub const PACK_ID: &str = "KubeJS File Resource Pack [data]";

#[derive(Debug)]
pub struct ServerDataFile {
    pub namespace: String,
    /// Lowercase, slash-separated path under the namespace, including extension.
    pub path: String,
    pub bytes: Vec<u8>,
    /// Resolved absolute path, retaining the actual filename case.
    pub source: PathBuf,
}

fn data_root(instance_root: &Path) -> io::Result<Option<PathBuf>> {
    let instance = instance_root.canonicalize()?;
    let mut root = instance.clone();
    for part in ["kubejs", "data"] {
        let Some(dir) = confined(&instance, &root.join(part))? else {
            return Ok(None);
        };
        root = dir;
    }
    Ok(Some(root))
}

/// scanAndLoad uses the original filename as packId, including ".zip".
/// Only the separate KnownPack identifier is sanitized. No archive is opened.
pub fn server_archives(instance_root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut packs = Vec::new();
    let Some(root) = data_root(instance_root)? else {
        return Ok(packs);
    };
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.as_encoded_bytes().ends_with(b".zip") {
            continue;
        }
        let Some(source) = confined(&root, &entry.path())? else { continue };
        if source.is_file() {
            let id = name.into_string().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "non-Unicode KubeJS archive ID")
            })?;
            packs.push((id, source));
        }
    }
    // Stable like Java List.sort with String.compareToIgnoreCase.
    packs.sort_by(|(a, _), (b, _)| {
        a.chars().map(ignore_case).cmp(b.chars().map(ignore_case))
    });
    Ok(packs)
}

// Character.toLowerCase(Character.toUpperCase(c)) uses single code points.
fn ignore_case(c: char) -> char {
    let mut upper = c.to_uppercase();
    let first = upper.next().unwrap();
    let simple = if upper.next().is_none() { first } else { c };
    simple.to_lowercase().next().unwrap()
}

/// Fresh snapshot of loose files only. Does not merge packs or synthesize
/// root metadata, the reload marker, or script-generated resources.
pub fn server_files(instance_root: &Path) -> io::Result<Vec<ServerDataFile>> {
    let Some(root) = data_root(instance_root)? else {
        return Ok(Vec::new());
    };

    let mut files = BTreeMap::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let Some(dir) = confined(&root, &entry.path())? else { continue };
        if !dir.is_dir() {
            continue;
        }
        let namespace = entry.file_name().to_string_lossy().into_owned();
        if !walk(&root, &dir, &namespace, "", &mut files)? {
            break;
        }
    }
    Ok(files.into_values().collect())
}

fn confined(root: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    match path.canonicalize() {
        Ok(real) => Ok(real.starts_with(root).then_some(real)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn valid(c: u8) -> bool {
    matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.')
}

fn hidden(entry: &fs::DirEntry) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok(entry.metadata()?.file_attributes() & 0x2 != 0)
    }
    #[cfg(not(windows))]
    {
        Ok(entry.file_name().to_string_lossy().starts_with('.'))
    }
}

// Files.walk does not descend through directory links. A regular file link
// may still be readable, so resolve its target before opening it.
fn walk(
    root: &Path,
    dir: &Path,
    namespace: &str,
    prefix: &str,
    files: &mut BTreeMap<String, ServerDataFile>,
) -> io::Result<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let path = format!("{prefix}{name}");
        let Some(source) = confined(root, &entry.path())? else { continue };
        if entry.file_type()?.is_dir() {
            if !walk(root, &source, namespace, &format!("{path}/"), files)? {
                return Ok(false);
            }
            continue;
        }
        if !source.is_file() || name.ends_with(".zip")
            || matches!(name.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini")
            || hidden(&entry)?
        {
            continue;
        }
        let mut file = match fs::File::open(&source) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
            Err(e) => return Err(e),
        };
        // getGenerated catches ResourceLocation errors outside both loops,
        // keeping only entries already visited in filesystem order.
        if !namespace.bytes().all(valid) || !path.bytes().all(|c| valid(c) || c == b'/') {
            eprintln!("{PACK_ID}: invalid resource {namespace}:{path}, stopping scan");
            return Ok(false);
        }
        if namespace == "kubejs" && path == "__internal.reload" {
            continue;
        }
        let mut bytes = Vec::new();
        if let Err(e) = file.read_to_end(&mut bytes) {
            eprintln!("{}: {e}", source.display());
            bytes.clear();
        }
        files.insert(format!("{namespace}:{path}"), ServerDataFile {
            namespace: namespace.to_owned(),
            path,
            bytes,
            source,
        });
    }
    Ok(true)
}
