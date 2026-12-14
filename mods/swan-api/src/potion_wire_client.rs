// 11cd4438 builtin_registries. The fallible initializer must finish before caching.
fn pack_potion_builtin_registries(root: &std::path::Path) -> Option<Arc<Builtin>> {
    let mut cache = BUILTIN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, builtin)) = cache.iter().find(|(cached, _)| cached == root) {
        return Some(builtin.clone());
    }
    let mut builtin = horizon_client::lan::data::with_custom_stats(
        Builtin::find(root).and_then(|p| Builtin::load(&p).ok())?,
    );
    crate::game::lan::sync::pack_potion_wire::append(&mut builtin).ok()?;
    let builtin = Arc::new(builtin);
    cache.push((root.to_owned(), builtin.clone()));
    Some(builtin)
}
