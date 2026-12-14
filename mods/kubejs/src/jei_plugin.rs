use crate::{recipe_files::RecipeFiles, viewer::{self, Removals}};
use std::sync::Mutex;

struct Viewer;
static CLIENT: Mutex<Option<Removals>> = Mutex::new(None);

pub(crate) fn register(files: &RecipeFiles) {
    if jei::register_plugin(&Viewer) {
        *CLIENT.lock().unwrap() = Some(Removals::default());
        reload(files);
    }
}

pub(crate) fn reload(files: &RecipeFiles) {
    if CLIENT.lock().unwrap().is_none() { return; }
    match files.client_removals() {
        Ok(next) => {
            *CLIENT.lock().unwrap() = Some(next);
            jei::request_refresh();
        }
        Err(error) => eprintln!("[KubeJS] client viewer reload failed: {error}"),
    }
}

impl jei::Plugin for Viewer {
    fn uid(&self) -> &'static str { "kubejs:jei" }

    fn on_runtime_available(&self, runtime: &mut jei::Runtime) {
        // The integrated owner also receives sync_server_data over the memory connection.
        // Never fall back to a server snapshot after an empty update or logout.
        let client = CLIENT.lock().unwrap().clone();
        let remote = viewer::remote();
        let sources = client.iter().chain(remote.iter());
        for data in sources.clone() {
            runtime.hide_categories(|id| data.hides_category(id));
        }
        for data in sources {
            runtime.remove_items(|id, components| data.hides_item(id, components));
        }
    }
}
