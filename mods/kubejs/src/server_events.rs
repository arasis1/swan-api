//! Server event groups registered by installed KubeJS plugins. Owners interpret
//! method chains and resolve their own registries. No callback runs in a JS VM.
use crate::recipes::{calls::{self, Chain}, listeners::Function, Globals};
use std::{any::Any, collections::{BTreeMap, HashSet}, sync::{Arc, Mutex}};

pub type Program = Arc<dyn Any + Send + Sync>;
pub(crate) type Programs = BTreeMap<&'static str, Program>;

/// A pack can supply a compiler for a particular source callback. Unlike a
/// plugin builder event, separate listeners must retain their execution order.
/// None means this owner does not implement the callback, never a no-op.
pub struct Listener {
    pub owner: &'static str,
    pub compile: fn(&str, &str, &Globals, &Function) -> Option<Result<Program, String>>,
}

static LISTENERS: Mutex<Vec<&'static Listener>> = Mutex::new(Vec::new());

impl Listener {
    pub fn register(&'static self) {
        let mut all = LISTENERS.lock().unwrap_or_else(|p| p.into_inner());
        if !all.iter().any(|other| std::ptr::eq(*other, self)) {
            all.push(self);
        }
    }
}

pub(crate) type Callbacks = Arc<[(&'static Listener, Program)]>;

/// Capture the committed programs for one dispatch, without holding the
/// publication lock while invoking the consumer or scheduling delayed work.
impl Listener {
    pub fn current(&'static self) -> Vec<Program> {
        crate::level_calls::callbacks().iter()
            .filter(|(owner, _)| std::ptr::eq(*owner, self))
            .map(|(_, program)| program.clone()).collect()
    }
}

pub struct Event {
    pub owner: &'static str,
    pub name: &'static str,
    pub compile: fn(&[Chain], Option<&[String]>) -> Result<Program, String>,
}

static EVENTS: Mutex<BTreeMap<&'static str, &'static Event>> = Mutex::new(BTreeMap::new());

// Event builders publish their exact names. Listener compilers instead claim
// individual callbacks by path and name with Some, after globals are complete.
#[derive(Default)]
pub(crate) struct Routes {
    pub events: HashSet<&'static str>,
    pub listeners: bool,
}

pub(crate) fn routes(loaded: Option<&HashSet<String>>) -> Routes {
    let Some(loaded) = loaded else { return Routes::default() };
    let events = EVENTS.lock().unwrap_or_else(|p| p.into_inner()).values()
        .filter(|event| loaded.contains(event.owner)).map(|event| event.name).collect();
    let listeners = LISTENERS.lock().unwrap_or_else(|p| p.into_inner()).iter()
        .any(|listener| loaded.contains(listener.owner));
    Routes { events, listeners }
}

impl Event {
    pub fn register(&'static self) -> Result<(), String> {
        let mut all = EVENTS.lock().unwrap_or_else(|p| p.into_inner());
        if !std::ptr::eq(*all.entry(self.name).or_insert(self), self) {
            return Err(format!("duplicate KubeJS event {}", self.name));
        }
        Ok(())
    }

    // Read the same committed snapshot as recipes. Removing the last script
    // clears the program on the next successful reload.
    pub fn current<T: Any + Send + Sync>(&'static self) -> Option<Arc<T>> {
        crate::level_calls::event_program(self.name)?.downcast().ok()
    }
}

#[derive(Default)]
pub(crate) struct Pending {
    batches: Vec<Batch>,
    callbacks: Vec<(&'static Listener, Program)>,
}

struct Batch {
    event: &'static Event,
    calls: Vec<Chain>,
    origins: Vec<String>,
}

impl Pending {
    pub fn listener(&mut self, name: &str, callback: &Function, globals: &Globals,
        loaded: Option<&HashSet<String>>, path: &str, line: usize) -> Result<bool, String>
    {
        let listeners = LISTENERS.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let mut matched = None;
        for listener in listeners.into_iter().filter(|l| loaded.is_some_and(|mods| mods.contains(l.owner))) {
            let Some(result) = (listener.compile)(path, name, globals, callback) else { continue };
            if matched.is_some() {
                return Err(format!("{path}:{line}: ambiguous server event {name}"));
            }
            let program = result.map_err(|e| format!("{path}:{line}: {name}: {e}"))?;
            matched = Some((listener, program));
        }
        let Some(pair) = matched else { return Ok(false) };
        self.callbacks.push(pair);
        Ok(true)
    }

    pub fn append(&mut self, name: &str, callback: &Function, globals: &Globals,
        loaded: Option<&HashSet<String>>, path: &str, line: usize) -> Result<(), String>
    {
        let event = EVENTS.lock().unwrap_or_else(|p| p.into_inner()).get(name).copied();
        let enabled = |owner: &str| loaded.is_some_and(|mods| mods.contains(owner));
        let Some(event) = event.filter(|e| enabled(e.owner)) else {
            if !self.listener(name, callback, globals, loaded, path, line)? {
                return Err(format!("{path}:{line}: unbound server event {name}"));
            }
            return Ok(());
        };
        let calls = calls::compile(callback, globals)
            .map_err(|e| format!("{path}:{}: {name}: {}", e.line, e.message))?;
        let index = self.batches.iter().position(|batch| batch.event.name == name).unwrap_or_else(|| {
            self.batches.push(Batch { event, calls: Vec::new(), origins: Vec::new() });
            self.batches.len() - 1
        });
        let batch = &mut self.batches[index];
        batch.calls.extend(calls);
        batch.origins.push(format!("{path}:{line}"));
        Ok(())
    }

    pub fn compile(self, items: Option<&[String]>) -> Result<(Programs, Callbacks), String> {
        let programs = self.batches.into_iter().map(|batch| {
            let event = batch.event;
            let program = (event.compile)(&batch.calls, items).map_err(|error| {
                let locations = batch.origins.join(", ");
                format!("{locations}: {}: {error}", event.name)
            })?;
            Ok((event.name, program))
        }).collect::<Result<Programs, String>>()?;
        Ok((programs, self.callbacks.into()))
    }
}
