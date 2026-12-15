fn kubejs_published_action_recipes(game: &Game<'_>, cause: mod_api::TagsUpdateCause) {
    if !matches!(cause, mod_api::TagsUpdateCause::ServerDataLoad { .. }) {
        return;
    }

    // Read the effective crafting table after pack resolution and successful decode.
    // Do not invoke another serializer or convert unrelated results to API stacks.
    let rows = game.recipes().crafting.iter().filter_map(|(name, recipe)| {
        let crate::crafting::Recipe::Mod(recipe) = recipe else { return None };
        if !matches!(recipe.serializer.as_str(), "kubejs:shaped" | "kubejs:shapeless") {
            return None;
        }
        let id = if name.contains(':') { name.clone() } else { format!("minecraft:{name}") };
        match recipe.written() {
            Ok(body) => Some((id, recipe.serializer.clone(), body)),
            Err(error) => {
                eprintln!("[KubeJS] {id} cannot match: {error}");
                None
            }
        }
    });
    kubejs::stage_action_recipes(rows.collect());
}
