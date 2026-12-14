//! EntityMixin's JS compound is separate from NeoForge's raw persistent data.
//! Use the entity's saved attachment on Horizon, retaining all sibling keys.
use mod_api::*;

static DATA: AttachmentType<Compound> = AttachmentType {
    namespace: "kubejs",
    name: "persistent_data",
    default: Compound::default,
    codec: Some(AttachmentCodec { encode: |data| Ok(data.clone()), decode: |data| Ok(data.clone()) }),
    copy_on_death: false,
    sync: false,
};

pub fn read(host: &mut dyn ServerHost, entity: EntityRef) -> Result<Compound, String> {
    if let Some(data) = DATA.get_existing(host, Holder::Entity(entity.id()))
        .map_err(|e| format!("KubeJSPersistentData read: {e:?}"))? {
        return Ok(data);
    }
    // Imported entity NBT, when retained by the original entity loader.
    let mut nbt = entity.nbt(host).ok_or("entity NBT unavailable")?;
    match nbt.remove(&"KubeJSPersistentData".into()) {
        Some(Tag::Compound(data)) => Ok(data),
        None => Ok(Compound::default()),
        _ => Err("invalid KubeJSPersistentData".into()),
    }
}

pub fn write(host: &mut dyn ServerHost, entity: EntityRef, data: Compound) -> Result<(), String> {
    DATA.set(host, Holder::Entity(entity.id()), data)
        .map_err(|e| format!("KubeJSPersistentData write: {e:?}"))
}
