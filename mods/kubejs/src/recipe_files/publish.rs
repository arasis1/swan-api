//! RecipesKubeEvent.applyChanges merges additions separately from originals.
use super::Files;
use std::collections::{HashMap, HashSet};

pub(crate) enum Addition {
    Fixed(String, Vec<u8>),
    Automatic(String, Vec<u8>),
    Guarded(crate::recipes::GuardedRecipe),
}

#[derive(Default)]
pub(crate) struct Winners {
    pub positions: HashMap<String, usize>,
    pub files: Files,
}

impl Winners {
    pub fn insert(&mut self, id: String, body: Vec<u8>, warn: &mut impl FnMut(&str)) -> (usize, Option<Vec<u8>>) {
        if let Some(&i) = self.positions.get(&id) {
            let previous = &mut self.files[i].1;
            warn("KubeJS has found two recipes with the same ID in your custom recipes! Picking the last one encountered!");
            warn(&format!("Recipe A JSON: {}", String::from_utf8_lossy(previous)));
            warn(&format!("Recipe B JSON: {}", String::from_utf8_lossy(&body)));
            (i, Some(std::mem::replace(previous, body)))
        } else {
            self.files.push((format!("recipe/{id}"), body));
            self.positions.insert(id, self.files.len() - 1);
            (self.files.len() - 1, None)
        }
    }
}

// finishEvent counts and logs the entire accepted queue. Reuse the winner's
// bytes and keep an extra body only when a previous entry was superseded.
pub(super) enum LogEntry {
    Immediate(usize, Option<Vec<u8>>),
    Deferred(usize),
}

impl super::Published {
    pub(super) fn log_entries(&self) -> Vec<(String, &[u8])> {
        let late = self.snapshot.output_plan.as_ref().map(|p| p.log_entries()).unwrap_or_default();
        self.queue.iter().filter_map(|entry| match entry {
            LogEntry::Immediate(i, previous) => {
                let (key, bytes) = &self.added[*i];
                Some((key.clone(), previous.as_deref().unwrap_or(bytes)))
            }
            LogEntry::Deferred(i) => late.get(*i)?.clone(),
        }).collect()
    }
}

// A fixed ID that may collide must wait for the same registry snapshot as
// its competitors. Publishing it early would hide an original or make the
// fixed ID itself appear to reserve an automatic suffix.
pub(super) fn partition(additions: Vec<Addition>, original: impl Fn(&str) -> bool,
    mut warn: impl FnMut(&str)) -> (Winners, Vec<Addition>, Vec<LogEntry>)
{
    let mut bases = HashSet::new();
    let mut guards = HashSet::new();
    for addition in &additions {
        match addition {
            Addition::Automatic(base, _) => { bases.insert(base.clone()); }
            Addition::Guarded(g) => { guards.insert(g.recipe.id.clone()); }
            Addition::Fixed(..) => {}
        }
    }
    let automatic = |id: &str| bases.contains(id) || id.rsplit_once('_').is_some_and(|(base, suffix)| {
        bases.contains(base) && suffix.parse::<u32>().is_ok_and(|n| n >= 2 && n.to_string() == suffix)
    });
    let mut immediate = Winners::default();
    let mut deferred = Vec::new();
    let mut queue = Vec::with_capacity(additions.len());
    let mut last = Vec::new();
    for addition in additions {
        match addition {
            Addition::Fixed(id, body) if !guards.contains(&id) && (!automatic(&id) || original(&id)) => {
                let (i, previous) = immediate.insert(id, body, &mut warn);
                if let Some(bytes) = previous {
                    queue[last[i]] = LogEntry::Immediate(i, Some(bytes));
                    last[i] = queue.len();
                } else {
                    last.push(queue.len());
                }
                queue.push(LogEntry::Immediate(i, None));
            }
            other => {
                queue.push(LogEntry::Deferred(deferred.len()));
                deferred.push(other);
            }
        }
    }
    (immediate, deferred, queue)
}
