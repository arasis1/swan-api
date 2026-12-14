fn server_reload_files(
    top: &str,
    packs: &[&horizon_client::datapack::DataPack],
    listener: &Identifier,
    converter: &FileToIdConverter,
    operation: impl FnOnce(&str, &[&horizon_client::datapack::DataPack], &Identifier, &FileToIdConverter) -> mod_api::__private::reload::ReloadFiles,
) -> mod_api::__private::reload::ReloadFiles {
    let last_archive = packs.iter().rposition(|pack| {
        pack.id.starts_with("file/") && pack.source().folder_of("pack.mcmeta").is_none()
    });
    let index = kubejs::server_data::insertion_index(
        packs.len(), packs.first().is_some_and(|p| p.id == "vanilla"), last_archive,
    );
    let files = kubejs::server_data::for_listener(
        listener,
        |path| converter.file_to_id(path),
        |path| packs[index..].iter().any(|pack| pack.source().contains(path)),
    );
    let mut added = Vec::new();
    for (id, path) in kubejs::server_data::archives() {
        match horizon_assets::resource_source::ResourceSource::archive(&path) {
            Ok(source) => added.push(horizon_client::datapack::DataPack::from_source(id, source)),
            Err(e) => eprintln!("[KubeJS] {}: {e}", path.display()),
        }
    }
    if !files.is_empty() {
        let source = horizon_assets::resource_source::ResourceSource::indexed(
            files.into_iter().map(|(path, bytes)| {
                (path, horizon_assets::resource_source::Resource::bytes(bytes))
            }).collect(),
        );
        added.push(horizon_client::datapack::DataPack::from_source(
            kubejs::data_pack::PACK_ID.into(), source,
        ));
    }
    if added.is_empty() {
        return operation(top, packs, listener, converter);
    }
    let mut layers = packs.to_vec();
    layers.splice(index..index, &added);
    operation(top, &layers, listener, converter)
}
