use mod_api::{
    AddServerReloadListenersEvent, DataPackFilesEvent, FileToIdConverter, Identifier,
    InstanceDirectory, RegistrationContext, ReloadApply, ReloadResourceError,
    ServerReloadContext, ServerReloadListener,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use crate::{item_modification, recipe_providers::{Active, Table}, recipes::{Edit, Globals, ServerRecipeIds, filter::{Candidate, State}}};

type Files = Vec<(String, Vec<u8>)>;

// Any namespace owner may be first in Hooks::items. Share the same pending
// scripts until finish_startup takes them, without a second read or parse.
static ITEM_INPUT: OnceLock<Arc<Mutex<Option<Vec<Script>>>>> = OnceLock::new();

mod inputs;
pub(crate) mod scripts;
use scripts::ScriptKind;
pub(crate) mod publish;
use publish::Addition;
#[cfg(test)]
mod input_tests;
#[cfg(test)]
mod publication_tests;

#[derive(Default)]
struct Published {
    originals: Files,
    added: Arc<Files>,
    queue: Vec<publish::LogEntry>,
    snapshot: crate::level_calls::Snapshot,
}

#[derive(Clone, Default)]
pub(crate) struct RecipeFiles {
    root: Arc<OnceLock<Result<PathBuf, String>>>,
    live: Arc<Mutex<Published>>,
    startup: Arc<OnceLock<Result<crate::recipes::Globals, String>>>,
    pending_startup: Arc<Mutex<Option<Vec<Script>>>>,
    providers: Active,
    item_ids: Option<Arc<[String]>>,
    block_ids: Option<Arc<[String]>>,
    loaded: Arc<OnceLock<std::collections::HashSet<String>>>,
    dispatch_order: Arc<OnceLock<Vec<String>>>,
    physical_client: Arc<OnceLock<bool>>,
    log: Arc<OnceLock<crate::recipe_log::RecipeLog>>,
}

fn instance(ctx: &RegistrationContext) -> Result<PathBuf, String> {
    match ctx.instance_dir().map_err(|e| format!("instance_dir:1: {e:?}"))? {
        #[cfg(windows)]
        InstanceDirectory::Windows(units) => {
            use std::os::windows::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_wide(units).into())
        }
        #[cfg(unix)]
        InstanceDirectory::Unix(bytes) => {
            use std::os::unix::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_vec(bytes.clone()).into())
        }
        _ => Err("instance_dir:1: incompatible host path encoding".into()),
    }
}

fn listener_id() -> Identifier {
    Identifier::parse("kubejs:recipe_files").expect("static KubeJS listener id")
}

impl RecipeFiles {
    #[cfg(feature = "jei")]
    pub(crate) fn client_removals(&self) -> Result<crate::viewer::Removals, String> {
        let root = self.root.get().ok_or("missing instance")?.as_ref().map_err(String::clone)?;
        let mut scripts = Vec::new();
        for file in read_scripts(root, self.loaded.get(), ScriptKind::Client, true)? {
            if let Some(file) = inputs::client_viewer(file)? { scripts.push(file); }
        }
        // Only projected viewer callbacks, with no server providers or publication.
        let empty = Active::default();
        let view = compile_with_startup(scripts, empty.table(None)?, Default::default())?;
        Ok(crate::viewer::Removals::from_snapshot(&view.snapshot))
    }

    pub(crate) fn register(&self, ctx: &RegistrationContext) {
        self.dispatch_order.get_or_init(|| ctx.mods().ids().map(str::to_owned).collect());
        let loaded = self.loaded.get_or_init(|| scripts::loaded_mods(ctx));
        let client = *self.physical_client.get_or_init(|| ctx.dist() == mod_api::Dist::Client);
        let files = self.root.get_or_init(|| instance(ctx)).as_ref().map_err(String::clone)
            .and_then(|root| startup_scripts(root, loaded, client));
        let files = match files {
            Ok(files) => files,
            Err(reason) => {
                ctx.refuse(&reason);
                return;
            }
        };
        if let Err(reason) = crate::FLUIDS.get_or_init(|| startup_fluids(&files)) {
            ctx.refuse(reason);
            return;
        }
        crate::block_content::collect(files.iter().map(|f| (f.location.as_str(), f.source.as_str())));
        *self.pending_startup.lock().unwrap() = Some(files);
        ITEM_INPUT.get_or_init(|| self.pending_startup.clone());
    }

    pub(crate) fn item_rows(ctx: &RegistrationContext) -> &'static [crate::StartupItem] {
        let Some(input) = ITEM_INPUT.get() else { return &[] };
        crate::ITEMS.get_or_init(|| {
            let files = input.lock().unwrap();
            let rows = startup_items(files.as_deref().unwrap_or_default(), |msg| eprintln!("[KubeJS] {msg}"));
            for row in &rows {
                if row.owned_by("kubejs", ctx.mods().get("kubejs").into_iter().flat_map(|m| m.namespaces())) {
                    continue;
                }
                let owner = ctx.mods().iter().find(|m| row.owned_by(m.id(), m.namespaces()));
                eprintln!("[KubeJS] {}:{}: {} requires owner publication ({})",
                    row.location, row.line, row.id, owner.map_or("namespace not loaded", |m| m.id()));
            }
            rows
        })
    }

    pub(crate) fn finish_startup(&self) -> item_modification::Changes {
        let Some(files) = self.pending_startup.lock().unwrap().take() else { return Default::default() };
        let loaded = self.loaded.get().expect("startup files require a loaded mod inventory");
        let (globals, changes) = compile_startup(&files, loaded, |msg| eprintln!("[KubeJS] {msg}"));
        if self.physical_client.get() == Some(&true) {
            if let Some(Ok(root)) = self.root.get() {
                NAME_LANG.get_or_init(|| (root.clone(), changes.name_keys()));
            }
        }
        // Keep global parse failures at server reload admission.
        self.startup.get_or_init(|| globals);
        changes
    }

    pub(crate) fn load_server_data(&self) {
        if let Some(Ok(root)) = self.root.get() {
            crate::server_data::load(root);
        }
    }

    pub(crate) fn listeners(&self, host: &dyn mod_api::Host, e: &mut AddServerReloadListenersEvent<'_>) {
        // Registration is complete here. Keep one immutable inventory per reload,
        // including block items, without holding a host borrow through prepare.
        let keys = host.item_keys();
        let item_ids = (!keys.is_empty()).then(|| keys.into_iter()
            .map(|key| key.id(host).to_string()).filter(|id| id != "minecraft:air").collect());
        let block_ids = Some(host.block_keys().into_iter().map(|key| key.id(host).to_string()).collect());
        e.listeners.add_listener(
            listener_id(),
            FileToIdConverter::json("recipe").expect("static recipe converter"),
            Arc::new(Self { providers: Active::for_host(host), item_ids, block_ids, ..self.clone() }),
        ).expect("duplicate kubejs:recipe_files reload listener");
    }

    pub(crate) fn contribute(&self, e: &mut DataPackFilesEvent<'_>) {
        let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        e.files.extend(live.originals.iter().chain(live.added.iter()).cloned());
    }

    pub(crate) fn report(&self, host: mod_api::HostSide<'_>, event: &mod_api::TagsUpdatedEvent) {
        if !matches!(event.cause, mod_api::TagsUpdateCause::ServerDataLoad { .. }) {
            return;
        }
        let Some(Ok(root)) = self.root.get() else { return };
        let files = self.live.lock().unwrap_or_else(|p| p.into_inner());
        if files.queue.is_empty() {
            return;
        }
        let log = self.log.get_or_init(|| {
            crate::recipe_log::RecipeLog::load(root, crate::properties::read_bool)
                .unwrap_or_else(|error| {
                    eprintln!("[KubeJS] {error}. Recipe debug logging disabled");
                    Default::default()
                })
        });
        log.tags_updated(host, event, &files.log_entries(), |line| eprintln!("[KubeJS] {line}"));
    }

    fn stage(&self, ctx: &ServerReloadContext) -> Result<Box<dyn ReloadApply>, String> {
        let root = self.root.get().ok_or("instance_dir:1: missing KubeJS registration")?;
        let client = self.physical_client.get().copied().unwrap_or(false);
        let order = self.dispatch_order.get().ok_or("missing KubeJS mod dispatch order")?;
        let routes = crate::server_events::routes(self.loaded.get(), order);
        let files = read_scripts(root.as_ref().map_err(String::clone)?, self.loaded.get(), ScriptKind::Server, client)?;
        let scripts = inputs::select_with_routes(files, &routes)?;
        let globals = self.startup.get().ok_or("missing KubeJS startup globals")?.clone()?;
        let mut table = self.providers.table(Some(ctx))?;
        table.loaded = self.loaded.get();
        table.item_ids = self.item_ids.as_deref();
        table.match_json = crate::properties::read_bool(
            &root.as_ref().map_err(String::clone)?.join("kubejs/config/common.json"), "match_json_recipes", true,
        )?;
        let next = compile_with_routes(scripts, table, globals, self.block_ids.as_deref(), &routes)?;
        Ok(self.publication(next))
    }

    fn publication(&self, next: Published) -> Box<dyn ReloadApply> {
        let live = Arc::clone(&self.live);
        <dyn ReloadApply>::new(move || {
            let mut current = live.lock().unwrap_or_else(|p| p.into_inner());
            *current = next;
            crate::level_calls::publish(Some(current.snapshot.clone()));
        })
    }
}

impl ServerReloadListener for RecipeFiles {
    fn prepare(&self, ctx: &ServerReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        self.stage(ctx).map_err(|e| ReloadResourceError::new(listener_id(), io::Error::other(e)))
    }
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}:1: {error}", path.display())
}

fn reject_link(meta: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT includes junctions
    };
    #[cfg(not(windows))]
    let linked = meta.is_symlink();
    if linked {
        return Err(io::Error::other("refusing symlink or reparse point"));
    }
    Ok(())
}

// On Windows, hold directories without FILE_SHARE_DELETE while walking children.
// Recheck the opened object itself so a swapped final component is never followed.
#[cfg(windows)]
fn open_checked(path: &Path, directory: bool) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let mut opts = fs::OpenOptions::new();
    opts.read(true).custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    if directory {
        opts.share_mode(1 | 2);
    }
    let handle = opts.open(path)?;
    let meta = handle.metadata()?;
    reject_link(&meta)?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(io::Error::other("unexpected recipe input type"));
    }
    Ok(handle)
}

#[cfg(not(windows))]
fn open_checked(path: &Path, directory: bool) -> io::Result<fs::File> {
    let meta = fs::symlink_metadata(path)?;
    reject_link(&meta)?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(io::Error::other("unexpected recipe input type"));
    }
    fs::File::open(path)
}

static NAME_LANG: OnceLock<(PathBuf, std::collections::HashSet<String>)> = OnceLock::new();

// Language keys need not start with the asset namespace. Read installed files
// on each overlay load, preserving unrelated entries in the underlying pack.
pub fn item_name_languages(mut base: impl FnMut(&str) -> Option<Vec<u8>>) -> io::Result<Files> {
    let mut files = modified_item_languages(&mut base)?;
    crate::block_content::add_languages(&mut files, base)?;
    Ok(files)
}

fn modified_item_languages(mut base: impl FnMut(&str) -> Option<Vec<u8>>) -> io::Result<Files> {
    use mod_api::serde_json::{self, Map, Value};
    let Some((root, keys)) = NAME_LANG.get().filter(|(_, keys)| !keys.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    let mut assets = root.clone();
    let mut parents = vec![open_checked(root, true)?];
    for part in ["kubejs", "assets"] {
        assets.push(part);
        match open_checked(&assets, true) {
            Ok(handle) => parents.push(handle),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(files),
            Err(e) => return Err(e),
        }
    }
    for entry in fs::read_dir(assets)? {
        let ns = entry?;
        if !ns.file_type()?.is_dir() { continue; }
        let _ns = open_checked(&ns.path(), true)?;
        let dir = ns.path().join("lang");
        let _lang = match open_checked(&dir, true) {
            Ok(handle) => handle,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in fs::read_dir(dir)? {
            let file = entry?;
            if !file.file_type()?.is_file() || file.path().extension().is_none_or(|e| e != "json") { continue; }
            let mut names: Map<String, Value> = serde_json::from_reader(open_checked(&file.path(), false)?)?;
            names.retain(|key, _| keys.contains(key));
            if names.is_empty() { continue; }
            let path = format!("assets/{}/lang/{}", ns.file_name().to_string_lossy(), file.file_name().to_string_lossy());
            let mut merged: Map<String, Value> = base(&path).map(|bytes| serde_json::from_slice(&bytes))
                .transpose()?.unwrap_or_default();
            merged.extend(names);
            files.push((path, serde_json::to_vec(&merged)?));
        }
    }
    Ok(files)
}

fn startup_scripts(root: &Path, loaded: &std::collections::HashSet<String>, client: bool)
    -> Result<Vec<Script>, String>
{
    let mut files = read_scripts(root, Some(loaded), ScriptKind::Startup, client)?;
    sort_scripts(&mut files);
    Ok(files)
}

#[test]
fn supplied_startup_blocks_to_owner() {
    let Some(owner) = std::env::var_os("KJS_BLOCK_OWNER_FIXTURE") else { return };
    let root = PathBuf::from(std::env::var_os("KJS_PACK_ROOT").unwrap());
    let scripts = startup_scripts(&root, &Default::default(), false).unwrap();
    crate::block_content::supplied_owner(
        scripts.iter().map(|f| (f.location.as_str(), f.source.as_str())), owner.into());
}

// One ordered pass over the selected sources. Neither callbacks nor reloads
// reopen startup files, and all listeners see the same final global bindings.
fn compile_startup(files: &[Script], loaded: &std::collections::HashSet<String>, mut report: impl FnMut(String))
    -> (Result<Globals, String>, item_modification::Changes)
{
    let mut globals = Globals::default();
    let mut failure = None;
    let mut listeners = Vec::new();
    for file in files {
        let source = &file.source;
        let location = file.location.as_str();
        if source.contains("ItemEvents") {
            match item_modification::register(location, source, &mut globals) {
                Ok(Some(listener)) => { listeners.push(listener); continue; }
                Ok(None) => {}
                Err(e) => { report(format!("{location}: {e}")); continue; }
            }
        }
        let result = match location {
            "startup_scripts:globals.js" => globals.load_startup(source),
            "startup_scripts:unification.js" => globals.load_lists(source, loaded),
            _ if source.contains("global") => {
                // Other startup files may include unrelated events. Only diagnose
                // unsupported assignments, not a read inside another callback.
                if globals.load_startup(source).is_err()
                    && let Err(e) = globals.load_lists(source, loaded)
                    && source.trim_start().starts_with("global") {
                    report(format!("{location}:{}: {}", e.line, e.message));
                }
                continue;
            }
            _ => continue,
        };
        if let Err(e) = result {
            let message = format!("{location}:{}: {}", e.line, e.message);
            report(message.clone());
            failure.get_or_insert(message);
        }
    }
    let changes = item_modification::post(listeners, &globals, report);
    (failure.map_or(Ok(globals), Err), changes)
}

#[cfg(test)]
fn startup_globals(root: &Path, loaded: &std::collections::HashSet<String>) -> Result<Globals, String> {
    compile_startup(&startup_scripts(root, loaded, false)?, loaded, |_| {}).0
}

fn startup_items(files: &[Script], mut report: impl FnMut(String)) -> Vec<crate::StartupItem> {
    let mut registry = crate::recipes::startup_items::Registry::startup();
    for file in files {
        registry.collect(&file.location, &file.source, &mut report);
    }
    registry.into_items()
}

fn startup_fluids(files: &[Script]) -> Result<Vec<crate::recipes::startup_fluids::Fluid>, String> {
    let Some(file) = files.iter().find(|f| f.location == "startup_scripts:registry/fluids.js")
        else { return Ok(Vec::new()) };
    crate::recipes::startup_fluids::compile(&file.source)
        .map_err(|e| format!("{}:{}: {}", file.location, e.line, e.message))
}

#[cfg(test)]
fn collect(root: &Path, loaded: Option<&std::collections::HashSet<String>>) -> Result<Vec<Script>, String> {
    inputs::select(read_scripts(root, loaded, ScriptKind::Server, false)?, loaded)
}

fn read_scripts(root: &Path, loaded: Option<&std::collections::HashSet<String>>, kind: ScriptKind, client: bool) -> Result<Vec<Script>, String> {
    if kind == ScriptKind::Client && !client { return Ok(Vec::new()); }
    let _root = open_checked(root, true).map_err(|e| at(root, e))?;
    let mut scripts = Vec::new();
    let mut mode = None;
    'packs: for (local, folder) in kind.folders(client) {
        let mut parents = Vec::new();
        let mut dir = root.to_path_buf();
        let parts = local.then_some("local").into_iter().chain(["kubejs", folder]);
        for part in parts {
            dir.push(part);
            match open_checked(&dir, true) {
                Ok(handle) => parents.push(handle),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue 'packs,
                Err(e) => return Err(at(&dir, e)),
            }
        }
        // Both packs use the same instance config. Guard its parent even
        // when only the dedicated server's local pack exists.
        let mode = match &mut mode {
            Some(value) => value,
            None => {
                let base = root.join("kubejs");
                mode.insert(match open_checked(&base, true) {
                    Ok(_guard) => inputs::pack_mode(root)?,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                    Err(e) => return Err(at(&base, e)),
                })
            }
        };
        let input = ScriptInput { loaded, mode, folder };
        walk(&dir, "", 1, &mut scripts, &input, client)?;
    }
    Ok(scripts)
}

struct ScriptInput<'a> {
    folder: &'a str,
    loaded: Option<&'a std::collections::HashSet<String>>,
    mode: &'a str,
}

#[derive(Default)]
struct Script {
    location: String,
    priority: i32,
    source: String,
    listeners: Vec<crate::recipes::listeners::Projected>,
}

// ScriptFile.PROPERTY_PATTERN uses Java's default ASCII \w and \s.
fn property(line: &str) -> Option<(&str, &str)> {
    let trim = |s: char| s <= ' ';
    let text = line.trim_matches(trim).strip_prefix("//")?.trim_matches(trim);
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let space = |c: char| matches!(c, ' ' | '\t'..='\r');
    let mut end = text.find(|c| !word(c)).unwrap_or(text.len());
    if end == text.len() {
        // With no separator the greedy key backtracks by one word character.
        end = end.checked_sub(1)?;
    }
    if end == 0 {
        return None;
    }
    let rest = text[end..].trim_start_matches(space);
    let value = rest.strip_prefix([':', '=']).unwrap_or(rest).trim_start_matches(space);
    let body = value.strip_prefix('-').unwrap_or(value);
    (!body.is_empty() && body.chars().all(word)).then_some((&text[..end], value))
}

#[cfg(test)]
fn script(path: &str, source: String) -> Result<Option<Script>, String> {
    preprocess(format!("server_scripts:{path}"), source, None)
}

#[cfg(test)]
fn preprocess(location: String, source: String, input: Option<&ScriptInput<'_>>) -> Result<Option<Script>, String> {
    preprocess_for_side(location, source, input, input.is_some_and(|i| i.folder == "client_scripts"))
}

fn preprocess_for_side(location: String, source: String, input: Option<&ScriptInput<'_>>, physical_client: bool) -> Result<Option<Script>, String> {
    let mut priority = ("0", 0);
    let (mut ignored, mut ignore) = (false, false);
    let mut packmode = None;
    let mut requires = Vec::new();
    let mut client = None;
    // Files.readAllLines recognizes CR, LF and CRLF. Preserve source line numbers.
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    let mut body = String::with_capacity(source.len());
    for (index, line) in source.split_terminator('\n').enumerate() {
        let number = index + 1;
        if index != 0 {
            body.push('\n');
        }
        let trimmed = line.trim_matches(|c| c <= ' ');
        if trimmed.is_empty() || trimmed.starts_with("import ") { continue; }
        if !trimmed.starts_with("//") {
            body.push_str(line);
            continue;
        }
        if let Some((key, value)) = property(line) {
            match key {
                "priority" => priority = (value, number),
                "ignored" => ignored = value == "true",
                "ignore" => ignore = value == "true",
                "packmode" => packmode = Some((key, value, number)),
                "requires" if value == "client" => client = Some((key, value, number)),
                "requires" => requires.push((key, value, number)),
                _ => {}
            }
        }
    }
    let priority = priority.0.parse::<i32>().map_err(|_| {
        format!("{location}:{}: invalid priority {}", priority.1, priority.0)
    })?;
    if ignored || ignore {
        return Ok(None);
    }
    // skipLoading checks physical client, pack mode, then installed mods.
    if let Some(input) = input {
        if (client.is_some() && !physical_client)
            || packmode.is_some_and(|(_, mode, _)| mode != input.mode) {
            return Ok(None);
        }
        if let Some(loaded) = input.loaded {
            if requires.iter().any(|(_, id, _)| !loaded.contains(*id)) { return Ok(None); }
        } else if let Some((key, value, line)) = requires.first() {
            return Err(format!("{location}:{line}: cannot verify {key}: {value}"));
        }
    } else if let Some((key, value, line)) = client.or(packmode).or(requires.first().copied()) {
        return Err(format!("{location}:{line}: cannot verify {key}: {value}"));
    }
    Ok(Some(Script { location, priority, source: body, ..Default::default() }))
}

// Java compareToIgnoreCase uses single-character mappings, never expansions.
fn case_key(c: char) -> char {
    let mut upper = c.to_uppercase();
    let first = upper.next().unwrap();
    let simple = if upper.next().is_none() { first } else { c };
    simple.to_lowercase().next().unwrap()
}

#[cfg(test)]
fn compile_scripts(scripts: Vec<Script>, table: Table<'_>) -> Result<Published, String> {
    compile_with_startup(scripts, table, Default::default())
}

#[cfg(any(test, feature = "jei"))]
fn compile_with_startup(scripts: Vec<Script>, table: Table<'_>,
    startup: crate::recipes::Globals) -> Result<Published, String> {
    compile_with_inventories(scripts, table, startup, None)
}

#[cfg(any(test, feature = "jei"))]
fn compile_with_inventories(scripts: Vec<Script>, table: Table<'_>,
    startup: crate::recipes::Globals, block_ids: Option<&[String]>) -> Result<Published, String>
{
    let routes = crate::server_events::routes(table.loaded, &[]);
    compile_with_routes(scripts, table, startup, block_ids, &routes)
}

fn compile_with_routes(mut scripts: Vec<Script>, mut table: Table<'_>,
    mut startup: crate::recipes::Globals, block_ids: Option<&[String]>,
    routes: &crate::server_events::Routes) -> Result<Published, String>
{
    if let Some(loaded) = table.loaded { startup.set_loaded_mods(loaded); }
    sort_scripts(&mut scripts);
    let mut additions = Vec::new();
    // One allocation scope per reload. An owner can override getOrCreateId
    // without access to vanilla and other mods' complete originalRecipes.
    let mut allocation = ServerRecipeIds::with_startup(startup);
    let mut replacements = Vec::new();
    let mut delegated_removed = Vec::new();
    // RecipesKubeEvent posts after all files have loaded. Keep byte offsets
    // into the original sources so callback diagnostics retain their lines.
    let mut callbacks = Vec::new();
    let mut successes = std::collections::HashSet::new();
    let mut entity_callbacks = Vec::new();
    let mut native_interactions = Vec::new();
    let native = &routes.native;
    let mut native_groups = crate::native_events::Groups::new();
    let mut expiries = Vec::new();
    let mut item_tags = Vec::new();
    let mut block_tags = Vec::new();
    let mut fluid_tags = Vec::new();
    let mut removed_categories = std::collections::BTreeSet::new();
    let mut removed_item_entries = Vec::new();
    for script in scripts {
        let file = allocation.load_script_with_inventory(script.source, table.loaded, table.item_ids)
            .map_err(|e| format!("{}:{}: {}", script.location, e.line, e.message))?;
        let mut bindings = file.bindings.iter().peekable();
        while let Some(binding) = bindings.next() {
            if let Some(id) = binding.success_item() {
                successes.insert(id.to_owned());
            } else {
                use crate::recipes::listeners::Registration;
                if let Registration::ItemEntity { item: None, callback } = &binding.registration {
                    let compiled = crate::level_calls::compile_entity(&script.location, script.priority, callback)
                        .map_err(|e| format!("{}:{}: {e}", script.location, binding.line))?;
                    if let Some(handler) = compiled {
                        entity_callbacks.push(handler);
                        continue;
                    }
                }
                if let Registration::ForkRandom { name } = &binding.registration {
                    if let Some(next) = bindings.peek()
                        && matches!(next.registration, Registration::Native { .. })
                    {
                        routes.bindings.require_native(&script.location, next.line)?;
                        if next.uses_java { routes.bindings.require_java()?; }
                    }
                    let handler = crate::native_events::bind(&script.location, script.priority,
                        name, bindings.peek().copied(), &allocation.globals().with_static_bindings(&routes.bindings))
                        .map_err(|e| format!("{}:{}: {e}", script.location, binding.line))?;
                    if let Some(handler) = handler {
                        bindings.next();
                        native_interactions.push(handler);
                        continue;
                    }
                }
                if let Registration::Native { class, callback } = &binding.registration {
                    routes.bindings.require_native(&script.location, binding.line)?;
                    if binding.uses_java { routes.bindings.require_java()?; }
                    if native.contains(class) { continue; }
                    if let Some(handler) = crate::native_events::bind_expiry(&script.location, script.priority,
                        class, callback).map_err(|e| format!("{}:{}: {e}", script.location, binding.line))?
                    {
                        expiries.push((binding.native_priority, handler));
                        continue;
                    }
                }
                let kind = match &binding.registration {
                    // Resolve the callback's globals after every script has loaded.
                    Registration::Extension { .. } | Registration::Tags(..) | Registration::RemoveCategories(_)
                    | Registration::RemoveItemEntries(_) => continue,
                    Registration::ItemEntity { .. } => "ItemEvents.entityInteracted",
                    Registration::Native { class, .. } => class,
                    Registration::ForkRandom { name } => name,
                };
                return Err(format!("{}:{}: unbound listener or initializer {kind}", script.location, binding.line));
            }
        }
        if file.has_callbacks() || !script.listeners.is_empty() {
            callbacks.push((script.location, file, script.listeners));
        }
    }
    let globals = allocation.globals();
    let callback_globals = globals.with_static_bindings(&routes.bindings);
    let mut registry_events = crate::recipes::item_tags::RegistryEvents::new(globals.clone());
    let mut extensions = crate::server_events::Pending::default();
    for (path, file, listeners) in &callbacks {
        for listener in listeners {
            let scope = listener.scope(&callback_globals);
            if let Some((class, priority)) = &listener.native_class {
                native.bind(&mut native_groups, class, *priority, path, listener.line, &scope, &listener.callback)?;
            } else {
                extensions.listener(&listener.event, &listener.callback, &scope, routes, path, listener.line)?;
            }
        }
        for binding in &file.bindings {
            use crate::recipes::listeners::Registration;
            if let Registration::Native { class, callback } = &binding.registration {
                if native.contains(class) {
                    native.bind(&mut native_groups, class, binding.native_priority, path, binding.line, &callback_globals, callback)?;
                }
            } else if let Registration::Extension { event, callback } = &binding.registration {
                extensions.append(event, callback, &callback_globals, routes, path, binding.line)?;
            } else if let Registration::RemoveCategories(callback) = &binding.registration {
                removed_categories.extend(crate::recipes::item_tags::categories(callback, &globals)
                    .map_err(|e| format!("{path}:{}: {}", e.line, e.message))?);
            } else if let Registration::RemoveItemEntries(callback) = &binding.registration {
                removed_item_entries.extend(crate::recipes::viewer_entries::compile(callback, &globals)
                    .map_err(|e| format!("{path}:{}: {}", e.line, e.message))?);
            } else if let Registration::Tags(key, callback) = &binding.registration {
                use crate::recipes::item_tags::Registry;
                let kind = Registry::from_key(key);
                let edits = match kind {
                    Registry::Item => &mut item_tags,
                    Registry::Block => &mut block_tags,
                    Registry::Fluid => &mut fluid_tags,
                    Registry::Named(_) => {
                        registry_events.push(key, path, binding.line, callback);
                        continue;
                    }
                };
                let members = match kind { Registry::Item => table.item_ids, Registry::Block => block_ids, _ => None };
                edits.extend(crate::recipes::item_tags::operations_with_members(kind, callback, &globals, table.item_ids, members)
                    .map_err(|e| format!("{path}:{}: {}", e.line, e.message))?);
            }
        }
    }
    let (events, listeners) = extensions.compile(table.item_ids)?;
    for (path, file, _) in callbacks {
        if !file.has_callbacks() { continue; }
        let originals: Vec<_> = table.rows.iter().map(|(id, json)| Candidate {
            original_id: id, id, json, state: State::Original,
            serializer: json["type"].as_str().expect("validated provider serializer"),
        }).collect();
        // Script console calls happen during evaluation, independently of
        // the post-reload added-recipe debug log and its configuration.
        let edits = allocation.compile_loaded_with_inventory(&file, table.item_ids, &originals, &table, &table, |line, message| {
            eprintln!("[KubeJS] {path}#{line}: {message}");
            Ok(())
        }, |line| Ok((path.clone(), i32::try_from(line).map_err(|_| "invalid script line")?)))
            .map_err(|e| format!("{path}:{}: {}", e.line, e.message))?;
        for edit in edits {
            let addition = match edit {
                Edit::Remove { line, original_ids, metadata } => {
                    if let Some(value) = metadata {
                        if value.get("output").is_some() {
                            let (kind, items) = table.output_filter(&value)
                                .map_err(|e| format!("{path}:{line}: {e}"))?;
                            replacements.push(crate::recipe_providers::Mutation::RemoveOutput(kind, items));
                            continue;
                        }
                        let filter = crate::recipes::filter::Filter::parse(&value, &())
                            .map_err(|e| format!("{path}:{line}: {e}"))?;
                        replacements.push(crate::recipe_providers::Mutation::Remove(filter));
                        continue;
                    }
                    for id in original_ids {
                        table.rows.remove(&id);
                        delegated_removed.push(id);
                    }
                    continue;
                }
                Edit::Merge { line, filter, patch } => {
                    let filter = crate::recipes::filter::Filter::parse(&filter, &table)
                        .map_err(|e| format!("{path}:{line}: {e}"))?;
                    if let Some(ids) = table.item_ids {
                        if filter.any_component(|_, items| items.iter().any(|id| !id.starts_with('#') && !ids.contains(id))) {
                            return Err(format!("{path}:{line}: unknown item in merge filter"));
                        }
                    }
                    replacements.push(crate::recipe_providers::Mutation::Merge { line, filter, patch });
                    continue;
                }
                Edit::ReplaceInput(rule) => {
                    use crate::recipe_providers::Mutation;
                    if let Some(Mutation::Replace(rules)) = replacements.last_mut() {
                        rules.push(rule);
                    } else {
                        replacements.push(Mutation::Replace(vec![rule]));
                    }
                    continue;
                }
                Edit::ReplaceOutput(rule) => {
                    use crate::recipe_providers::Mutation;
                    if let Some(Mutation::ReplaceOutput(rules)) = replacements.last_mut() {
                        rules.push(rule);
                    } else {
                        replacements.push(Mutation::ReplaceOutput(vec![rule]));
                    }
                    continue;
                }
                Edit::RenameInput { line, input, suffix } => {
                    replacements.push(crate::recipe_providers::Mutation::Rename { line, input, suffix });
                    continue;
                }
                Edit::Guarded(guard) => Addition::Guarded(guard),
                Edit::PendingJson { base, json, .. } => Addition::Automatic(base, json.into_bytes()),
                Edit::Add(recipe) => Addition::Fixed(recipe.id, recipe.json.into_bytes()),
            };
            additions.push(addition);
        }
    }
    // RecipesKubeEvent.applyChanges publishes surviving originals first, then
    // puts the added map over them. Keep originals visible to all callbacks
    // until now. Their IDs still occupy takeId even when the addition wins.
    let (immediate, deferred, queue) = publish::partition(additions, |id| table.rows.contains_key(id),
        |message| eprintln!("[KubeJS] WARN {message}"));
    table.rows.retain(|id, _| {
        if !immediate.positions.contains_key(id) { return true; }
        delegated_removed.push(id.clone());
        false
    });
    let added = Arc::new(immediate.files);
    let output_plan = table.output_plan(added.clone(), deferred, delegated_removed, replacements);
    let mut originals = Vec::with_capacity(table.rows.len());
    for (id, json) in table.rows {
        originals.push((format!("recipe/{id}"), json.to_string().into_bytes()));
    }
    // Compile and fork RNGs in script order. Only delivery uses bus priority.
    // Stable sorting preserves registration order within each wrapper.
    native_interactions.sort_by_key(|handler| handler.priority);
    expiries.sort_by_key(|(priority, _)| *priority);
    let expiries = expiries.into_iter().map(|(_, callback)| callback).collect();
    Ok(Published { originals, added, queue, snapshot: crate::level_calls::Snapshot {
        globals: allocation.into_globals(), events, callbacks: listeners, successes, entity_callbacks: entity_callbacks.into(),
        native_groups, native_interactions: native_interactions.into(), expiries,
        item_tags: item_tags.into(), block_tags: block_tags.into(), fluid_tags: fluid_tags.into(),
        registry_events: Arc::new(registry_events),
        removed_categories: Arc::new(removed_categories), removed_item_entries: removed_item_entries.into(), output_plan,
    } })
}

fn sort_scripts(scripts: &mut [Script]) {
    scripts.sort_by(script_order);
}

fn script_order(a: &Script, b: &Script) -> std::cmp::Ordering {
    // Stable sort preserves discovery order when locationPath differs only in case.
    // ScriptManager iterates packs in insertion order, sorting only inside each pack.
    a.location.starts_with("local_").cmp(&b.location.starts_with("local_"))
        .then_with(|| b.priority.cmp(&a.priority)).then_with(|| {
        a.location.chars().map(case_key).cmp(b.location.chars().map(case_key))
    })
}

fn walk(dir: &Path, prefix: &str, depth: u8, scripts: &mut Vec<Script>, input: &ScriptInput<'_>, client: bool) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| at(dir, e))? {
        let entry = entry.map_err(|e| at(dir, e))?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| at(&path, "invalid script location"))?;
        let meta = fs::symlink_metadata(&path).map_err(|e| at(&path, e))?;
        reject_link(&meta).map_err(|e| at(&path, e))?;
        if meta.is_dir() && depth < 10 {
            let _guard = open_checked(&path, true).map_err(|e| at(&path, e))?;
            walk(&path, &format!("{prefix}{name}/"), depth + 1, scripts, input, client)?;
        } else if meta.is_file() && (name.ends_with(".js") || name.ends_with(".ts") && !name.ends_with(".d.ts")) {
            use io::Read;
            let mut bytes = Vec::new();
            open_checked(&path, false).and_then(|mut f| f.read_to_end(&mut bytes))
                .map_err(|e| at(&path, e))?;
            let source = String::from_utf8(bytes).map_err(|error| {
                let e = error.utf8_error();
                let bytes = error.as_bytes();
                let prefix = std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap();
                let line = 1 + prefix.matches(['\n', '\r', '\u{2028}', '\u{2029}']).count()
                    - prefix.matches("\r\n").count();
                format!("{}:{line}: {e}", path.display())
            })?;
            if let Some(file) = preprocess_for_side(format!("{}:{prefix}{name}", input.folder), source, Some(input), client)? {
                scripts.push(file);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use mod_api::serde_json::{Map, json};
    use std::collections::HashSet;

    #[test]
    fn startup_items_duplicate_aborts_only_the_current_listener() {
        let mut files = [
            ("a.js", 0, r#"const ids = ['before','kubejs:same','unreachable']
StartupEvents.registry('item', e => {
    ids.forEach(id => e.create(id).maxStackSize(7))
    e.create('also_unreachable')
})
StartupEvents.registry('item', e => e.create('next'))"#),
            ("z.js", 10, "StartupEvents.registry('item', e => e.create('same').maxStackSize(3))"),
            ("b.js", 0, "StartupEvents.registry('item', e => e.create('later'))"),
            ("c.js", -1, "StartupEvents.registry('item', e => e.create('last'))"),
        ].map(|(location, priority, source)| Script {
            location: location.into(), priority, source: source.into(), ..Default::default()
        });
        sort_scripts(&mut files);
        let mut errors = Vec::new();
        let rows = startup_items(&files, |msg| errors.push(msg));
        assert_eq!(errors, ["a.js:3: duplicate kubejs:same (first at z.js:1), item registry listener aborted"]);
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["kubejs:same", "kubejs:before", "kubejs:next", "kubejs:later", "kubejs:last"]);
        assert_eq!(rows[0].declaration().unwrap().max_stack_size, Some(3));
        assert_eq!(rows[1].declaration().unwrap().max_stack_size, Some(7));
    }

    #[test]
    fn startup_items_duplicate_precedes_setters_and_preserves_first_location() {
        let file = Script {
            location: "items.js".into(),
            source: "StartupEvents.registry('item', e=>{e.create('a');e.create('a').unknown();e.create('b')})\n\
                     StartupEvents.registry('item', e=>e.create('a'))\n\
                     StartupEvents.registry('item', e=>e.create('c'))".into(),
            ..Default::default()
        };
        let mut errors = Vec::new();
        let rows = startup_items(&[file], |msg| errors.push(msg));
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|e| e.contains("duplicate kubejs:a (first at items.js:1)")));
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["kubejs:a", "kubejs:c"]);
    }

    #[test]
    fn selected_startup_sources_feed_globals_fluids_and_items() {
        let loaded = HashSet::from(["demo".to_owned()]);
        let input = ScriptInput { folder: "startup_scripts", loaded: Some(&loaded), mode: "expert" };
        let select = |client| {
            let mut files = Vec::new();
            for (name, source) in [
                ("globals.js", "// priority: 2\nglobal.limit = 17;"),
                ("registry/fluids.js", "// requires: demo\nStartupEvents.registry('fluid', e=>{e.create('demo:sap')})"),
                ("client.js", "// requires: client\n// priority: -1\nglobal.limit = 31;"),
                ("skip.js", "// packmode: normal\nglobal.limit = 99;"),
                ("a.js", "const initial = global.limit; ItemEvents.modification(e=>{e.modify('demo:a',x=>x.maxDamage=initial);e.modify('demo:b',x=>x.maxDamage=global.limit)})"),
            ] {
                files.extend(preprocess_for_side(format!("startup_scripts:{name}"), source.into(), Some(&input), client).unwrap());
            }
            sort_scripts(&mut files);
            files
        };
        for (client, expected) in [(false, 17), (true, 31)] {
            let files = select(client);
            let (globals, changes) = compile_startup(&files, &loaded, |e| panic!("{e}"));
            assert_eq!(globals.unwrap().literal(&["limit"]).unwrap(), expected);
            assert_eq!(startup_fluids(&files).unwrap()[0].id, "demo:sap");
            for (item, damage) in [("demo:a", 17), ("demo:b", expected)] {
                let mut map = Map::new();
                changes.apply(item, &mut map);
                assert_eq!(map["minecraft:max_damage"], damage);
            }
        }
    }

    #[test]
    fn late_globals_local_arrays_and_listener_order() {
        let files = [
            "const ids=['demo:a','demo:b']; ItemEvents.modification(e=>{ids.forEach(x=>e.modify(x,i=>i.maxDamage=global.limit))})",
            "global.limit = 19;",
            "const ids=['demo:b']; ItemEvents.modification(function(e){e.modify(ids, function(i){i.setMaxDamage(37);i.setFood(3,0.25)})})",
        ].into_iter().map(|src| Script { location:"test".into(), source:src.into(), ..Default::default() }).collect::<Vec<_>>();
        let (_, changes) = compile_startup(&files, &HashSet::new(), |msg| panic!("{msg}"));
        let mut map = Map::new();
        changes.apply("demo:a", &mut map);
        assert_eq!(map["minecraft:max_damage"], 19);
        assert_eq!(map.len(), 1);
        map.insert("minecraft:food".into(), json!({"can_always_eat":true}));
        let consumable = json!({"consume_seconds":0.8,"on_consume_effects":[{"type":"minecraft:clear_all_effects"}]});
        map.insert("minecraft:consumable".into(), consumable.clone());
        changes.apply("demo:b", &mut map);
        assert_eq!(map["minecraft:max_damage"], 37);
        assert_eq!(map["minecraft:food"], json!({"nutrition":3,"saturation":1.5,"can_always_eat":true}));
        assert_eq!(map["minecraft:consumable"], consumable);
    }

    #[test]
    fn invalid_stack_combination_does_not_remove_max_damage() {
        let file = Script { location:"test".into(), priority:0,
            source:"ItemEvents.modification(e=>e.modify('a:b',x=>x.maxStackSize=12))".into(), ..Default::default() };
        let (_, changes) = compile_startup(&[file], &HashSet::new(), |msg| panic!("{msg}"));
        let mut map = Map::new();
        map.insert("minecraft:max_damage".into(), 71.into());
        map.insert("minecraft:max_stack_size".into(), 1.into());
        changes.apply("a:b", &mut map);
        assert_eq!(map["minecraft:max_damage"], 71);
        assert_eq!(map["minecraft:max_stack_size"], 1);
    }
}

#[test]
fn level_functions_are_hoisted_only_in_their_script_and_cannot_become_json() {
    fn prepare(sources: &[&str]) -> Result<Published, String> {
        let mut files = Vec::new();
        for (i, source) in sources.iter().enumerate() {
            files.extend(script(&format!("recipes/{i}.js"), source.to_string())?);
        }
        compile_scripts(files, Active::default().table(None)?)
    }
    let table = "const Hooks = { ready: start, changed: start };";
    let function = "function start(world) { world.getBlock(1,2,3).set('demo:stone'); }";
    let together = format!("{table}\n{function}");
    let state = prepare(&[&together]).unwrap();
    let ready = state.snapshot.globals.level_plan("Hooks", "ready").unwrap().unwrap();
    let changed = state.snapshot.globals.level_plan("Hooks", "changed").unwrap().unwrap();
    assert!(Arc::ptr_eq(&ready, &changed));
    assert_eq!(&*ready, &[crate::level_calls::Op::Set {
        pos: [1, 2, 3], block: "demo:stone".into(),
    }]);
    assert!(prepare(&[function, table]).is_ok());
    assert!(prepare(&[table, function]).err().unwrap().contains("unresolved global start"));
    assert!(prepare(&[&together, "ServerEvents.recipes(e => {
        e.custom({type:'a:b', data: Hooks.ready}).id('a:test')
    })"]).is_err());
    assert!(prepare(&["function start(level) { level.unknown(); }"]).is_err());
}

#[test]
fn shared_helpers_keep_call_arguments_and_reload_local_state() {
    use mod_api::serde_json::{json, Value};
    let helpers = r#"function remember(key) {
        if (seen.includes(key)) { console.warn(`already used ${key}`) } else { seen.push(key) }
    }
    function matchesTag(input) {
        return global.namespaces.some(ns => input.startsWith(`${ns}:`))
    }
    function make(bus, input, rows, key) {
        remember(key);
        const source = matchesTag(input) ? {tag:input} : {item:input};
        const stacks = rows.map(([item, size, odds]) => {
            let r = {stack:{id:item}};
            if(size !== undefined) r.stack.count = size;
            if(odds !== undefined) r.chance = odds;
            return r;
        });
        bus.custom({type:"t:crusher",input:source,outputs:stacks}).id(key);
    }"#;
    let calls = r#"ServerEvents.recipes(e => {
        make(e, "c:x", [["a:b"],["a:c", 0, null]], "t:first")
        make(e, "copper:x", [["a:d", 1, 0]], "t:other")
    })"#;
    let init = r#"// priority: 5
        const seen = []
        if (Platform.isLoaded("optional")) { seen.push("t:first") }
        if (Platform.isLoaded("missing")) { ServerEvents.tags("fluid", ev => { unsupported() }) }
        const colors = ["a","b"]
        ServerEvents.tags("item", ev => {
            colors.forEach(color => { ev.add(`${global.prefix}:ores/${color}`, [`t:${color}`,`t:raw_${color}`]) })
        })"#;
    let compile = |defs: &str, uses: &str, loaded: &[&str]| {
        let mut files = Vec::new();
        for (file, source) in [("recipes/a.js",uses),("unification/initial.js",init),("recipes/z.js",defs)] {
            files.extend(script(file,source.into())?);
        }
        let active = Active::default();
        let mut table = active.table(None)?;
        let ids = loaded.iter().map(|s| s.to_string()).collect();
        table.loaded = Some(&ids);
        let mut globals = crate::recipes::Globals::default();
        globals.load_startup("global.prefix='c'; global.namespaces=[global.prefix];").unwrap();
        compile_with_startup(files,table,globals)
    };
    for loaded in [&["optional"][..], &[][..]] {
        let result = compile(helpers,calls,loaded).unwrap();
        assert_eq!(result.snapshot.globals.literal(&["seen"]).unwrap(),json!(["t:first","t:other"]));
        assert_eq!(result.snapshot.item_tags.len(),2);
        let row = |i: usize| mod_api::serde_json::from_slice::<Value>(&result.added[i].1).unwrap();
        assert_eq!(row(0)["input"],json!({"tag":"c:x"}));
        assert_eq!(row(0)["outputs"],json!([{"stack":{"id":"a:b"}},{"stack":{"id":"a:c","count":0},"chance":null}]));
        assert_eq!(row(1)["input"],json!({"item":"copper:x"}));
        assert_eq!(row(1)["outputs"][0]["chance"],0);
    }
    for bad in [helpers.replace("size !==", "size ==="), helpers.replace("includes", "indexOf"),
                helpers.replace("return r;", "return rows;"), helpers.replace("startsWith", "endsWith")] {
        assert!(compile(&bad,calls,&[]).is_err());
    }
    assert!(compile(helpers,&calls.replace("make(e,", "make(other,"),&[]).is_err());
    assert!(compile(helpers,calls,&["missing"]).is_err());
}

#[test]
fn mixed_registration_keeps_closures_inert_and_never_publishes_an_unbound_listener() {
    let source = r#"const choose = function(x, y) {
        return x ? y : { nested: "})" };
    };
    // ItemEvents.entityInteracted("a:ignored", e => { e.success() })
    ItemEvents.entityInteracted("a:kept", e => { e.success() })
    ServerEvents.recipes(e => { e.custom({type:'a:b'}).id('a:recipe') })
    "#;
    let compile = |text: &str| {
        let file = script("recipes/mixed.js", text.into())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let published = compile(source).unwrap();
    assert_eq!(published.added.len(), 1);
    assert_eq!(published.snapshot.successes.len(), 1);
    assert!(published.snapshot.successes.contains("a:kept"));
    let f = published.snapshot.globals.function(&["choose"]).unwrap();
    assert_eq!(f.parameters, ["x", "y"]);
    assert!(f.body.contains("nested"));
    assert!(published.snapshot.globals.literal(&["choose"]).is_err());
    assert!(compile(&source.replace("e.success()", "e.success(); e.cancel()"))
        .err().unwrap().contains("mixed.js:5: unbound"));
    assert!(compile(&source.replace("type:'a:b'", "type:'a:b', data:choose")).is_err());
}

#[test]
fn general_entity_compilers_must_claim_the_body_before_publication() {
    use crate::level_calls::*;
    register_entity_compiler("test:general", |path, priority, f| {
        if path != "server_scripts:recipes/entity-test.js" || priority != 0
            || f.parameters != ["e"] || f.body.trim() != "act(e);" { return None; }
        Some(|_, _, _| Ok(()))
    });
    let compile = |text: &str| {
        let file = script("recipes/entity-test.js", text.into())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let source = "ItemEvents.entityInteracted(e => { act(e); })";
    assert_eq!(compile(source).unwrap().snapshot.entity_callbacks.len(), 1);
    assert!(compile(&source.replace("act(e)", "other(e)")).is_err());
    assert!(compile(&format!("// priority: 5\n{source}")).is_err());
    assert!(compile(&format!("{source}\nItemEvents.entityInteracted(e => {{ other(e); }})"))
        .err().unwrap().contains("entity-test.js:2: unbound"));
}

#[test]
fn fork_and_native_consumer_bind_together_against_startup_data() {
    use crate::native_events::register_forked_interaction;
    register_forked_interaction("test:fork", |path, _, name, callback, globals| {
        if path != "server_scripts:recipes/fork.js" || name != "source"
            || callback.body.trim() != "choose(source);" { return Ok(None); }
        if globals.literal(&["rules", "limit"])? != 3 { return Err("missing limit".into()); }
        Ok(Some(Arc::new(|_, _, _, _| Ok(None))))
    });
    let compile = |src: &str, startup| {
        let file = script("recipes/fork.js", src.into())?.unwrap();
        compile_with_startup(vec![file], Active::default().table(None)?, startup)
    };
    let mut startup = crate::recipes::Globals::default();
    startup.load_startup(r#"global["rules"] = { limit: 3 };"#).unwrap();
    let fork = "let source = Utils.getRandom().fork()";
    let handler = r#"NativeEvents.onEvent("net.neoforged.neoforge.event.entity.player.PlayerInteractEvent$EntityInteract", e => { choose(source); })"#;
    let pair = format!("{fork}\n{handler}");
    assert!(compile(fork, startup.clone()).is_err());
    assert!(compile(handler, startup.clone()).is_err());
    assert!(compile(&pair, Default::default()).is_err());
    assert!(compile(&pair.replace("choose", "unknown"), startup.clone()).is_err());
    let published = compile(&pair, startup).unwrap();
    assert_eq!(published.snapshot.native_interactions.len(), 1);
    assert_eq!(published.snapshot.globals.literal(&["rules", "limit"]).unwrap(), 3);
}

#[test]
fn native_expiry_never_claims_removal_or_a_changed_body() {
    crate::native_events::register_expiry("test:expiry", |path, _, callback| {
        if path != "server_scripts:recipes/expiry.js" || callback.body.trim() != "expire(e);" {
            return None;
        }
        Some(|_, _| {})
    });
    let compile = |text: &str| {
        let file = script("recipes/expiry.js", text.into())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let source = r#"NativeEvents.onEvent("net.neoforged.neoforge.event.entity.living.MobEffectEvent$Expired", e => { expire(e); })"#;
    assert_eq!(compile(source).unwrap().snapshot.expiries.len(), 1);
    assert!(compile(&source.replace("$Expired", "$Remove")).is_err());
    assert!(compile(&source.replace("expire(e)", "unknown(e)")).is_err());
}

#[test]
fn table_projection_keeps_default_amounts_and_consumers_distinct() {
    use mod_api::serde_json::{Value, json};
    let defs = r#"
        const conversions = {}
        for (const [id, a, b] of global.rows) {
            conversions[id] = {
                ore:{id:a[0], chance:a[1], count:a[2] || 1},
                bonus:{id:b[0], chance:b[1], count:b[2] || 1}
            }
        }
        function ore(name) {
            const hit = conversions[name]
            if (hit) { return hit.ore }
            return {id:name, chance:0.33, count:1}
        }
        function bonus(name) {
            const hit = conversions[name]
            if (hit) { return [hit.bonus.id, hit.bonus.count, hit.bonus.chance] }
            return null
        }
        let first = true
        function wash(e, outputs, id) {
            e.custom({type:"t:wet", results:outputs.filter(Boolean).map(([item, count, chance]) => {
                let row = {id:item}
                if (count !== undefined) row.count = count
                if (chance !== undefined) row.chance = chance
                return row
            })}).id(id)
        }
        function grind(e, outputs, id) {
            const results = outputs.map((row) => {
                const item = row[0]
                const n = row.length > 1 ? row[1] : 1
                return {id:item, count:n}
            })
            e.custom({type:"t:dry", results:results}).id(id)
        }
    "#;
    let uses = r#"ServerEvents.recipes(e => {
        global.materials.forEach(m => {
            const secondary = ore(m)
            wash(e, [["t:main",9],bonus(m),0.0,false,""], `t:wet/${m}`)
            grind(e, [["t:base"],[secondary.id,secondary.count,secondary.chance]], `t:dry/${m}`)
        })
    })"#;
    let compile = |body:&str| {
        let mut globals = crate::recipes::Globals::default();
        globals.load_startup(r#"global.rows=[
            ["a",["old",1],["old",1]],["a",["silver",0.05,0],["t:stone",0]],
            ["b",["copper",0.5,3],["t:gold",0.25,2]]]
            global.materials=["a","b","missing"]"#).unwrap();
        let files = vec![script("a.js",body.into())?.unwrap(),script("b.js",uses.into())?.unwrap()];
        compile_with_startup(files, Active::default().table(None)?, globals)
    };
    let result = compile(defs).unwrap();
    let outputs = |id:&str| {
        let (_, bytes) = result.added.iter().find(|(k,_)|k == &format!("recipe/t:{id}")).unwrap();
        mod_api::serde_json::from_slice::<Value>(bytes).unwrap()["results"].clone()
    };
    assert_eq!(result.added.len(), 6);
    assert_eq!(outputs("wet/a")[1],json!({"id":"t:stone","count":1,"chance":0}));
    assert_eq!(outputs("wet/b")[1],json!({"id":"t:gold","count":2,"chance":0.25}));
    assert_eq!(outputs("dry/a")[1],json!({"id":"silver","count":1}));
    assert_eq!(outputs("dry/b")[1],json!({"id":"copper","count":3}));
    assert_eq!(outputs("wet/missing"),json!([{"id":"t:main","count":9}]));
    assert_eq!(outputs("dry/missing"),json!([{"id":"t:base","count":1},{"id":"missing","count":1}]));
    for bad in [defs.replace("b[2] || 1","b[2] + 1"),defs.replace("filter(Boolean)", "filter(other)"),
        defs.replace("hit.ore", "hit.no_such_field")] { assert!(compile(&bad).is_err()); }
}

#[test]
fn cooking_preserves_stack_forms_and_builder_values() {
    use mod_api::serde_json::{Value, json};
    let src = r##"
        function cook(e, out, ticks, key) {
            let stack = typeof out === "string" ? Item.of(out) : Item.of(out[0], out[1] ?? 1)
            if (["skip"].includes(key)) { return }
            e.blasting(stack,"#t:ores").cookingTime(ticks / 2).xp(ticks / 2000).id(`t:${key}`)
        }
        ServerEvents.recipes(e=>{
            cook(e, "2x t:ingot", 200, "dust")
            cook(e, ["t:block", 3], 1800, "block")
            cook(e, ["t:one", null], 200, "one")
            cook(e, ["t:none"], 200, "skip")
            e.campfireCooking("t:dried", "#t:wet", 0.1, 600).id("t:camp")
            e.smelting("t:ore","t:raw").time(90).experience(0.25).id("t:oven")
            e.stonecutting("t:wire","#t:plate").id("t:cut")
        })
    "##;
    let compile = |js: String| compile_with_startup(vec![script("heat.js", js).unwrap().unwrap()],
        Active::default().table(None).unwrap(), crate::recipes::Globals::default());
    let rows = compile(src.into()).unwrap().added;
    let bodies: Vec<Value> = rows.iter().map(|(_, bytes)| mod_api::serde_json::from_slice(bytes).unwrap()).collect();
    assert_eq!(bodies.len(), 6);
    assert_eq!(bodies[0], json!({"type":"minecraft:blasting","result":{"id":"t:ingot","count":2},
        "ingredient":"#t:ores","experience":0.1,"cookingtime":100}));
    assert_eq!(bodies[1]["result"]["count"], 3);
    assert_eq!(bodies[1]["cookingtime"], 900);
    assert_eq!(bodies[1]["experience"], 0.9);
    assert_eq!(bodies[2]["result"], json!({"id":"t:one"}));
    assert_eq!(bodies[3]["type"], "minecraft:campfire_cooking");
    assert_eq!(bodies[3]["cookingtime"], 600);
    assert_eq!(bodies[4]["experience"], 0.25);
    assert_eq!(bodies[5], json!({"type":"minecraft:stonecutting","result":{"id":"t:wire"},"ingredient":"#t:plate"}));
    assert!(compile(src.replace(", null]", ", 0]")).is_err());
    assert!(compile(src.replace("ticks / 2)", "ticks / 0)")).is_err());
    assert!(compile(src.replace(".xp(", ".unsupported(")).is_err());
}

#[test]
fn optional_member_tuple_fields_and_local_compression_are_scoped() {
    use mod_api::serde_json::{Value, json};
    let src = r#"
        function pack(e, low, key) {
            let [item,n] = Array.isArray(low) ? [low[0], low[1] ?? 9] : [low, 8]
            e.custom({type:"t:pack",id:item,count:n}).id(`t:pack/${key}`)
        }
        ServerEvents.recipes(e=>{
            global.metals.forEach(([m,tag,enabled])=>{
                if (enabled === false) return;
                const source = tag ?? `t:${m}`;
                pack(e, [source], m);
            });
            const pairs = [["t:dust","t:block",8],["t:other","t:full",9]];
            pairs.forEach(([small,large,count])=>{
                const key = small.split(":")[1];
                if (count === 9) {
                    e.shaped(large,["AAA","AAA","AAA"],{A:small}).id(`t:${key}`);
                } else {
                    const inputs = [];
                    for (let i=0;i<count;i++) inputs.push(small);
                    e.shapeless(large,inputs).id(`t:${key}`);
                }
            })
            pack(e,"t:grain","plain")
        })
    "#;
    let mut globals = crate::recipes::Globals::default();
    globals.load_startup("global.metals=[['a'],['b','t:off',false],['c','t:alias',true]]").unwrap();
    let rows = compile_with_startup(vec![script("compress.js",src.into()).unwrap().unwrap()],
        Active::default().table(None).unwrap(),globals).unwrap().added;
    let bodies: Vec<Value> = rows.iter().map(|(_, bytes)| mod_api::serde_json::from_slice(bytes).unwrap()).collect();
    assert_eq!(bodies.len(),5);
    assert_eq!(bodies[0],json!({"type":"t:pack","id":"t:a","count":9}));
    assert_eq!(bodies[1]["id"],"t:alias");
    assert_eq!(bodies[2]["ingredients"],json!(vec!["t:dust";8]));
    assert_eq!(bodies[3]["type"],"minecraft:crafting_shaped");
    assert_eq!(bodies[4]["count"],8);
}

#[test]
fn cluster_exclusions_precede_switch_and_disabled_branch_keeps_manual_recipes() {
    let src = r#"
        function emit(e, item, count) {
            if (item == "red") { e.custom({type:"t:cut",n:count}).id("t:red") }
            else { e.custom({type:"t:cut",n:count}).id(`t:${item}`) }
        }
        ServerEvents.recipes(e=>{
            if (global.enabled === true) {
                global.keys.forEach(key=>{
                    if (["red"].includes(key)) { return }
                    switch (key) {
                        case "red": emit(e,key,5); break
                        case "blue": emit(e,key,4); break
                        default: emit(e,key,1); break
                    }
                })
            }
            e.custom({type:"t:cut",n:2}).id("t:manual")
        })
    "#;
    for flag in [true,false] {
        let mut globals = crate::recipes::Globals::default();
        globals.load_startup(&format!("global.enabled={flag};global.keys=['red','blue','other']")).unwrap();
        let rows = compile_with_startup(vec![script("cut.js",src.into()).unwrap().unwrap()],
            Active::default().table(None).unwrap(),globals).unwrap().added;
        assert_eq!(rows.len(), if flag {3} else {1});
        assert_eq!(rows.last().unwrap().0,"recipe/t:manual");
        if flag {
            assert_eq!(rows[0].0,"recipe/t:blue");
            assert_eq!(rows[1].0,"recipe/t:other");
            assert_eq!(mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(&rows[0].1).unwrap()["n"],4);
        }
    }
}

#[test]
fn scoped_indexed_recipes_keep_cycles_distinct_and_replace_only_the_first_match() {
    let source = r#"
        let variants = ["x:a_@","x:b_@","x:c_@","x:d_@"]
        function step(v) {
            if (v == 1) return 0;
            if (v == 3) return 2;
            return v + 1;
        }
        let colors = ["red","green"]
        ServerEvents.recipes(e => {
            for (let i=0; i<variants.length; i++) {
                let from = variants[i].replace("_@", "")
                let to = variants[step(i)].replace("_@", "")
                e.shapeless(to, [from]).id(`t:${from.path}_${to.path}`)
            }
            for (let j=0; j<colors.length; j++) {
                let color = colors[j]
                for (let i=0; i<variants.length; i++) {
                    let from = variants[i].replace("@",color).replace("e","ee")
                    let to = variants[step(i)].replace("@",color)
                    e.shapeless(to, [from]).id(`t:${from.path}_${to.path}`)
                }
            }
        })
    "#;
    let compile = |s: &str| {
        let file = script("recipes/cycles.js", s.to_owned())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let recipes = compile(source).unwrap().added;
    assert_eq!(recipes.len(), 12);
    assert_eq!(recipes[1].0, "recipe/t:b_a");
    assert_eq!(recipes[3].0, "recipe/t:d_c");
    assert_eq!(recipes[11].0, "recipe/t:d_greeen_c_green");
    let last: mod_api::serde_json::Value = mod_api::serde_json::from_slice(&recipes[11].1).unwrap();
    assert_eq!(last["ingredients"][0], "x:d_greeen");
    assert_eq!(last["result"]["id"], "x:c_green");
    for bad in [source.replace("return 2","return 4"), source.replace("v == 1", "v < 1"),
        source.replace("step(i)", "step(other)"), source.replace(".path}", ".unknown}")] {
        assert!(compile(&bad).is_err());
    }
}

#[test]
fn indexed_recipe_loop_uses_the_same_row_for_id_and_data() {
    let source = r#"
        const rows = [{from:'x:a', out:'f:molten_b'}, {from:'x:b', out:'f:molten_c'}];
        ServerEvents.recipes(event => {
            for (var i=0; i<rows.length; i++) {
                var row=rows[i];
                event.custom({type:'test:mix', inputs:[row.from], output:row.out})
                    .id('test:alloy/' + row.out.split(':')[1].split('molten_')[1]);
                console.log('emitted ' + row.out);
            }
        });
    "#;
    let compile = |s: &str| {
        let file = script("recipes/test.js", s.to_owned())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let files = compile(source).unwrap().added;
    assert_eq!(files[1].0, "recipe/test:alloy/c");
    let body: mod_api::serde_json::Value = mod_api::serde_json::from_slice(&files[1].1).unwrap();
    assert_eq!(body["inputs"][0], "x:b");
    for changed in ["i=1; i<rows.length", "i=0; i<other.length", "i=0; i<=rows.length"] {
        assert!(compile(&source.replace("i=0; i<rows.length", changed)).is_err());
    }
}

#[test]
fn startup_global_guard_preserves_earlier_object() {
    let mut scope = crate::recipes::Globals::default();
    scope.load_startup("global.rules = {key:'one'};").unwrap();
    scope.load_startup("if (!global.rules) {global.rules={};} global['$table']=[2];").unwrap();
    assert_eq!(scope.literal(&["rules","key"]).unwrap(), "one");
    assert_eq!(scope.literal(&["$table"]).unwrap()[0], 2);
    assert!(scope.load_startup("global.rules = {}; unsupported();").is_err());
    assert_eq!(scope.literal(&["rules","key"]).unwrap(), "one");
}

#[test]
fn shared_constants_follow_load_order_and_reset_on_reload() {
    fn reload(priority: i32, value: Option<&str>) -> Result<Published, String> {
        let mut files = Vec::new();
        files.extend(script("recipes/a.js", "const All = {'x:y': Config$shared};".into())?);
        files.extend(script("recipes/callback.js", "ServerEvents.recipes(e=>{\n\
            e.custom({type:'t:r', data:All['x:y'].part.rows[0], flag:Later.flag}).id('t:x')})".into())?);
        files.extend(script("recipes/z.js", "const Later = {flag:false};".into())?);
        if let Some(value) = value {
            files.extend(script("recipes/settings.js", format!(
                "//priority: {priority}\nconst Config$shared = {{part:{{rows:[['{value}',null,0],],}},}};"
            ))?);
        }
        compile_scripts(files, Active::default().table(None)?)
    }
    for value in [" a ", " b "] {
        let result = reload(50000, Some(value)).unwrap();
        assert_eq!(result.added.len(), 1);
        assert_eq!(std::str::from_utf8(&result.added[0].1).unwrap(),
            format!(r#"{{"type":"t:r","data":["{value}",null,0],"flag":false}}"#));
    }
    for err in [reload(-1, Some("late")), reload(50000, None)] {
        assert!(err.err().unwrap().contains("recipes/a.js:1: unresolved global Config$shared"));
    }
}

#[test]
fn startup_lists_feed_registered_ingredient_ids_and_ordered_tag_edits() {
    use crate::recipes::{Globals, item_tags::{Op, apply}};
    use mod_api::serde_json::json;
    let source = r#"
        global.enabled = false;
        global.rows = [];
        global.used = global.used || [];
        global.meta = {a:1, b:2};
        if (Platform.isLoaded("t")) {
            global.rows.push({materials:["Tin"], output:{id:"lead"}}, {prefix:"t", materials:[], output:{id:"iron"}});
            Object.assign(global.meta, {a:0xABC, c:4});
        }
        if (Platform.isLoaded("absent")) { unsupported() }
        global.rows.forEach(function(row) {
            global.used.push.apply(global.used, row.materials);
            global.used.push(row.output.id);
        });
        const types = ["Tin","iron","gold"];
        global.hide = types.filter(t => !global.used.includes(t));
        if (!global.enabled) { global.hide.push("end_ore"); }
    "#;
    let mut startup = Globals::default();
    startup.load_lists(source, &["t".into()].into()).unwrap();
    assert_eq!(startup.literal(&["used"]).unwrap(), json!(["Tin","lead","iron"]));
    assert_eq!(startup.literal(&["hide"]).unwrap(), json!(["gold","end_ore"]));
    assert_eq!(startup.keys(&["meta"]).unwrap(), ["a","b","c"]);
    assert_eq!(startup.literal(&["meta","a"]).unwrap(), 0xABC);
    assert!(startup.literal(&["types"]).is_err());
    assert!(startup.load_lists("global.used.push('bad'); unsupported()", &Default::default()).is_err());
    let script_text = r#"
        let hidden = []
        if (global.enabled === false) {
            hidden = Ingredient.of(/^t:/).itemIds.filter((id) => id.includes("end_ore"))
        }
        ServerEvents.tags("item", e => {
            global.used.forEach(s => {
                const item = "t:" + s.toLowerCase() + "_dust"
                e.add(`c:dusts/${s.toLowerCase()}`, item)
            })
            global.rows.forEach(row => {
                row.materials.forEach(m => {
                    const prefix = row.prefix ? row.prefix : "fallback"
                    e.add("c:raw", `${prefix}:${m.toLowerCase()}`)
                })
            })
            e.removeAllTagsFrom(hidden)
            e.remove("c:raw", "t:old")
        })"#;
    let compile = |globals, ids: Option<&[String]>, text: &str| {
        let active = Active::default();
        let mut table = active.table(None)?;
        table.item_ids = ids;
        compile_with_startup(vec![script("tags.js", text.into())?.unwrap()], table, globals)
    };
    let ids = ["t:tin_end_ore", "other:tin_end_ore", "t:tin_ore"].map(str::to_owned);
    assert!(compile(startup.clone(), None, script_text).err().unwrap().contains("missing registered item"));
    assert!(compile(startup.clone(), Some(&ids), &script_text.replace("id.includes","x.includes")).is_err());
    let hit = compile(startup.clone(), Some(&ids), script_text).unwrap();
    assert_eq!(hit.snapshot.item_tags.len(), 6);
    assert_eq!(hit.snapshot.item_tags[4], Op::RemoveAll(ids[0].clone()));
    let layer = br##"{"values":["t:old","t:tin_end_ore","#t:old"]}"##;
    let mut files = vec![("tags/c:item/raw".into(),vec![layer.to_vec()]),
                         ("tags/c:item/other".into(),vec![layer.to_vec()])];
    apply(&hit.snapshot.item_tags, &mut files, &Default::default(), |_| true, |_| {});
    let values = |i:usize, j:usize| mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(
        &files[i].1[j]).unwrap()["values"].clone();
    assert_eq!(values(0,0), json!(["#t:old"]));
    assert_eq!(values(0,1), json!(["fallback:tin"]));
    assert_eq!(values(1,0), json!(["t:old","#t:old"]));
    startup.load_startup("global.enabled = true").unwrap();
    let no_filter = compile(startup, None, script_text).unwrap();
    assert_eq!(no_filter.snapshot.globals.literal(&["hidden"]).unwrap(),json!([]));
}

#[test]
fn item_tags_use_bound_ids_and_late_globals_before_recipe_publication() {
    use crate::recipes::item_tags::{Op, apply};
    let src = r#"ServerEvents.tags('item', e => {
        disabled.forEach(x => {
            let tags = Item.of(x).getTags();
            tags.forEach(t => { e.remove(t, [x]); });
        });
        e.add('test:hidden', disabled);
        bases.forEach(x => {
            let ns = x.split(':')[0];
            let path = x.split(':')[1];
            colors.forEach(color => { e.add('test:hidden', `${ns}:${color}_${path}`); });
        });
    });
    RecipeViewerEvents.removeCategories(e => { e.remove('test:a'); e.remove('test:a'); });"#;
    let compile = |source: &str| {
        let defs = "const disabled=['test:gone','test:missing']; const bases=['test:box']; const colors=['red'];";
        let files = vec![script("recipes/a.js", source.into())?.unwrap(),
            script("recipes/z.js", defs.into())?.unwrap()];
        compile_scripts(files, Active::default().table(None)?)
    };
    let result = compile(src).unwrap();
    let snapshot = result.snapshot;
    assert_eq!(snapshot.removed_categories.len(), 1);
    assert!(snapshot.removed_categories.contains("test:a"));
    let mut files = vec![("tags/test:item/t".into(), vec![
        br##"{"replace":true,"values":["test:gone","#test:other","test:missing"],"remove":[{"id":"test:gone"}]}"##.to_vec()
    ])];
    let bound = [("test:t".into(), ["test:gone".into()].into())].into();
    let mut ops = snapshot.item_tags.to_vec();
    ops.push(Op::Add { tag: "test:t".into(), items: vec!["test:gone".into()] });
    ops.push(Op::RemoveBound(vec!["test:other".into()]));
    apply(&ops, &mut files, &bound, |id| id != "test:missing", |_| {});
    let json = |i: usize, j: usize| mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(&files[i].1[j]).unwrap();
    let i = usize::from(files[0].0 != "tags/test:item/t");
    assert_eq!(json(i, 0), mod_api::serde_json::json!({
        "replace":true, "values":["#test:other","test:missing"], "remove":[]
    }));
    assert_eq!(json(i, 1)["values"], mod_api::serde_json::json!(["test:gone"]));
    assert_eq!(files[1-i].0, "tags/test:item/hidden");
    assert_eq!(json(1-i, 0)["values"], mod_api::serde_json::json!(["test:gone","test:red_box"]));
    for changed in [src.replace("getTags", "other"), src.replace("[x]", "[t]"),
                    src.replace("item", "block"), src.replace("remove('test:a')", "unknown()")] {
        assert!(compile(&changed).is_err());
    }
}

#[test]
fn viewer_uses_final_lists_and_filters_registered_items_before_exceptions() {
    use crate::recipes::{Globals, item_tags::Op};
    let input = r#"
        ServerEvents.tags("item", event => {
            event.add("c:hidden", Ingredient.of(/^demo:/).itemIds.filter(
                id => Array.isArray(global.hidden) && global.hidden.some(key => id.includes(key))))
            const parts = { gear: global.gears, rod: global.rods, blade: global.missing }
            for (const [suffix, list] of Object.entries(parts)) {
                if (!Array.isArray(list)) continue
                event.add("c:hidden", Ingredient.of(new RegExp(`^demo:.*${suffix}$`)).itemIds.filter(id => {
                    return !list.some(entry => {
                        const key = Array.isArray(entry) ? entry[0] : entry
                        return id.includes(key)
                    })
                }))
            }
            event.remove("c:hidden", ["demo:lead_gear", "demo:tiny_rod"])
        })
        RecipeViewerEvents.removeCategories(e => {
            if (Array.isArray(disabled)) {
                disabled.forEach(cat => { e.remove(cat) })
            }
        })
        RecipeViewerEvents.removeCategories(e => {
            const extra = ["m:x","m:y"]
            extra.forEach(cat => e.remove(cat))
        })"#;
    let compile = |src: &str, defs: &str| {
        let ids = ["demo:tin_gear","demo:lead_gear","demo:steel_gear","demo:tiny_rod",
            "other:tiny_rod","demo:gear_box","demo:lead_blade"].map(str::to_owned);
        let active = Active::default();
        let mut table = active.table(None)?;
        table.item_ids = Some(&ids);
        let mut globals = Globals::default();
        globals.load_startup("global.gears=[['tin','lead'],'steel'];global.rods=[];global.hidden=['tiny'];").unwrap();
        let files = vec![script("a.js",src.into())?.unwrap(),script("z.js",defs.into())?.unwrap()];
        compile_with_startup(files, table, globals)
    };
    let defs = "const disabled=[]; disabled.push('m:x','m:z');";
    let snap = compile(input,defs).unwrap().snapshot;
    assert_eq!(snap.removed_categories.iter().map(String::as_str).collect::<Vec<_>>(), ["m:x","m:y","m:z"]);
    let add = |id: &str| Op::Add { tag:"c:hidden".into(), items:vec![id.into()] };
    assert_eq!(snap.item_tags.as_ref(), &[
        add("demo:tiny_rod"), add("demo:lead_gear"), add("demo:tiny_rod"),
        Op::Remove {tag:"c:hidden".into(), item:"demo:lead_gear".into()},
        Op::Remove {tag:"c:hidden".into(), item:"demo:tiny_rod".into()},
    ]);
    assert!(snap.globals.literal(&["extra"]).is_err());
    assert!(compile(input,"").err().unwrap().contains("unresolved category list disabled"));
    for wrong in [input.replace("id.includes(key)", "id.endsWith(key)"),
        input.replace("entry[0]", "entry[1]"), input.replace("e.remove(cat)", "e.remove(other)")] {
        assert!(compile(&wrong,defs).is_err());
    }
}

#[test]
fn typed_listeners_follow_script_order_and_reload_ownership() {
    use crate::server_events::{Listener, Program};
    static LISTENER: Listener = Listener {
        owner: "test_login",
        compile: |path, event, _, _| {
            (event == "PlayerEvents.loggedIn" && path.contains("typed_"))
                .then(|| Ok(Arc::new(path.to_owned()) as Program))
        },
    };
    LISTENER.register();
    let active = Active::default();
    let loaded = ["test_login".to_owned()].into_iter().collect();
    let compile = |names: &[&str], enabled: bool| {
        let mut table = active.table(None).unwrap();
        table.loaded = enabled.then_some(&loaded);
        let files = names.iter().map(|name|
            script(name, "PlayerEvents.loggedIn(event => { handle(event) })".into()).unwrap().unwrap()
        ).collect();
        compile_scripts(files, table)
    };
    let files = ["typed_b.js", "typed_a.js"];
    let batch = compile(&files, true).unwrap().snapshot;
    let order = batch.callbacks.iter().map(|(listener, program)| {
        assert!(matches!(listener, crate::server_events::Compiler::Plain(l) if std::ptr::eq(*l, &LISTENER)));
        program.downcast_ref::<String>().unwrap().as_str()
    }).collect::<Vec<_>>();
    assert_eq!(order, ["server_scripts:typed_a.js", "server_scripts:typed_b.js"]);
    assert!(compile(&files, false).err().unwrap().contains("unbound server event"));
    assert!(compile(&["different.js"], true).err().unwrap().contains("unbound server event"));
    assert!(compile(&[], true).unwrap().snapshot.callbacks.is_empty());
}

#[test]
fn plugin_listeners_share_one_ordered_batch_only_while_owner_is_loaded() {
    static EVENT: crate::server_events::Event = crate::server_events::Event {
        owner: "test_owner", name: "ExampleEvents.collect",
        compile: |calls, _| Ok(Arc::new(calls.iter()
            .map(|call| call.steps[0].method.clone()).collect::<Vec<_>>())),
    };
    EVENT.register().unwrap();
    let active = Active::default();
    let loaded = ["test_owner".to_owned()].into_iter().collect();
    let compile = |files, enabled: bool| {
        let mut table = active.table(None).unwrap();
        table.loaded = enabled.then_some(&loaded);
        compile_scripts(files, table)
    };
    let files = || vec![
        script("b.js", "ExampleEvents.collect(e=>{ e.second() })".into()).unwrap().unwrap(),
        script("a.js", "ExampleEvents.collect(x=>{ x.first() })".into()).unwrap().unwrap(),
    ];
    assert!(compile(files(), false).err().unwrap().contains("unbound server event ExampleEvents.collect"));
    assert!(inputs::select(files(), None).unwrap().is_empty());
    let mut roots = files();
    roots.push(script("unrelated.js", "ExampleEvents.other(e=>{unsupported()})".into()).unwrap().unwrap());
    let selected = inputs::select(roots, Some(&loaded)).unwrap();
    assert_eq!(selected.len(), 2);
    let batch = compile(selected, true).unwrap().snapshot;
    let order = batch.events[EVENT.name].downcast_ref::<Vec<String>>().unwrap();
    assert_eq!(order, &["first", "second"]);
    assert!(compile(Vec::new(), true).unwrap().snapshot.events.is_empty());
}

#[test]
fn explicit_recipe_overrides_original_but_reserves_its_automatic_id() {
    use mod_api::serde_json::{self, json};
    let active = Active::default();
    let mut table = active.table(None).unwrap();
    let key = "minecraft:kjs/stick";
    let original = json!({"type":"minecraft:crafting_shapeless",
        "ingredients":["minecraft:oak_planks"],"result":{"id":"minecraft:stick"}});
    table.rows.insert(key.into(), original.clone());
    table.rows.insert("test:unchanged".into(), original);
    let file = script("replace.js", r#"ServerEvents.recipes(e=>{
        e.shapeless("minecraft:torch", ["minecraft:coal"]).id("minecraft:kjs/stick")
        e.shapeless("minecraft:stick", ["minecraft:bamboo"])
    })"#.into()).unwrap().unwrap();
    let published = compile_scripts(vec![file], table).unwrap();
    assert_eq!(published.originals.len(), 1);
    assert_eq!(published.originals[0].0, "recipe/test:unchanged");
    assert_eq!(published.added.len(), 1);
    assert_eq!(published.added[0].0, format!("recipe/{key}"));
    let winner = serde_json::from_slice::<serde_json::Value>(&published.added[0].1).unwrap();
    assert_eq!(winner["result"]["id"], "minecraft:torch");
    let plan = published.snapshot.output_plan.unwrap();
    let extra = plan.resolve_with_registry([(key.into(), winner)], None, |_| true, |_| {}).unwrap();
    assert_eq!(extra.len(), 1);
    assert_eq!(extra[0].0, "recipe/minecraft:kjs/stick_2");
}

#[test]
fn viewer_sync_replaces_connection_filters_and_clears_empty_reload() {
    use crate::viewer::{self, Removals};
    use mod_api::serde_json::json;
    let script = script("viewer.js", r#"
        RecipeViewerEvents.removeCategories(e => { e.remove('m:press'); });
        RecipeViewerEvents.removeEntries("item", e => {
            e.remove('m:token[m:job={type:"m:stone"}]')
            e.remove("m:other")
        })
    "#.into()).unwrap().unwrap();
    let snap = compile_scripts(vec![script], Active::default().table(None).unwrap()).unwrap().snapshot;
    let bytes = Removals::from_snapshot(&snap).encode().unwrap();
    #[cfg(feature = "jei")]
    {
        let files = RecipeFiles::default();
        let root = std::env::temp_dir().join(format!("kjs-jei-{}", std::process::id()));
        let folder = root.join("kubejs/client_scripts");
        fs::create_dir_all(&folder).unwrap();
        files.root.set(Ok(root.clone())).unwrap();
        crate::jei_plugin::register(&files);
        let check = |hidden: bool| {
            let mut rt = jei::Runtime::begin();
            rt.category("m:press", &["m:other"]).recipes.push("m:a".into());
            rt.category("m:mill", &[]).recipes.push("m:b".into());
            for (i, id) in ["m:token", "m:other", "m:kept", "m:tagged"].iter().enumerate() {
                let tags = if i == 3 { vec![jei::HIDDEN_TAG.to_owned()] } else { vec![] };
                rt.add_item(i, id, json!({"m:job":{"type":"m:stone"},"m:extra":2}),
                    "M", &tags, false, Vec::new).unwrap();
            }
            rt.finish();
            // Removing the catalyst first would skip hiding this category.
            assert_eq!(rt.categories[0].hidden, hidden);
            assert!(!rt.categories[1].hidden);
            jei::install(rt);
            let ids = jei::filtered_items(|rt, rows| rows.iter().map(|&i| rt.items[i].handle).collect::<Vec<_>>()).unwrap();
            assert_eq!(ids, if hidden { vec![2] } else { vec![0,1,2] });
        };
        let before = jei::revision();
        viewer::receive(&bytes).unwrap();
        assert!(jei::revision() > before);
        check(true);
        let before = jei::revision();
        assert!(viewer::receive(&bytes[..bytes.len()-1]).is_err());
        assert_eq!(jei::revision(), before);
        viewer::receive(&Removals::default().encode().unwrap()).unwrap();
        assert!(jei::revision() > before);
        check(false);
        viewer::receive(&bytes).unwrap();
        let before = jei::revision();
        viewer::disconnect();
        assert!(jei::revision() > before);
        check(false);
        let path = folder.join("items.js");
        fs::write(&path, r#"// requires: client
            RecipeViewerEvents.removeEntries("item", e => { e.remove("m:kept") })"#).unwrap();
        let before = jei::revision();
        crate::jei_plugin::reload(&files);
        assert!(jei::revision() > before);
        let mut rt = jei::Runtime::begin();
        rt.add_item(0, "m:kept", json!({}), "M", &[], false, Vec::new).unwrap();
        rt.finish();
        assert!(rt.filtered("").is_empty());
        fs::remove_file(path).unwrap();
        crate::jei_plugin::reload(&files);
        check(false);
        jei::stop();
        fs::remove_dir(folder).unwrap();
        fs::remove_dir(root.join("kubejs")).unwrap();
        fs::remove_dir(root).unwrap();
    }
    viewer::receive(&bytes).unwrap();
    let current = viewer::remote().unwrap();
    assert!(current.hides_category("m:press"));
    assert!(!current.hides_category("m:mill"));
    assert!(current.hides_item("m:token", &json!({"m:job":{"type":"m:stone"},"m:extra":2})));
    assert!(!current.hides_item("m:token", &json!({"m:job":{"type":"m:soil"}})));
    assert!(current.hides_item("m:other", &json!({})));
    assert!(viewer::receive(&bytes[..bytes.len()-1]).is_err());
    assert!(viewer::remote().unwrap().hides_category("m:press"));
    viewer::receive(&Removals::default().encode().unwrap()).unwrap();
    assert!(viewer::remote().is_none());
    viewer::receive(&bytes).unwrap();
    viewer::disconnect();
    assert!(viewer::remote().is_none());
}

#[test]
fn viewer_entry_removal_tests_required_components_without_hiding_the_whole_item() {
    use mod_api::serde_json::json;
    let source = r#"
        RecipeViewerEvents.removeEntries("item", e => {
            const groups = {
                crate: [
                    {special:'m:crate{"m:wood":"a"}'},
                    {special:'m:crate[m:wood="a",m:flat=true]'},
                    {first:-123,second:-456},
                    'm:other'
                ]
            }
            for (const [kind, rows] of Object.entries(groups)) {
                rows.forEach(row => {
                    let id
                    if (typeof row === "string") { id=row }
                    else if (row.special) { id=row.special }
                    else { id=`m:${kind}[m:main=${row.first},m:accent=${row.second}]` }
                    e.remove(Ingredient.of(id))
                })
            }
        })
    "#;
    let compile = |s: &str| {
        compile_scripts(vec![script("viewer.js",s.into())?.unwrap()], Active::default().table(None)?)
    };
    let entries = compile(source).unwrap().snapshot.removed_item_entries;
    assert_eq!(entries.len(), 4);
    let direct = json!({"m:wood":"a","m:flat":true,"m:other":4});
    assert!(entries[0].matches("m:crate",&json!({"minecraft:custom_data":{"m:wood":"a"}})));
    assert!(!entries[0].matches("m:crate",&direct));
    assert!(entries[1].matches("m:crate",&direct));
    assert!(!entries[1].matches("m:crate",&json!({"m:wood":"a"})));
    assert!(entries[2].matches("m:crate",&json!({"m:main":-123,"m:accent":-456,"m:wood":"b"})));
    assert!(!entries[2].matches("m:crate",&json!({"m:main":-123,"m:accent":-123})));
    assert!(entries[3].matches("m:other",&direct));
    assert!(!entries[3].matches("m:crate",&direct));
    for bad in [source.replace("row.second","row.third"), source.replace("flat=true","flat=broken"),
        source.replace("removeEntries(\"item\"", "removeEntries(\"fluid\"")] {
        assert!(compile(&bad).is_err());
    }
}

#[test]
fn registry_tag_edits_keep_bucket_items_and_fluid_ids_separate() {
    use crate::recipes::item_tags::{Op, Registry, apply_registry};
    use mod_api::serde_json::json;
    let source = r#"
        const input = ["z:oil_bucket","z:water","z:gas_bucket"]
        ServerEvents.tags("minecraft:fluid", e => {
            const fluids = input.map((id) => (id.endsWith("_bucket") ? id.slice(0,-7) : id))
            e.removeAllTagsFrom(fluids)
            e.add("z:hidden", fluids)
        })
        ServerEvents.tags("block", e => {
            e.removeAllTagsFrom("z:oil")
            e.add("z:empty")
        })
        ServerEvents.tags("item", e => { e.add("z:hidden", input) })"#;
    let compile = |src: &str| {
        let file = script("tags.js", src.into())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let snap = compile(source).unwrap().snapshot;
    assert_eq!(snap.fluid_tags.len(), 4);
    assert_eq!(snap.block_tags.len(), 2);
    assert_eq!(snap.item_tags[0], Op::Add { tag:"z:hidden".into(),
        items:vec!["z:oil_bucket".into(),"z:water".into(),"z:gas_bucket".into()] });
    assert!(snap.globals.literal(&["fluids"]).is_err());
    let mut files = vec![];
    for (kind, ops) in [(Registry::Fluid, &snap.fluid_tags), (Registry::Block, &snap.block_tags)] {
        apply_registry(kind, ops, &mut files, &Default::default(), |id| id != "z:gas",
            |visit| visit("z", "old", br#"{"values":["z:water","z:oil","z:oil_bucket"]}"#));
    }
    let values = |key: &str| {
        let (_,layers) = files.iter().find(|(k,_)| k == key).unwrap();
        mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(&layers[0]).unwrap()["values"].clone()
    };
    assert_eq!(values("tags/z:fluid/old"), json!(["z:oil_bucket"]));
    assert_eq!(values("tags/z:block/old"), json!(["z:water","z:oil_bucket"]));
    assert_eq!(values("tags/z:fluid/hidden"), json!(["z:oil","z:water"]));
    assert_eq!(values("tags/z:block/empty"), json!([]));
    for wrong in [source.replace("-7","-6"), source.replace("minecraft:fluid","Other:fluid")] {
        assert!(compile(&wrong).is_err());
    }
    let other = compile(&source.replace("minecraft:fluid","other:fluid")).unwrap().snapshot;
    assert!(other.fluid_tags.is_empty());
    let mut warnings = Vec::new();
    assert!(other.registry_events.resolve("other:fluid", None, |w| warnings.push(w)).unwrap().is_empty());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("other:fluid"));
}

#[test]
fn tag_removal_distinguishes_explicit_references_from_members() {
    use crate::recipes::item_tags::apply;
    let source = r##"
        const edits = [["t:logs", ["#t:a","#t:b"]],["t:logs","t:removed"]]
        ServerEvents.tags("item", e => {
            edits.forEach(pair => { e.remove(pair[0], pair[1]) })
            edits.forEach(pair => {
                const id = "t:old"
                e.removeAllTagsFrom(id)
            })
        })
    "##;
    let input = script("tags.js",source.into()).unwrap().unwrap();
    let snap = compile_scripts(vec![input],Active::default().table(None).unwrap()).unwrap().snapshot;
    let layer = br##"{"values":["t:old","t:a","#t:a",{"id":"#t:b"},"t:removed","#t:removed","#t:c"]}"##;
    let mut files = vec![("tags/t:item/logs".into(),vec![layer.to_vec()])];
    apply(&snap.item_tags,&mut files,&Default::default(),|_| true, |_| {});
    let result:mod_api::serde_json::Value = mod_api::serde_json::from_slice(&files[0].1[0]).unwrap();
    assert_eq!(result["values"],mod_api::serde_json::json!(["t:a","#t:removed","#t:c"]));
}

#[test]
fn nested_tag_removal_visits_unbound_layers_in_callback_order() {
    use crate::recipes::item_tags::apply;
    let src = r#"const rows = [
        {level: 2, children: [{id:'one'}, {id:'two'}]},
        {level: 3, children: [{id:'three'}]}
    ];
    ServerEvents.tags("item", e => {
        e.add("z:new", "z:one");
        rows.forEach(row => {
            const number = row.level
            row.children.forEach(child => {
                e.removeAllTagsFrom(`z:${child.id}`)
                e.add(`z:level${number}`, `z:${child.id}`)
                e.add("z:new", `z:${child.id}`)
            })
        })
    });"#;
    let compile = |source: &str| {
        let file = script("recipes/nested.js", source.into())?.unwrap();
        compile_scripts(vec![file], Active::default().table(None)?)
    };
    let compiled = compile(src).unwrap();
    let mut files = vec![
        ("tags/z:item/new".into(), vec![br##"{"values":["z:one","#z:one",{"id":"z:three","required":false}],"remove":["z:two"]}"##.to_vec()]),
        ("tags/z:block/new".into(), vec![br#"{"values":["z:one"]}"#.to_vec()]),
    ];
    apply(&compiled.snapshot.item_tags, &mut files, &Default::default(), |id| id != "z:two", |visit| {
        visit("z", "old", br#"{"values":["z:one","z:keep"]}"#);
    });
    let layer = |name: &str, i: usize| {
        let (_, layers) = files.iter().find(|(key, _)| key == name).unwrap();
        mod_api::serde_json::from_slice::<mod_api::serde_json::Value>(&layers[i]).unwrap()
    };
    use mod_api::serde_json::json;
    assert_eq!(layer("tags/z:item/old", 0), json!({"replace":true,"values":["z:keep"]}));
    assert_eq!(layer("tags/z:item/new", 0), json!({"values":["#z:one"],"remove":[]}));
    assert_eq!(layer("tags/z:item/new", 1)["values"], json!(["z:one","z:three"]));
    assert_eq!(layer("tags/z:item/level2", 0)["values"], json!(["z:one"]));
    assert_eq!(layer("tags/z:item/level3", 0)["values"], json!(["z:three"]));
    assert_eq!(layer("tags/z:block/new", 0)["values"], json!(["z:one"]));
    for changed in [src.replace("child.id", "child.missing"), src.replace("row.children", "row.level"),
                    src.replace("removeAllTagsFrom", "removeUnknown"), src.replace("child =>", "row =>")] {
        assert!(compile(&changed).is_err());
    }
}

#[test]
fn smithing_custom_and_edited_original_publish_station_inputs() {
    use mod_api::serde_json::{from_slice, json, Value};
    let source = r#"ServerEvents.recipes(e => {
        e.custom({type:"minecraft:smithing_transform",template:{item:"t:plate"},
            base:{item:"t:base"},addition:{item:"t:extra"},
            result:{id:"t:out",components:{"t:data":{item:"t:keep"}}}}).id("t:added")
        e.replaceInput({type:"minecraft:smithing_transform"}, "t:base", "t:new")
    })"#;
    let hit = compile_scripts(vec![script("smith.js", source.into()).unwrap().unwrap()],
        Active::default().table(None).unwrap()).unwrap();
    let added: Value = from_slice(&hit.added.iter().find(|(k,_)| k == "recipe/t:added").unwrap().1).unwrap();
    assert_eq!(added["template"], "t:plate");
    assert_eq!(added["base"], "t:base");
    assert_eq!(added["addition"], "t:extra");
    assert_eq!(added["result"], json!({"id":"t:out","components":{"t:data":{"item":"t:keep"}}}));
    let rows = [("t:original".into(), json!({"type":"minecraft:smithing_transform",
        "template":{"item":"t:plate"},"base":{"item":"t:base"},"addition":{"tag":"t:ores"},
        "result":{"id":"t:out"}}))];
    let mut layers = Vec::new();
    hit.snapshot.output_plan.unwrap().apply_to_layers(rows, Some(&Default::default()),
        |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    let layer = &layers.iter().find(|(k,_)| k == "recipe/t:original").unwrap().1;
    let edited: Value = from_slice(layer.last().unwrap()).unwrap();
    assert_eq!(edited["template"], "t:plate");
    assert_eq!(edited["base"], "t:new");
    assert_eq!(edited["addition"], "#t:ores");
}

#[test]
fn replace_input_uses_winning_originals_only() {
    use mod_api::serde_json::{json, Value};
    let source = r##"ServerEvents.recipes(e => {
        e.custom({type:"minecraft:crafting_shapeless", ingredients:["water_bucket"], result:{id:"a:out"}}).id("a:reuse")
        e.replaceInput({type:"minecraft:crafting_shapeless"}, "water_bucket", "#c:buckets/water")
        e.replaceInput({type:"minecraft:crafting_shaped"}, "lava_bucket", "#c:buckets/lava")
        e.remove({id:"a:old"})
    })"##;
    let active = Active::default();
    let hit = compile_scripts(vec![script("recipes/in.js", source.into()).unwrap().unwrap()],
        active.table(None).unwrap()).unwrap();
    let plan = hit.snapshot.output_plan.unwrap();
    assert!(plan.needs_item_tags() && plan.resolve([]).is_err());
    let water = json!({"type":"minecraft:crafting_shapeless","ingredients":[{"tag":"a:wet"},{"item":"a:other"}],"result":{"id":"a:out"}});
    let lava = json!({"type":"minecraft:crafting_shaped","pattern":["XX"],"key":{"X":"lava_bucket"},"result":{"id":"a:lava"}});
    let rows = [("a:reuse".into(), water.clone()),("a:old".into(), water.clone()),
        ("a:water".into(), water.clone()),("lava".into(), lava)];
    let tags = [("a:wet".to_owned(), ["minecraft:water_bucket".to_owned()].into())].into();
    let mut layers = vec![("recipe/a:water".into(), vec![water.to_string().into_bytes()])];
    plan.apply_to_layers(rows, Some(&tags), |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    assert_eq!(layers[0].1.len(), 2);
    let value = |id: &str| -> Value {
        let bytes = layers.iter().find(|(k,_)| k == id).unwrap().1.last().unwrap();
        mod_api::serde_json::from_slice(bytes).unwrap()
    };
    assert_eq!(value("recipe/a:water")["ingredients"], json!(["#c:buckets/water","a:other"]));
    assert_eq!(value("recipe/minecraft:lava")["key"]["X"], "#c:buckets/lava");
    assert!(!layers.iter().any(|(k,_)| k == "recipe/a:reuse" || k == "recipe/a:old"));
}

#[test]
fn merge_filters_follow_live_roles_and_ids_in_script_order() {
    use mod_api::serde_json::{from_slice, json, Value};
    let compile = |source: &str| compile_scripts(vec![script("filters.js", source.into()).unwrap().unwrap()],
        Active::default().table(None).unwrap()).unwrap().snapshot.output_plan.unwrap();
    let plan = compile(r##"ServerEvents.recipes(e => {
        e.custom({type:'minecraft:smelting',ingredient:'t:ore',result:{id:'t:bar'}}).id('t:added')
        e.remove({id:'t:removed'})
        e.forEachRecipe({type:'smelting',mod:'t',input:'#t:ores',output:['t:bar','t:alt']}, r => {
            r.merge({group:'ready',ingredient:'t:dust',result:{id:'t:new'}})
        })
        e.findRecipes({input:'t:dust'}).forEach(r => { r.id(r.getId()+'_moved') })
        e.forEachRecipe('t:one', r => { r.merge({experience:2}) })
        e.findRecipes({id:'t:one_moved',type:'smelting',group:'ready',
            or:[{input:'t:dust'},{mod:'other'}],not:{output:'t:bar'},output:'#t:products'
        }).forEach(r => { r.merge({cookingtime:50}) })
        e.forEachRecipe({group:'ready',input:'t:ore'}, r => { r.merge({stale:true}) })
    })"##);
    let base = json!({"type":"minecraft:smelting","ingredient":"t:ore","result":{"id":"t:bar"}});
    let rows = [("t:one".into(),base.clone()), ("t:removed".into(),base.clone()),
        ("t:added".into(),base.clone()), ("other:one".into(),base),
        ("t:reverse".into(),json!({"type":"minecraft:smelting","ingredient":"t:bar","result":{"id":"t:ore"}}))];
    let tags = [("t:ores".into(),["t:ore".to_owned()].into()),
        ("t:products".into(),["t:new".to_owned()].into())].into();
    let mut layers = Vec::new();
    plan.apply_to_layers(rows, Some(&tags), |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    assert_eq!(layers.len(), 2);
    let read = |key: &str| -> Value {
        from_slice(layers.iter().find(|(k,_)| k == key).unwrap().1.last().unwrap()).unwrap()
    };
    let one = read("recipe/t:one_moved");
    assert_eq!(one["experience"], 2);
    assert_eq!(one["cookingtime"], 50);
    assert_eq!(one["ingredient"], "t:dust");
    assert!(one.get("stale").is_none());
    assert_eq!(read("recipe_filter/kubejs:removed_originals")["filters"],
        json!([{"id":"t:one","remove":true},{"id":"t:removed","remove":true}]));

    let nested = compile(r##"ServerEvents.recipes(e=>{
        e.forEachRecipe({not:{or:[{output:'#t:products'},{mod:'skip'}]}}, r=>{r.merge({time:10})})
    })"##);
    assert!(nested.needs_item_tags() && nested.resolve([]).is_err());
    let unknown = compile("ServerEvents.recipes(e=>{e.forEachRecipe({output:'a:b'},r=>{r.merge({time:1})})})");
    let files = unknown.resolve([("t:x".into(),json!({"type":"t:unknown","result":{"id":"a:b"}}))]).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "recipe/t:x");
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap()["time"], 1);
}

#[test]
fn merge_only_does_not_require_tags_or_guess_unknown_output_roles() {
    use mod_api::serde_json::{from_slice, json, Value};
    let compile = |after: &str| {
        let source = format!("ServerEvents.recipes(e=>{{e.forEachRecipe('t:one', r=>{{r.merge({{time:20}})}});{after}}})");
        compile_scripts(vec![script("recipes/time.js", source).unwrap().unwrap()],
            Active::default().table(None).unwrap()).unwrap().snapshot.output_plan.unwrap()
    };
    let rows = || ["t:one", "t:two"].map(|id| (id.into(), json!({"type":"t:machine","time":10})));
    let plan = compile("");
    assert!(plan.has_replacements() && !plan.needs_item_tags());
    let files = plan.resolve(rows()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "recipe/t:one");
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap()["time"], 20);
    let plan = compile("e.remove({output:'t:product'})");
    let files = plan.resolve(rows()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "recipe/t:one");
}

#[test]
fn merge_reloads_json_in_order_and_only_publishes_surviving_originals() {
    use mod_api::serde_json::{from_slice, json, Value};
    let source = r#"ServerEvents.recipes(e => {
        e.custom({type:'minecraft:smelting',ingredient:'t:ore',result:{id:'t:bar'}}).id('t:added')
        e.replaceInput('t:one', 't:ore', 't:early')
        e.replaceOutput({type:'smelting'}, 't:bar', 't:early')
        e.forEachRecipe({type:'smelting'}, r => { r.merge({group:'first',experience:2}) })
        e.findRecipes('t:one').forEach(r => { r.merge({result:{id:'t:new'}}) })
        e.forEachRecipe({id:'t:two',type:'smelting'}, r => { r.merge({result:{id:'t:remove'}}) })
        e.remove({type:'minecraft:smelting',output:'t:remove'})
        e.replaceInput('t:one', 't:ore', 't:late')
        e.replaceOutput('t:one', 't:new', 't:final')
        e.findRecipes({input:'t:late'}).forEach(r => { r.id(r.getId() + '_moved') })
        e.forEachRecipe('t:three', r => { r.merge({experience:3}) })
    })"#;
    let hit = compile_scripts(vec![script("recipes/merge.js", source.into()).unwrap().unwrap()],
        Active::default().table(None).unwrap()).unwrap();
    let plan = hit.snapshot.output_plan.unwrap();
    let base = json!({"type":"minecraft:smelting","ingredient":"t:ore","result":{"id":"t:bar","count":3}});
    let rows = ["t:one","t:two","t:three","t:added"].map(|id| (id.into(), base.clone()));
    let mut layers = Vec::new();
    plan.apply_to_layers(rows, Some(&Default::default()), |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    let read = |key: &str| -> Value {
        from_slice(layers.iter().find(|(k,_)| k == key).unwrap().1.last().unwrap()).unwrap()
    };
    assert_eq!(layers.len(), 3);
    let one = read("recipe/t:one_moved");
    assert_eq!(one["group"], "first");
    assert_eq!(one["ingredient"], "t:late");
    assert_eq!(one["result"], json!({"id":"t:final"}));
    let three = read("recipe/t:three");
    assert_eq!(three["experience"], 3);
    assert_eq!(three["result"], base["result"]);
    assert_eq!(read("recipe_filter/kubejs:removed_originals")["filters"],
        json!([{"id":"t:one","remove":true},{"id":"t:two","remove":true}]));
}

#[test]
fn replace_output_uses_current_original_stack_and_later_filters() {
    use mod_api::serde_json::{from_slice, json, Value};
    let first = r##"ServerEvents.recipes(e => {
        e.custom({type:"minecraft:smelting",ingredient:"t:ore",result:{id:"t:raw"}}).id("t:reuse")
        e.replaceOutput({type:"smelting"}, "#t:raw", "t:middle")
        e.replaceOutput("t:one", "t:middle", "t:final")
        e.replaceOutput("t:same", "t:final", "t:final")
        e.replaceOutput("t:unknown", "t:raw", "t:final")
    })"##;
    let second = r#"ServerEvents.recipes(e => {
        e.remove({type:"minecraft:smelting",output:["t:raw","t:middle"]})
        e.replaceInput("t:one", "t:ore", "t:other")
        e.findRecipes({input:'t:other'}).forEach(r => { r.id(r.getId() + '_moved') })
    })"#;
    let hit = compile_scripts(vec![
        script("recipes/a.js", first.into()).unwrap().unwrap(),
        script("recipes/b.js", second.into()).unwrap().unwrap(),
    ], Active::default().table(None).unwrap()).unwrap();
    let plan = hit.snapshot.output_plan.unwrap();
    let base = json!({"type":"minecraft:smelting","ingredient":"t:ore","experience":2,
        "result":{"id":"t:raw","count":3,"components":{"minecraft:damage":1}}});
    let mut same = base.clone();
    same["result"]["id"] = json!("t:final");
    let rows = [("t:one".into(), base.clone()), ("t:two".into(), base.clone()),
        ("t:reuse".into(), base), ("t:same".into(), same),
        ("t:unknown".into(), json!({"type":"minecraft:smithing_trim","template":"t:a","base":"t:b","addition":"t:c","result":{"id":"t:raw"}}))];
    let tags = [("t:raw".to_owned(), ["t:raw".to_owned()].into())].into();
    let mut layers = Vec::new();
    plan.apply_to_layers(rows, Some(&tags), |_| true, |_| {}, &mut layers, |_,_| Ok(())).unwrap();
    let read = |key: &str| -> Value {
        from_slice(layers.iter().find(|(k,_)| k == key).unwrap().1.last().unwrap()).unwrap()
    };
    assert_eq!(layers.len(), 3);
    let one = read("recipe/t:one_moved");
    assert_eq!(one["result"], json!({"id":"t:final","count":3}));
    assert_eq!(one["ingredient"], "t:other");
    assert_eq!(one["experience"], 2);
    let same = read("recipe/t:same");
    assert_eq!(same["result"], one["result"]);
    assert_eq!(same["ingredient"], "t:ore");
    assert_eq!(read("recipe_filter/kubejs:removed_originals")["filters"],
        json!([{"id":"t:one","remove":true},{"id":"t:two","remove":true}]));
}

#[test]
fn output_filters_target_original_roles_and_protect_reused_ids() {
    use mod_api::serde_json::{json, Value};
    let compile = |selector: &str, match_json| {
        let source = format!(r#"ServerEvents.recipes(e => {{
            e.custom({{type:"minecraft:crafting_shapeless", ingredients:["a:b"], result:{{id:"a:out"}}}}).id("a:reuse")
            e.remove({selector})
        }})"#);
        let active = Active::default();
        let mut table = active.table(None)?;
        table.match_json = match_json;
        compile_scripts(vec![script("recipes/out.js", source)?.unwrap()], table)
    };
    let selector = "{output:['a:out','a:other','a:out']}";
    let published = compile(selector, true).unwrap();
    let plan = published.snapshot.output_plan.unwrap();
    let recipe = json!({"type":"minecraft:crafting_shaped","result":{"id":"a:out"}});
    let rows = [
        ("a:reuse".into(),recipe.clone()), ("_hidden".into(),recipe.clone()),
        ("vanilla".into(),recipe.clone()), ("a:removed".into(),recipe),
        ("a:in".into(), json!({"type":"minecraft:smelting","ingredient":"a:out","result":{"id":"a:keep"}})),
        ("a:trim".into(), json!({"type":"minecraft:smithing_trim","result":{"id":"a:out"}})),
    ];
    let bytes = plan.resolve(rows).unwrap().pop().unwrap().1;
    assert_eq!(mod_api::serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"filters":[
        {"id":"minecraft:vanilla","remove":true}, {"id":"a:removed","remove":true}
    ]}));
    let unknown = [("a:x".into(),json!({"type":"a:unknown","result":{"id":"a:out"}}))];
    let removed = plan.resolve(unknown.clone()).unwrap().pop().unwrap().1;
    assert_eq!(mod_api::serde_json::from_slice::<Value>(&removed).unwrap(),
        json!({"filters":[{"id":"a:x","remove":true}]}));
    assert!(compile(selector, false).unwrap().snapshot.output_plan.unwrap().resolve(unknown).unwrap().is_empty());
    for bad in ["{output:[]}", "{output:['a:out','#a:tag']}", "{output:'a:out',type:42}",
        "{output:'a:out',type:'a:test',id:'a:x'}", "{output:[],type:'a:test'}"] {
        assert!(compile(bad, true).is_err());
    }
}

#[test]
fn output_removals_keep_each_type_intersection_and_skip_unrelated_schemas() {
    use mod_api::serde_json::{from_slice, json, Value};
    let source = r#"ServerEvents.recipes(event => {
        const rows = [{output:'a:first'}, {output:'a:second'}];
        rows.forEach(recipe => {
            event.remove({output: recipe.output, type: "minecraft:smelting"});
        });
        event.remove({type:'minecraft:blasting', output:['a:third','a:fourth']});
        event.custom({type:'minecraft:smelting', result:{id:'a:first'}}).id('a:reuse');
    })"#;
    let active = Active::default();
    let prepare = |source: &str| {
        let file = script("recipes/intersect.js", source.into()).unwrap().unwrap();
        compile_scripts(vec![file], active.table(None).unwrap()).unwrap().snapshot.output_plan.unwrap()
    };
    let plan = prepare(source);
    let row = |id: &str, kind: &str, output: &str| (id.to_owned(), json!({"type":kind,"result":{"id":output}}));
    let rows = [
        row("a:one", "minecraft:smelting", "a:first"),
        row("b:two", "minecraft:smelting", "a:second"),
        row("a:three", "minecraft:blasting", "a:third"),
        row("a:wrong_type", "minecraft:blasting", "a:first"),
        row("a:wrong_item", "minecraft:smelting", "a:third"),
        row("a:reuse", "minecraft:smelting", "a:first"),
        row("a:_hidden", "minecraft:smelting", "a:first"),
        row("a:unknown", "other:no_schema", "a:first"),
    ];
    let files = plan.resolve(rows).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap(), json!({"filters":[
        {"id":"a:one","remove":true}, {"id":"b:two","remove":true}, {"id":"a:three","remove":true}
    ]}));
    assert!(plan.resolve([row("a:one", "minecraft:smelting", "a:third")]).unwrap().is_empty());
    let mixed = prepare(&source.replace("event.custom", "event.remove({output:'a:any'}); event.custom"));
    let files = mixed.resolve([
        row("a:typed", "minecraft:smelting", "a:first"),
        row("a:both", "minecraft:smelting", "a:any"),
        row("a:global", "minecraft:smoking", "a:any"),
        row("a:keep", "minecraft:smoking", "a:first"),
    ]).unwrap();
    assert_eq!(from_slice::<Value>(&files[0].1).unwrap(), json!({"filters":[
        {"id":"a:typed","remove":true}, {"id":"a:both","remove":true}, {"id":"a:global","remove":true}
    ]}));
}

#[test]
fn find_recipes_renames_only_surviving_original_inputs_in_script_order() {
    use mod_api::serde_json::{from_slice, json, Value};
    let source = r#"ServerEvents.recipes(e => {
        e.remove({id:/^t:retired/});
        e.custom({type:'minecraft:crafting_shapeless', ingredients:['t:stone'], result:{id:'t:out'}}).id('t:added');
        e.replaceInput('t:before', 't:ore', 't:stone');
        e.findRecipes({input:'t:stone'}).forEach(r => { r.id(r.getId() + '_manual_only') });
        e.replaceInput('t:after', 't:ore', 't:stone');
    })"#;
    let file = script("recipes/rename.js", source.into()).unwrap().unwrap();
    let compiled = compile_scripts(vec![file], Active::default().table(None).unwrap()).unwrap();
    assert_eq!(compiled.added[0].0, "recipe/t:added");
    let plan = compiled.snapshot.output_plan.unwrap();
    let tags = [("t:tools".into(), ["t:stone".into()].into())].into();
    let row = |id: &str, input: &str| (id.to_owned(), json!({
        "type":"minecraft:crafting_shapeless","ingredients":[input],"result":{"id":"t:stone"}
    }));
    let mut layers = Vec::new();
    plan.apply_to_layers([
        row("t:before","t:ore"), row("t:after","t:ore"), row("t:tool","#t:tools"),
        row("t:result","t:ore"), row("t:added","t:stone"), row("t:retired_a","t:stone")
    ], Some(&tags), |_| true, |_| {}, &mut layers, |id, body| {
        assert!(matches!(id,"t:before_manual_only"|"t:after"|"t:tool_manual_only"));
        assert_eq!(body["_kubejs_changed_marker"],json!({"source":"","line":0}));
        Ok(())
    }).unwrap();
    assert_eq!(layers.len(),4);
    assert_eq!(from_slice::<Value>(&layers[3].1[0]).unwrap(), json!({"filters":[
        {"id":"t:before","remove":true},{"id":"t:tool","remove":true},{"id":"t:retired_a","remove":true}
    ]}));
    let conflict = [row("t:x","t:stone"),row("t:x_manual_only","t:other")];
    let result = plan.resolve_with_registry(conflict, Some(&tags), |_| true, |_| panic!()).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, "recipe_filter/kubejs:removed_originals");
}

#[test]
fn recipe_platform_guards_follow_the_current_inventory() {
    let helper = "function emit(e, id) {e.custom({type:'t:test'}).id(id)}";
    let source = r#"ServerEvents.recipes(e => {
        if (Platform.isLoaded("t")) { emit(e, "t:loaded"); }
        if (Platform.isLoaded("u")) { emit(e, "u:loaded"); }
    })"#;
    let active = Active::default();
    for name in ["t","u"] {
        let loaded = [name.to_owned()].into();
        let mut table = active.table(None).unwrap();
        table.loaded = Some(&loaded);
        let published = compile_scripts(vec![
            script("recipes/helper.js", helper.into()).unwrap().unwrap(),
            script("recipes/loaded.js", source.into()).unwrap().unwrap(),
        ], table).unwrap();
        assert_eq!(published.added.len(), 1);
        assert_eq!(published.added[0].0, format!("recipe/{name}:loaded"));
    }
}

#[test]
fn removal_metadata_keeps_exceptions_and_reads_the_current_id() {
    use mod_api::serde_json::{from_slice, json, Value};
    let source = r#"ServerEvents.recipes(e => {
        e.findRecipes({input:'t:stone'}).forEach(r => { r.id(r.getId() + '_kept') });
        e.remove({not:[{id:'t:one_kept'}, {id:'t:two'}], mod:'t'});
    })"#;
    let file = script("recipes/except.js", source.into()).unwrap().unwrap();
    let plan = compile_scripts(vec![file], Active::default().table(None).unwrap()).unwrap().snapshot.output_plan.unwrap();
    let row = |id: &str, ingredient: &str| (id.to_owned(),json!({"type":"minecraft:smelting","ingredient":ingredient}));
    let output = plan.resolve_with_registry([
        row("t:one","t:stone"), row("t:two","t:coal"), row("t:three","t:stone"), row("u:three","t:coal")
    ], Some(&Default::default()), |_| true, |_| {}).unwrap();
    assert_eq!(output.len(), 2);
    assert_eq!(output[1].0,"recipe/t:one_kept");
    assert_eq!(from_slice::<Value>(&output[0].1).unwrap(), json!({"filters":[
        {"id":"t:one","remove":true},{"id":"t:three","remove":true}
    ]}));
}

#[test]
fn removal_id_defaults_to_minecraft_and_preserves_the_full_path() {
    use mod_api::serde_json::{self, Value, json};
    let source = r#"ServerEvents.recipes(e => {
        const ids = ["owner/group/result", "owner:exact", "owner/group/result"]
        ids.forEach(id => { e.remove({id:id}) })
    })"#;
    let file = script("remove.js", source.into()).unwrap().unwrap();
    let compiled = compile_scripts(vec![file], Active::default().table(None).unwrap()).unwrap();
    let originals = ["owner:group/result", "minecraft:owner/group/result", "owner:exact", "owner:exact2"]
        .map(|id| (id.to_owned(), json!({"type":"owner:machine"})));
    let output = compiled.snapshot.output_plan.unwrap().resolve(originals).unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(serde_json::from_slice::<Value>(&output[0].1).unwrap(), json!({"filters":[
        {"id":"minecraft:owner/group/result","remove":true}, {"id":"owner:exact","remove":true}
    ]}));
}

#[test]
fn nested_arrays_preserve_outer_rows_and_filtered_original_ids() {
    use mod_api::serde_json::{self, Value, json};
    let src = r#"
        function emit(e, pair, id) {
            e.custom({type:"t:mix", tag:pair[0], count:pair[1] ?? 1}).id(id)
        }
        ServerEvents.recipes(e => {
            const ores = [{id:"a"}, {id:"b"}]
            const forms = ["ingot", "dust"]
            ores.forEach(ore => {
                forms.forEach(form => {
                    const tag = `t:${form}/${ore.id}`
                    emit(e, [tag,0], `t:${ore.id}_${form}`)
                })
                emit(e, ["t:single"], `t:${ore.id}`)
            })
            const ids = ["t:a","t:old","t:absent"]
            ids.forEach(id => { e.remove({id:id}) })
        })
    "#;
    let compile = |src:String| compile_scripts(vec![script("mix.js",src)?.unwrap()],Active::default().table(None)?);
    let hit = compile(src.into()).unwrap();
    assert_eq!(hit.added.iter().map(|r|r.0.as_str()).collect::<Vec<_>>(),
        ["recipe/t:a_ingot","recipe/t:a_dust","recipe/t:a","recipe/t:b_ingot","recipe/t:b_dust","recipe/t:b"]);
    let data = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap();
    assert_eq!(data(4),json!({"type":"t:mix","tag":"t:dust/b","count":0}));
    assert_eq!(data(5)["count"],1);
    let original = ["t:a","t:other","t:old"].map(|key|(key.into(),json!({"type":"t:mix"})));
    let filters = hit.snapshot.output_plan.unwrap().resolve(original).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&filters[0].1).unwrap(),json!({"filters":[{"id":"t:old","remove":true}]}));
    assert!(compile(src.replace("forms.forEach(form", "forms.forEach(ore")).is_err());
    assert!(compile(src.replace("[\"t:single\"]","[tag]")).is_err());
}

#[test]
fn registry_branch_precedes_recipe_call_and_pair_defaults_are_overload_specific() {
    use mod_api::serde_json::{self,Value,json};
    let src = r#"
        function melt(e, output, id) {
            let name
            let amount
            if (typeof output === "string") {
                name = output
                amount = 90
            } else {
                name = output[0]
                amount = output[1]
            }
            e.custom({type:"t:melt",result:{id:name,amount:amount}}).id(id)
        }
        function forge(e, items) {
            const ingredients = items.map((it)=>{ return {item:it} })
            e.custom({type:"t:forge",ingredients:ingredients}).id("t:forge")
        }
        ServerEvents.recipes(e=>{
            const rows=[["a"],["b",false],["other",true],["missing"]]
            rows.forEach(row=>{
                const m=row[0]
                if (m === "other") { return }
                if (row[1] !== false) {
                    if (Item.exists(`t:${m}`)) {
                        melt(e,"t:metal",`t:${m}`)
                    }
                }
            })
            melt(e,["t:metal",180],"t:clump")
            forge(e,["t:a","t:b","t:b"])
        })
    "#;
    let active = Active::default();
    let compile = |items:Option<&[String]>| {
        let mut table = active.table(None).unwrap();
        table.item_ids = items;
        compile_scripts(vec![script("metals.js",src.into()).unwrap().unwrap()],table)
    };
    assert!(compile(None).err().unwrap().contains("Item.exists"));
    let hit = compile(Some(&["t:a".into(),"t:b".into(),"t:other".into()])).unwrap();
    assert_eq!(hit.added.iter().map(|r|r.0.as_str()).collect::<Vec<_>>(),["recipe/t:a","recipe/t:clump","recipe/t:forge"]);
    let data = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap();
    assert_eq!(data(0)["result"]["amount"],90);
    assert_eq!(data(1)["result"]["amount"],180);
    assert_eq!(data(2)["ingredients"],json!([{"item":"t:a"},{"item":"t:b"},{"item":"t:b"}]));
}

#[test]
fn removal_list_preserves_singleton_wrapper_and_ignores_additions() {
    use mod_api::serde_json::{self,Value,json};
    let resolve = |ids:&str| {
        let src = r#"
          const keys = LIST
          ServerEvents.recipes(e=>{
            e.custom({type:"t:x"}).id("t:added")
            if (Array.isArray(keys) && keys.length > 0) { e.remove(keys) }
          })
        "#.replace("LIST",ids);
        let hit = compile_scripts(vec![script("remove.js",src).unwrap().unwrap()],Active::default().table(None).unwrap()).unwrap();
        let plan = hit.snapshot.output_plan.unwrap();
        let rows = ["t:one","t:two","t:other","t:added"].map(|k|(k.to_owned(),json!({"type":"t:x"})));
        let files = plan.resolve(rows).unwrap();
        let Some((_, body)) = files.first() else { return json!([]) };
        serde_json::from_slice::<Value>(body).unwrap()["filters"].clone()
    };
    assert_eq!(resolve("[]"),json!([]));
    assert_eq!(resolve("['t:one','t:one','t:two','t:added']"),
        json!([{"id":"t:one","remove":true},{"id":"t:two","remove":true}]));
    assert_eq!(resolve("['t:one']"),json!([
        {"id":"t:one","remove":true},{"id":"t:two","remove":true},{"id":"t:other","remove":true}
    ]));
}

#[test]
fn guarded_outputs_use_the_current_tag_stack_and_only_reserve_present_ids() {
    use mod_api::serde_json::{self,Value,json};
    let src = r##"
        function isTag(value) { return false }
        function emit(e, item, id) {
            const tagged = item.startsWith("#") || item.startsWith("c:")
            const tag = item.startsWith("#") ? item.slice(1) : item
            let result
            if (tagged) {
                if (Ingredient.of(`#${tag}`).stacks.empty) {
                    console.warn(`missing tag ${tag}`)
                    return
                }
                result = {tag:tag}
            } else {
                if (Item.of(item).isEmpty()) {
                    console.warn(`missing item ${item}`)
                    return
                }
                result = {item:item}
            }
            e.custom({type:"t:process",result:result}).id(id)
        }
        ServerEvents.recipes(e=>{
            emit(e,"#x:test","t:first")
            emit(e,"c:dust","t:dust")
            emit(e,"t:bar","t:bar")
            emit(e,"minecraft:air","t:air")
        })
    "##;
    let compile = |s:String| compile_scripts(vec![script("check.js",s)?.unwrap()],Active::default().table(None)?);
    let plan = compile(src.replace("tagged","isTag")).unwrap().snapshot.output_plan.unwrap();
    assert!(plan.needs_item_tags());
    assert!(plan.resolve([]).is_err());
    let mut tags = std::collections::HashMap::from([
        ("x:test".to_owned(),std::collections::HashSet::from(["t:missing".to_owned(),"minecraft:air".to_owned()])),
        ("c:dust".to_owned(),Default::default()),
    ]);
    let known = |k:&str| matches!(k,"t:bar"|"minecraft:air");
    let mut warnings = Vec::new();
    let rows = plan.resolve_with_registry([],Some(&tags),known,|s|warnings.push(s.to_owned())).unwrap();
    assert_eq!(warnings,["missing tag x:test","missing tag c:dust","missing item minecraft:air"]);
    assert_eq!(rows.len(),1);
    assert_eq!(rows[0].0,"recipe/t:bar");
    for values in tags.values_mut() { values.insert("t:bar".to_owned()); }
    let rows = plan.resolve_with_registry([],Some(&tags),known,|_|{}).unwrap();
    let data = |i:usize| serde_json::from_slice::<Value>(&rows[i].1).unwrap();
    assert_eq!(rows.len(),3);
    assert_eq!(data(0)["result"],json!({"tag":"x:test"}));
    assert_eq!(data(1)["result"],json!({"tag":"c:dust"}));
    assert_eq!(data(2)["result"],json!({"item":"t:bar"}));
    let collision = compile(src.replace("t:first","t:bar")).unwrap().snapshot.output_plan.unwrap();
    assert!(collision.resolve_with_registry([],Some(&Default::default()),known,|_|{}).is_ok());
    let mut messages = Vec::new();
    let results = collision.resolve_with_registry([],Some(&tags),known,|s|messages.push(s.to_owned())).unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(serde_json::from_slice::<Value>(&results[0].1).unwrap()["result"],json!({"item":"t:bar"}));
    assert_eq!(messages.iter().filter(|s| s.contains("same ID")).count(), 1);
    assert!(compile(src.replace("stacks.empty","stacks.full")).is_err());
}

#[test]
fn nested_members_keep_local_variants_and_select_the_original_namespace() {
    use mod_api::serde_json::{self, Value, json};
    let src = r#"
        let variants = ["outside"]
        const forms = [["ore", ["a","b"]], ["block", ["c"]]]
        const groups = [{owner:"stock",items:["iron","quartz"]},{owner:"extra",items:["tin"]}]
        function ore(name, form) {
            const base = ["iron","quartz"]
            if (base.includes(name)) {
                // Prefer the base registry's variants.
                if (form === "stone") { return `base:${name}_ore` }
                if (name === "quartz" && form === "hot") { return "base:hot_quartz" }
            }
            return `extra:${name}_${form}`
        }
        function add(e, values, id) { e.custom({type:"t:ore",values:values}).id(id) }
        ServerEvents.recipes(e=>{
            const stock = ["stock"]
            groups.forEach(group=>{
                const owner = group.owner
                const rows = group.items
                rows.forEach(m=>{
                    let prefix = "pack"
                    if (stock.includes(owner)) {
                        prefix = "stock"
                        forms.forEach(([kind,variants])=>{
                            variants.forEach(v=>{
                                e.remove({id:`t:${m}/${kind}/${v}`})
                            })
                        })
                    }
                    add(e,[ore(m,"stone"),ore(m,"hot")],`${prefix}:${m}`)
                })
            })
            variants.forEach(v=>{ e.custom({type:"t:end"}).id(`t:${v}`) })
        })
    "#;
    let compile = |text:String| compile_scripts(vec![script("nested.js",text)?.unwrap()],Active::default().table(None)?);
    let hit = compile(src.into()).unwrap();
    assert_eq!(hit.added.iter().map(|(id,_)|id.as_str()).collect::<Vec<_>>(),
        ["recipe/stock:iron","recipe/stock:quartz","recipe/pack:tin","recipe/t:outside"]);
    let values = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap()["values"].clone();
    assert_eq!(values(0),json!(["base:iron_ore","extra:iron_hot"]));
    assert_eq!(values(1),json!(["base:quartz_ore","base:hot_quartz"]));
    assert_eq!(values(2),json!(["extra:tin_stone","extra:tin_hot"]));
    let original = ["t:iron/ore/a","t:iron/ore/b","t:quartz/block/c","t:tin/ore/a","t:iron/ore/outside"]
        .map(|key|(key.into(),json!({"type":"t:ore"})));
    let filters = hit.snapshot.output_plan.unwrap().resolve(original).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&filters[0].1).unwrap(),json!({"filters":[
        {"id":"t:iron/ore/a","remove":true},{"id":"t:iron/ore/b","remove":true},{"id":"t:quartz/block/c","remove":true}
    ]}));
    assert!(compile(src.replace("prefix = \"stock\"","owner = \"stock\"")).is_err());
    assert!(compile(src.replace("kind,variants","kind,rows")).is_err());
}

#[test]
fn indexed_outputs_keep_both_first_row_branches_and_reuse_only_the_current_object() {
    use mod_api::serde_json::{self, Value, json};
    let src = r#"
        function crush(e, rows, key) {
            var main = {}
            var by = []
            rows.forEach(function (r, i) {
                if (!r || !r[0]) return
                if (i === 0 || r.length < 3 || r[2] === undefined) {
                    main.id = r[0]
                    if (r[1] !== undefined) main.count = r[1]
                }
                if (r.length > 2 && r[2] !== undefined) {
                    by.push({chance:r[2], output:{item:r[0]}})
                }
            })
            e.custom({type:"t:crush", result:main, secondaries:by}).id(key)
        }
        ServerEvents.recipes(e=>{
            crush(e,[["t:a",2,0],null,["",1],["t:b"],["t:c",9,0.25]],"t:one")
            crush(e,[["t:d",1,0.5]],"t:two")
            crush(e,[["t:e"]],"t:three")
        })
    "#;
    let compile = |s: String| compile_scripts(vec![script("outputs.js",s).unwrap().unwrap()],Active::default().table(None).unwrap());
    let hit = compile(src.into()).unwrap();
    let data = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap();
    assert_eq!(data(0)["result"],json!({"id":"t:b","count":2}));
    assert_eq!(data(0)["secondaries"],json!([{"chance":0,"output":{"item":"t:a"}},{"chance":0.25,"output":{"item":"t:c"}}]));
    assert_eq!(data(1)["result"],json!({"id":"t:d","count":1}));
    assert_eq!(data(1)["secondaries"][0]["output"]["item"],"t:d");
    assert_eq!(data(2)["result"],json!({"id":"t:e"}));
    assert_eq!(data(2)["secondaries"],json!([]));
    assert!(compile(src.replace("i === 0","i === 1")).is_err());
    assert!(compile(src.replace("by.push","rows.push")).is_err());
}

#[test]
fn counted_input_and_destructured_output_have_independent_defaults() {
    use mod_api::serde_json::{self, Value, json};
    let src = r#"
        function press(e, t, out, key) {
            const [id, n] = out
            let input
            if (Array.isArray(t)) {
                input = {basePredicate:{tag:t[0]},count:t[1] ?? 3}
            } else {
                input = {tag:t}
            }
            e.custom({type:"t:press",input:input,result:{id:id,count:n ?? 2}}).id(key)
        }
        ServerEvents.recipes(e=>{
            press(e,["c:ore",4],["t:a"],"t:gear")
            press(e,"c:sheet",["t:b",0],"t:wire")
            press(e,["c:ingot",null],["t:c",1],"t:rod")
        })
    "#;
    let hit = compile_scripts(vec![script("press.js",src.into()).unwrap().unwrap()],Active::default().table(None).unwrap()).unwrap();
    let data = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap();
    assert_eq!(data(0)["input"],json!({"basePredicate":{"tag":"c:ore"},"count":4}));
    assert_eq!(data(0)["result"]["count"],2);
    assert_eq!(data(1)["input"],json!({"tag":"c:sheet"}));
    assert_eq!(data(1)["result"]["count"],0);
    assert_eq!(data(2)["input"]["count"],3);
    assert_eq!(data(2)["result"]["count"],1);
}

#[test]
fn output_projection_distinguishes_missing_zero_and_disabled() {
    use mod_api::serde_json::{self, Value, json};
    let src = r#"
        function mill(e, rows, id, bonus) {
            const outputs = rows.map(function ([item,n,p]) {
                var result = {chance:p !== undefined ? p : 1.0, item:{id:item}}
                if (n !== undefined) { result.item.count = n }
                return result
            })
            const recipe = {type:"t:mill",outputs:outputs}
            if (bonus === false) { recipe.bonus = "none" }
            e.custom(recipe).id(id)
        }
        function cut(e, rows) {
            e.custom({type:"t:cut",results:rows.filter(Boolean).map(([item,n]) =>
                ({id:item,amount:n ?? 1,count:n || 1}))}).id("t:cut")
        }
        ServerEvents.recipes(e=>{
            mill(e,[["t:a",2,0],["t:b"]],"t:one",false)
            mill(e,[["t:c",Math.max(1,Math.floor(5/2))]],"t:two")
            cut(e,[null,["t:x",0],["t:y"]])
        })
    "#;
    let hit = compile_scripts(vec![script("mill.js",src.into()).unwrap().unwrap()],Active::default().table(None).unwrap()).unwrap();
    let data = |i:usize| serde_json::from_slice::<Value>(&hit.added[i].1).unwrap();
    assert_eq!(data(0)["bonus"],"none");
    assert_eq!(data(0)["outputs"],json!([{"chance":0,"item":{"id":"t:a","count":2}},{"chance":1.0,"item":{"id":"t:b"}}]));
    assert!(data(1).get("bonus").is_none());
    assert_eq!(data(1)["outputs"][0]["item"]["count"],2);
    assert_eq!(data(2)["results"],json!([{"id":"t:x","amount":0,"count":1},{"id":"t:y","amount":1,"count":1}]));
}

#[test]
fn nested_local_recipes_use_outer_parameters_and_cleaned_ids() {
    use mod_api::serde_json::{self, Value, json};
    let source = r#"
        ServerEvents.recipes(function(e) {
          e.remove({type:"t:grow"})
          var soils=[{item:"t:dirt",time:120},{item:"t:soil",time:40}]
          function clean(s) {
            var pos=s.indexOf("[");
            if(pos !== -1){ return s.substring(0,pos); }
            return s;
          }
          function grow(seed,product) {
            var parts=product.split(":");
            var name=parts[1];
            for(var i=0;i<soils.length;i++){
              var soil=soils[i];
              e.custom({type:"t:grow",input:seed,output:product,soil:soil.item,ticks:soil.time})
                .id("t:"+clean(name)+"_"+clean(soil.item).split(":")[1]);
            }
          }
          var rows=[["t:seed","t:crop[condition]"],["t:kernel","t:grain"]]
          for(var j=0;j<rows.length;j++){var row=rows[j];grow(row[0],row[1]);}
          function stem(key,n){ e.custom({type:"t:stem",n:n}).id(key) }
          for(var k=0;k<soils.length;k++){var s=soils[k];var key=s.item;var n=s.time;stem(key,n);}
        })
    "#;
    let compile = |s:String| compile_scripts(vec![script("grow.js",s)?.unwrap()],Active::default().table(None)?);
    let result = compile(source.into()).unwrap();
    let keys: Vec<_> = result.added.iter().map(|r|r.0.as_str()).collect();
    assert_eq!(keys,["recipe/t:crop_dirt","recipe/t:crop_soil","recipe/t:grain_dirt","recipe/t:grain_soil","recipe/t:dirt","recipe/t:soil"]);
    let row: Value = serde_json::from_slice(&result.added[1].1).unwrap();
    assert_eq!(row,json!({"type":"t:grow","input":"t:seed","output":"t:crop[condition]","soil":"t:soil","ticks":40}));
    let plan = result.snapshot.output_plan.unwrap();
    let files = plan.resolve(["t:old","t:grain_soil","_skip"].map(|key|(key.into(),json!({"type":"t:grow"})))).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&files[0].1).unwrap(),json!({"filters":[{"id":"t:old","remove":true}]}));
    assert!(compile(source.replace("s.substring(0,pos)", "s.substring(1,pos)")).is_err());
    assert!(compile(source.replace(".id(key)", "")).err().unwrap().contains("unverified custom recipe ID"));
}

#[test]
fn recipe_console_does_not_publish_a_recipe() {
    let source = r#"ServerEvents.recipes(e => {
        console.log("starting recipe callback")
        e.custom({type:"a:b"}).id("a:example")
    })"#;
    let script = script("recipes/console.js", source.into()).unwrap().unwrap();
    let result = compile_scripts(vec![script], Active::default().table(None).unwrap()).unwrap();
    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].0, "recipe/a:example");
}

#[test]
fn server_script_directives() {
    let mut scripts = Vec::new();
    for (name, header) in [
        ("Z", "// priority: 9\n// priority = 0"),
        ("a", "// ignore: true\n// ignore false"),
        ("last", "// priority: -1"),
        ("first", "// priority: 1"),
        ("ignored", "// ignored: true\n// requires: client"),
        ("skip", "// ignore: true"),
    ] {
        let source = format!(
            "{header}\nServerEvents.recipes((e)=>{{e.custom({{type:'a:b'}}).id('a:{}')}})",
            name.to_ascii_lowercase()
        );
        scripts.extend(script(&format!("recipes/{name}.js"), source).unwrap());
    }
    let files = compile_scripts(scripts, Active::default().table(None).unwrap()).unwrap().added;
    assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
        ["recipe/a:first", "recipe/a:a", "recipe/a:z", "recipe/a:last"]);
    for key in ["requires", "packmode"] {
        let error = script("recipes/test.js", format!("\r\n// {key}: unknown")).err().unwrap();
        assert!(error.contains("server_scripts:recipes/test.js:2:") && error.contains(key));
    }
}
