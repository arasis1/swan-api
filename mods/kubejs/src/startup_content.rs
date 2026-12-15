//! The content reader runs after Hooks::items. Only keep callbacks for drafts
//! it actually inserted, and replace that selection on each new content read.
use crate::StartupItem;
use crate::item_ownership::{Consumer, resolve_namespace_owner};
use std::{collections::HashMap, sync::{LazyLock, RwLock}};

type Builders<'a> = HashMap<&'a str, &'a StartupItem>;
static BUILDERS: LazyLock<RwLock<Builders<'static>>> = LazyLock::new(Default::default);

pub(crate) fn builder(id: &str) -> Option<&'static StartupItem> {
    BUILDERS.read().unwrap().get(id).copied()
}

/// Called by the read_contents RETURN helper. The host checks ownership and
/// existing definitions before requesting a declaration (including food).
pub fn route_startup_items(
    namespaces: &[String],
    consumers: &[Consumer<'_>],
    insert: impl FnMut(usize, &StartupItem) -> Result<(), String>,
) {
    let rows = crate::ITEMS.get().map(Vec::as_slice).unwrap_or_default();
    let accepted = route(rows, namespaces, consumers, insert, |msg| eprintln!("[KubeJS] {msg}"));
    *BUILDERS.write().unwrap() = accepted;
}

fn route<'a>(
    rows: &'a [StartupItem],
    namespaces: &[String],
    consumers: &[Consumer<'_>],
    mut insert: impl FnMut(usize, &StartupItem) -> Result<(), String>,
    mut report: impl FnMut(String),
) -> Builders<'a> {
    let mut builders = HashMap::new();
    for row in rows {
        if row.owned_by("kubejs", namespaces.iter().map(String::as_str)) {
            continue;
        }
        let (ns, _) = row.id.split_once(':').expect("validated startup item");
        match resolve_namespace_owner(ns, consumers).and_then(|index| insert(index, row)) {
            Ok(()) if row.has_actions() => { builders.insert(row.id.as_str(), row); }
            Ok(()) => {}
            Err(reason) => report(format!("{}:{}: {}: {reason}", row.location, row.line, row.id)),
        }
    }
    builders
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::startup_items::Registry;

    #[test]
    fn supplied_owner_fixture() {
        let Some(owner) = std::env::var_os("KJS_ITEM_OWNER_FIXTURE") else { return };
        let source = std::fs::read_to_string(std::env::var_os("KJS_ITEM_FIXTURE").unwrap()).unwrap();
        let mut registry = Registry::default();
        registry.collect("items.js", &source, &mut |msg| panic!("{msg}"));
        let rows = registry.into_items();
        let data = std::path::PathBuf::from(owner).join("data");
        let mut drafts = Vec::new();
        let mut conflicts = Vec::new();
        let names = [std::env::var("KJS_ITEM_OWNER_NAMESPACE").unwrap()];
        let consumers = [Consumer { id: "owner", namespaces: &names, requires_kubejs: true }];
        route(&rows, &[], &consumers, |_, row| {
            let (ns, path) = row.id.split_once(':').unwrap();
            let file = data.join(ns).join("horizon/item").join(format!("{path}.json"));
            crate::item_ownership::check_declaration(&row.id, &[],
                file.is_file().then_some(row.id.as_str()).into_iter(),
                std::iter::empty(), std::iter::empty())?;
            drafts.push(row.declaration().unwrap());
            Ok(())
        }, |msg| {
            assert!(msg.ends_with("already declared as static item"), "{msg}");
            conflicts.push(msg);
        });
        assert_eq!(format!("{}/{}", drafts.len(), conflicts.len()),
            std::env::var("KJS_ITEM_EXPECTED_DRAFTS_CONFLICTS").unwrap());
    }

    #[test]
    fn only_inserted_external_items_publish_builders() {
        let mut registry = Registry::with_methods(HashMap::from([("custom",
            (|_, _| Ok(Box::new(|| {}) as crate::ItemModificationAction))
                as fn(&str, &str) -> Result<crate::ItemModificationAction, String>)]));
        registry.collect("items.js", r#"
            StartupEvents.registry("item", e => {
                e.create("local").custom(ok)
                e.create("extra:local")
                e.create("demo:existing").custom(ok)
                e.create("demo:fresh").maxDamage(40).unstackable().glow(true).fireResistant(true).custom(ok)
                e.create("demo:rare").rarity("epic").maxStackSize(1)
            })
        "#, &mut |msg| panic!("{msg}"));
        let rows = registry.into_items();
        let mut errors = Vec::new();
        let mut drafts = Vec::new();
        let consumers = [Consumer { id: "owner", namespaces: &["demo".into()], requires_kubejs: true }];
        let builders = route(&rows, &["extra".into()], &consumers, |index, row| {
            assert_eq!(index, 0);
            if row.id == "demo:existing" { return Err("static item".into()); }
            drafts.push(row.declaration()?);
            Ok(())
        }, |msg| errors.push(msg));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("demo:existing: static item"));
        assert_eq!(builders.len(), 1);
        assert!(builders.contains_key("demo:fresh"));
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].id, "demo:fresh");
        assert_eq!(drafts[0].max_stack_size, Some(1));
        assert_eq!(drafts[0].components.len(), 4);
        assert!(matches!(drafts[1].rarity, Some(mod_api::Rarity::Epic)));
        assert_eq!(drafts[1].max_stack_size, Some(1));
    }
}
