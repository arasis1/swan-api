//! KubeJSPlugin.registerBindings for ordinary writable globals. Descriptors
//! survive reloads, values belong to a single script context.
use crate::ScriptKind;
use std::{any::Any, collections::HashMap, sync::{Arc, Mutex}};

pub struct Plugin {
    pub owner: &'static str,
    pub register_bindings: fn(&mut BindingRegistry),
}

type Providers = Mutex<Vec<(&'static Plugin, Option<ScriptKind>)>>;
static PLUGINS: Providers = Mutex::new(Vec::new());
static SIDED: Providers = Mutex::new(Vec::new());

impl Plugin {
    /// Register eligible descriptors from Hooks::register in declaration order.
    pub fn register(&'static self) {
        self.install(&PLUGINS, None);
    }

    /// A '*' resource binding, in the same ordered pass as filtered providers.
    pub fn register_sided(&'static self) {
        self.install(&SIDED, None);
    }

    /// Client-eligible ModResourceBindings providers run after all registerBindings calls.
    pub fn register_client_sided(&'static self) {
        self.install(&SIDED, Some(ScriptKind::Client));
    }

    fn install(&'static self, list: &Providers, side: Option<ScriptKind>) {
        let mut all = list.lock().unwrap_or_else(|p| p.into_inner());
        if !all.iter().any(|(other, kind)| std::ptr::eq(*other, self) && *kind == side) {
            all.push((self, side));
        }
    }
}

struct NativeEvents;
struct Java;

type Handle = Box<dyn Any + Send + Sync>;

#[derive(Debug, Clone, Copy)]
pub enum StaticArg { Id, Stack }

/// A Java empty stack remains distinct from null and a failed lookup.
#[derive(Debug)]
pub enum StaticValue {
    Id(mod_api::Identifier),
    Stack(Option<mod_api::ItemStack>),
    Text(String),
    Strings(std::collections::HashSet<String>),
    Null,
}

pub type StaticCall = fn(&dyn mod_api::Host, &[StaticValue]) -> Result<StaticValue, String>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct StaticMethod {
    pub args: &'static [StaticArg],
    pub call: StaticCall,
}

/// Only explicitly registered methods are callable. Fields remain inert.
/// Register from Plugin::register_bindings and read through Globals::native_handle.
pub struct NativeClass {
    handle: Handle,
    constants: HashMap<String, Handle>,
    methods: HashMap<String, HashMap<usize, StaticMethod>>,
}

impl NativeClass {
    pub fn new<T: Any + Send + Sync>(handle: T) -> Self {
        Self { handle: Box::new(handle), constants: HashMap::new(), methods: HashMap::new() }
    }

    pub fn static_method(mut self, name: &str, args: &'static [StaticArg], call: StaticCall) -> Self {
        self.methods.entry(name.to_owned()).or_default().insert(args.len(), StaticMethod { args, call });
        self
    }

    pub(crate) fn method(&self, name: &str, arity: usize) -> Option<StaticMethod> {
        self.methods.get(name)?.get(&arity).copied()
    }

    pub fn constant<T: Any + Send + Sync>(mut self, field: &str, value: T) -> Self {
        self.constants.insert(field.to_owned(), Box::new(value));
        self
    }

    pub(crate) fn resolve(&self, field: Option<&str>) -> Result<&dyn Any, String> {
        match field {
            None => Ok(self.handle.as_ref()),
            Some(key) => self.constants.get(key).map(|v| v.as_ref() as &dyn Any)
                .ok_or_else(|| format!("unregistered native constant {key}")),
        }
    }
}

pub struct BindingRegistry {
    kind: ScriptKind,
    values: HashMap<String, Handle>,
    classes: HashMap<String, Arc<NativeClass>>,
}

impl BindingRegistry {
    pub(crate) fn new(kind: ScriptKind, order: &[String]) -> Self {
        let mut scope = Self { kind, values: HashMap::new(), classes: HashMap::new() };
        scope.add("Java", Some(Java));
        scope.add("NativeEvents", Some(NativeEvents));
        scope.apply(&PLUGINS, order);
        scope.apply(&SIDED, order);
        scope
    }

    fn apply(&mut self, list: &Providers, order: &[String]) {
        let plugins = list.lock().unwrap_or_else(|p| p.into_inner()).clone();
        // KubeJS moves its own file to the front of the loader list.
        let owners = std::iter::once("kubejs")
            .chain(order.iter().map(String::as_str).filter(|id| *id != "kubejs"));
        for owner in owners {
            for (plugin, side) in &plugins {
                if plugin.owner == owner && side.is_none_or(|s| s == self.kind) {
                    (plugin.register_bindings)(self);
                }
            }
        }
    }

    pub fn kind(&self) -> ScriptKind { self.kind }

    pub fn add_static_class(&mut self, global: &str, binary: &str, class: NativeClass) {
        let class = Arc::new(class);
        self.classes.insert(binary.to_owned(), class.clone());
        self.add(global, Some(class));
    }

    pub(crate) fn receivers(&self) -> impl Iterator<Item = (&str, &Arc<NativeClass>)> {
        self.values.iter().filter_map(|(name, value)| {
            Some((name.as_str(), value.downcast_ref::<Arc<NativeClass>>()?))
        })
    }

    /// Exact binary name, independent of script globals. A later descriptor
    /// replaces the whole entry, never inheriting another provider's fields.
    pub fn add_class(&mut self, name: &str, class: NativeClass) {
        self.classes.insert(name.to_owned(), Arc::new(class));
    }

    pub(crate) fn require_java(&self) -> Result<(), String> {
        self.get::<Java>("Java").map(|_| ()).ok_or_else(|| "Java.loadClass is shadowed".into())
    }

    pub(crate) fn load_class(&self, name: &str) -> Result<Arc<NativeClass>, String> {
        self.require_java()?;
        self.classes.get(name).cloned().ok_or_else(|| format!("unregistered native class {name}"))
    }

    /// Null is ignored. A later write replaces the entire previous value,
    /// even if the new provider uses a different Rust type.
    pub fn add<T: Any + Send + Sync>(&mut self, name: &str, value: Option<T>) {
        if let Some(value) = value {
            self.values.insert(name.to_owned(), Box::new(value));
        }
    }

    pub fn get<T: Any>(&self, name: &str) -> Option<&T> {
        self.values.get(name)?.downcast_ref()
    }

    pub(crate) fn require_native(&self, path: &str, line: usize) -> Result<(), String> {
        self.get::<NativeEvents>("NativeEvents").map(|_| ())
            .ok_or_else(|| format!("{path}:{line}: NativeEvents.onEvent is shadowed"))
    }
}
