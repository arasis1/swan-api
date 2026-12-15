use super::{Live, Program};
use kubejs::{ScriptKind, ScriptSource, ScriptSources};
use mod_api::{
    ClientReloadContext, ClientReloadListener, Identifier, RegistrationContext, ReloadApply,
    ReloadResourceError,
};
use std::{collections::BTreeSet, io, sync::Arc};

pub fn id() -> Identifier {
    Identifier::parse("renderjs:client_scripts").unwrap()
}

pub struct Scripts {
    sources: ScriptSources,
    pub items: BTreeSet<String>,
    live: Live,
}

impl Scripts {
    pub fn open(cx: &RegistrationContext, live: Live) -> Result<(Self, Program), String> {
        let sources = ScriptSources::new(cx);
        let initial = compile(sources.read(ScriptKind::Client)?);
        let items = initial.items().collect();
        Ok((Self { sources, items, live }, initial))
    }
}

// KubeJS supplies the complete ordered selection, including priority and side gates.
fn compile(files: Vec<ScriptSource>) -> Program {
    let mut program = Program::default();
    for ScriptSource { location, source, .. } in files {
        if source.contains("RenderJSEvents") {
            if let Err(error) = program.compile(&source) {
                eprintln!("[renderjs] {location}: {error}");
            }
        }
    }
    program
}

impl ClientReloadListener for Scripts {
    fn prepare(&self, _: &ClientReloadContext) -> Result<Box<dyn ReloadApply>, ReloadResourceError> {
        let files = self.sources.read(ScriptKind::Client)
            .map_err(|e| ReloadResourceError::new(id(), io::Error::other(e)))?;
        let next = compile(files);
        if let Some(item) = next.items().find(|i| !self.items.contains(i)) {
            // NeoForge only attaches per-item decorators at startup. A newly
            // named item must not prevent existing and global callbacks reloading.
            eprintln!("[renderjs] new item decoration {item} requires registration at startup");
        }
        let live = self.live.clone();
        Ok(<dyn ReloadApply>::new(move || {
            *live.0.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_kubejs_order_and_skip_unrelated_sources() {
        let file = |source: &str| ScriptSource {
            location: "client_scripts:example.js".into(),
            priority: 0,
            source: source.into(),
        };
        let program = compile(vec![
            file("RenderJSEvents.RegisterItemDecorations(e=>e.register('demo:z',c=>c.hLine(0,2,0,-1)))"),
            file("ClientEvents.tick(e=>other(e))"),
            file("RenderJSEvents.RegisterItemDecorations(e=>e.register('demo:a',c=>c.hLine(1,2,0,-1)))"),
        ]);
        assert_eq!(program.items().collect::<Vec<_>>(), ["demo:z", "demo:a"]);
    }
}
