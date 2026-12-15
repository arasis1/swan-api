//! Pure checks for the content reader. Input IDs have already passed StartupItem::new.
//! Consumer indices must match the complete read_contents request list.

pub struct Consumer<'a> {
    pub id: &'a str,
    pub namespaces: &'a [String],
    pub requires_kubejs: bool,
}

/// Only called for rows outside KubeJS's own Hooks::items selection.
pub fn resolve_namespace_owner(namespace: &str, consumers: &[Consumer<'_>]) -> Result<usize, String> {
    if consumers.iter().any(|c| c.id == namespace) {
        return Err(format!("{namespace} is a primary namespace"));
    }
    // Count claims before testing dependencies. An optional dependency or a
    // failed content read must never make an ambiguous owner appear unique.
    let mut matches = consumers.iter().enumerate()
        .filter(|(_, c)| c.namespaces.iter().any(|ns| ns == namespace));
    let Some((index, first)) = matches.next() else {
        return Err(format!("no explicit owner for namespace {namespace}"));
    };
    if let Some((_, second)) = matches.next() {
        return Err(format!("ambiguous namespace {namespace} claimed by {} and {}", first.id, second.id));
    }
    if !first.requires_kubejs {
        return Err(format!("{} has no required kubejs dependency", first.id));
    }
    Ok(index)
}

/// Report every conflicting source. In particular, a file declaration is not
/// permission to replay builder actions on an existing item.
pub fn check_declaration<'a>(
    item_id: &str,
    native: &[String],
    mut items: impl Iterator<Item = &'a str>,
    mut blocks: impl Iterator<Item = (&'a str, bool)>,
    fluids: impl Iterator<Item = Option<String>>,
) -> Result<(), String> {
    let mut conflicts = Vec::new();
    if native.iter().any(|id| id == item_id) { conflicts.push("native item"); }
    if items.any(|id| id == item_id) {
        conflicts.push(if fluids.flatten().any(|id| id == item_id) {
            "fluid bucket"
        } else {
            "static item"
        });
    }
    if blocks.any(|(id, has_item)| has_item && id == item_id) { conflicts.push("block item"); }
    if conflicts.is_empty() { Ok(()) }
    else { Err(format!("already declared as {}", conflicts.join(", "))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_explicit_owner_with_required_dependency() {
        let names = ["extra".to_owned()];
        let consumers = [
            Consumer { id: "other", namespaces: &[], requires_kubejs: true },
            Consumer { id: "owner", namespaces: &names, requires_kubejs: true },
            Consumer { id: "optional", namespaces: &names, requires_kubejs: false },
        ];
        assert_eq!(resolve_namespace_owner("extra", &consumers[..2]), Ok(1));
        assert!(resolve_namespace_owner("other", &consumers).unwrap_err().contains("primary"));
        assert!(resolve_namespace_owner("absent", &consumers).unwrap_err().contains("no explicit"));
        assert!(resolve_namespace_owner("extra", &consumers[2..]).unwrap_err().contains("required"));
        assert!(resolve_namespace_owner("extra", &consumers).unwrap_err().contains("ambiguous"));
    }

    #[test]
    fn distinguishes_item_sources_and_non_item_blocks() {
        let check = |id| check_declaration(id, &["extra:n".into(), "extra:all".into()],
            ["extra:s", "extra:bucket", "extra:all"].into_iter(),
            [("extra:b", true), ("extra:marker", false), ("extra:all", true)].into_iter(),
            [Some("extra:bucket".into())].into_iter());
        assert!(check("extra:marker").is_ok());
        for (id, reason) in [
            ("extra:n", "native item"), ("extra:s", "static item"),
            ("extra:b", "block item"), ("extra:bucket", "fluid bucket"),
            ("extra:all", "native item, static item, block item"),
        ] {
            assert_eq!(check(id), Err(format!("already declared as {reason}")));
        }
    }
}
