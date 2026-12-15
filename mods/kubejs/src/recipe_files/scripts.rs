use super::{instance, read_scripts, sort_scripts};
use crate::bindings::BindingRegistry;
use std::sync::RwLock;
use mod_api::{Dist, RegistrationContext};
use std::{collections::HashSet, path::PathBuf, sync::Arc};

/// Logical script phase, independent of the physical distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptKind {
    Startup,
    Server,
    Client,
}

impl ScriptKind {
    pub(super) fn folders(self, client: bool) -> impl Iterator<Item = (bool, &'static str)> {
        let (base, local) = match self {
            Self::Startup => ("startup_scripts", Some("local_startup_scripts")),
            Self::Server => ("server_scripts", Some("local_server_scripts")),
            Self::Client => ("client_scripts", None),
        };
        std::iter::once((false, base)).chain(local.filter(|_| !client).map(|name| (true, name)))
    }
}

/// Selected script before any consumer-specific projection.
#[derive(Clone, Debug)]
pub struct ScriptSource {
    /// Pack namespace and slash-separated relative path.
    pub location: String,
    pub priority: i32,
    /// Preprocessed text with original line numbers retained.
    pub source: String,
}

type ClientLoad = Result<(Vec<ScriptSource>, Arc<BindingRegistry>), String>;
static CLIENT_LOAD: RwLock<Option<Arc<ClientLoad>>> = RwLock::new(None);

/// Owned registration snapshot. Plain reads reopen the config and script files.
#[derive(Clone)]
pub struct ScriptSources {
    root: Result<PathBuf, String>,
    loaded: Arc<HashSet<String>>,
    client: bool,
}

pub(super) fn loaded_mods(ctx: &RegistrationContext) -> HashSet<String> {
    // NeoForge exposes the base game through Platform.isLoaded as well.
    ctx.mods().ids().map(str::to_owned).chain(["minecraft".to_owned()]).collect()
}

impl ScriptSources {
    pub(crate) fn reload_client(&self, order: &[String]) {
        if !self.client { return; }
        let next = self.read(ScriptKind::Client).map(|files| {
            (files, Arc::new(BindingRegistry::new(ScriptKind::Client, order)))
        });
        // Never run providers or drop their handles under the publication lock.
        let old = CLIENT_LOAD.write().unwrap().replace(Arc::new(next));
        drop(old);
    }

    /// One immutable client generation shared by all consumers until the next reload.
    pub fn read_client_bound(&self) -> Result<(Vec<ScriptSource>, Arc<BindingRegistry>), String> {
        if !self.client { return Err("client scripts unavailable on dedicated server".into()); }
        let generation = CLIENT_LOAD.read().unwrap().clone().ok_or("client scripts not loaded")?;
        generation.as_ref().clone()
    }

    pub fn new(ctx: &RegistrationContext) -> Self {
        Self {
            root: instance(ctx),
            loaded: Arc::new(loaded_mods(ctx)),
            client: ctx.dist() == Dist::Client,
        }
    }

    /// Returns scripts in execution order, including dedicated-only packs last.
    pub fn read(&self, kind: ScriptKind) -> Result<Vec<ScriptSource>, String> {
        let root = self.root.as_ref().map_err(String::clone)?;
        let mut files = read_scripts(root, Some(&self.loaded), kind, self.client)?;
        sort_scripts(&mut files);
        Ok(files.into_iter().map(|file| ScriptSource {
            location: file.location,
            priority: file.priority,
            source: file.source,
        }).collect())
    }
}

#[test]
fn client_load_shares_ordered_bindings_and_replaces_failed_generations() {
    use crate::bindings::Plugin;
    use std::{fs, sync::atomic::{AtomicUsize, Ordering}};
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    static FIRST: Plugin = Plugin { owner: "test_first", register_bindings: |r| {
        RUNS.fetch_add(1, Ordering::Relaxed);
        r.add("order", Some(1));
    }};
    static LAST: Plugin = Plugin { owner: "test_last", register_bindings: |r| {
        r.add("order", Some(2));
        r.add("shadow", Some(true));
    }};
    static SIDED: Plugin = Plugin { owner: "test_first", register_bindings: |r| {
        assert_eq!(r.kind(), ScriptKind::Client);
        r.add("shadow", Some("client"));
        r.add::<i32>("order", None);
    }};
    LAST.register();
    FIRST.register();
    SIDED.register_client_sided();
    SIDED.register_client_sided();
    let order = ["test_first".into(), "test_last".into()];
    let root = std::env::temp_dir().join(format!("kjs-client-{}", std::process::id()));
    let dir = root.join("kubejs/client_scripts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.js"), "a()").unwrap();
    fs::write(dir.join("z.js"), "// priority: 9\nz()").unwrap();
    let client = ScriptSources { root: Ok(root.clone()), loaded: Default::default(), client: true };
    client.reload_client(&order);
    let (files, first) = client.read_client_bound().unwrap();
    assert_eq!(files[0].priority, 9);
    assert_eq!(first.get::<i32>("order"), Some(&2));
    assert_eq!(first.get::<&str>("shadow"), Some(&"client"));
    fs::remove_file(dir.join("z.js")).unwrap();
    let (same_files, same) = client.clone().read_client_bound().unwrap();
    assert_eq!(same_files.len(), 2);
    assert!(Arc::ptr_eq(&first, &same));
    assert_eq!(RUNS.load(Ordering::Relaxed), 1);
    let server = ScriptSources { client: false, ..client.clone() };
    assert!(server.read_client_bound().is_err());
    let failed = ScriptSources { root: Err("read error".into()), ..client.clone() };
    failed.reload_client(&order);
    assert!(client.read_client_bound().is_err());
    client.reload_client(&order[..1]);
    let (new_files, next) = client.read_client_bound().unwrap();
    assert_eq!(new_files.len(), 1);
    assert!(!Arc::ptr_eq(&first, &next));
    assert_eq!(next.get::<i32>("order"), Some(&1));
    assert_eq!(first.get::<i32>("order"), Some(&2));
    assert_eq!(RUNS.load(Ordering::Relaxed), 2);
    assert_eq!(BindingRegistry::new(ScriptKind::Server, &order).get::<bool>("shadow"), Some(&true));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn physical_side_and_pack_order() {
    use crate::{ScriptKind::*, ScriptSource, ScriptSources};
    use std::fs;
    fn check<T: Clone + Send + Sync>() {}
    check::<ScriptSources>();
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("kjs-sources-{}-{nonce}", std::process::id()));
    let write = |name: &str, text: &str| {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    write("kubejs/config/common.json", r#"{"packmode":"expert"}"#);
    write("kubejs/server_scripts/Z.js", "// priority: -1\nz()");
    write("kubejs/server_scripts/b.ts", "// requires: demo\n// packmode: expert\nb()");
    write("kubejs/server_scripts/A.js", "// requires: client\na()");
    write("kubejs/server_scripts/x.d.ts", "x()");
    write("kubejs/server_scripts/y.js", "// requires: demo\n// requires: missing\ny()");
    write("local/kubejs/local_server_scripts/sub/f.js", "// priority: 99\nf()");
    write("local/kubejs/local_startup_scripts/init.js", "init()");
    write("kubejs/client_scripts/view.js", "view()");
    let server = ScriptSources {
        root: Ok(root.clone()), loaded: Arc::new(HashSet::from(["demo".into()])), client: false,
    };
    let client = ScriptSources { client: true, ..server.clone() };
    let names = |files: Vec<ScriptSource>| files.into_iter().map(|f| f.location).collect::<Vec<_>>();
    let files = server.read(Server).unwrap();
    assert_eq!(files[0].source, "\n\nb()");
    assert_eq!(files[2].priority, 99);
    assert_eq!(names(files), ["server_scripts:b.ts", "server_scripts:Z.js", "local_server_scripts:sub/f.js"]);
    assert_eq!(names(client.read(Server).unwrap()), ["server_scripts:A.js", "server_scripts:b.ts", "server_scripts:Z.js"]);
    assert_eq!(names(server.read(Startup).unwrap()), ["local_startup_scripts:init.js"]);
    assert!(client.read(Startup).unwrap().is_empty());
    assert!(server.read(Client).unwrap().is_empty());
    assert_eq!(names(client.read(Client).unwrap()), ["client_scripts:view.js"]);
    write("kubejs/config/common.json", "{}");
    assert_eq!(names(client.read(Server).unwrap()), ["server_scripts:A.js", "server_scripts:Z.js"]);
    fs::remove_dir_all(root).unwrap();
}
