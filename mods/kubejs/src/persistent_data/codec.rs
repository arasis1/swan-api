fn kubejs_persistent_data(world: &std::path::Path) {
    use horizon_core::nbt::{Compound, Limits, NamedTag, Tag, read_named, write_named};
    use std::fs::File;
    use std::io::{ErrorKind, Read, Write};
    use std::path::Path;

    fn read(path: &Path) -> Result<Compound, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Compound::new()),
            Err(e) => return Err(e.to_string()),
        };
        let limits = Limits::saved();
        let mut bytes = Vec::new();
        flate2::read::MultiGzDecoder::new(file)
            .take(limits.max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        let (root, used) = read_named(&bytes, limits).map_err(|e| e.to_string())?;
        match root.tag {
            Tag::Compound(data) if used == bytes.len() => Ok(data),
            _ => Err("expected one named NBT compound".into()),
        }
    }

    fn write(path: &Path, data: Compound) -> Result<(), String> {
        let root = NamedTag { name: "".into(), tag: Tag::Compound(data) };
        let bytes = write_named(&root, Limits::saved()).map_err(|e| e.to_string())?;
        let tmp = path.with_extension(format!("nbt.{}.tmp", std::process::id()));
        let file = File::create_new(&tmp).map_err(|e| e.to_string())?;
        let mut gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let result = gzip.write_all(&bytes)
            .and_then(|()| gzip.finish())
            .and_then(|file| file.sync_all())
            .and_then(|()| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.map_err(|e| e.to_string())
    }

    kubejs::persistent_data::prepare(world, read, write);
}
