use crate::{Runtime, recipes::SortMode};

#[derive(Default)]
struct Group {
    include: Vec<String>,
    exclude: Vec<String>,
}

// SearchTokenizer + ElementPrefixParser with JEI's default search modes.
fn groups(text: &str) -> Vec<Group> {
    let mut out = vec![Group::default()];
    let mut word = String::new();
    let (mut quoted, mut negative, mut escaped) = (false, false, false);
    let flush = |group: &mut Group, word: &mut String, negative: &mut bool| {
        let token = word.trim();
        if !matches!(token, "" | "@" | "#" | "$") {
            let terms = if *negative { &mut group.exclude } else { &mut group.include };
            terms.push(token.to_lowercase());
        }
        *negative = false;
        word.clear();
    };
    for c in text.chars() {
        if escaped {
            word.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            let prefix = word.chars().count() == 1
                && !word.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '|'));
            if quoted || (!word.is_empty() && !prefix) {
                flush(out.last_mut().unwrap(), &mut word, &mut negative);
                quoted = false;
            } else {
                quoted = true;
            }
        } else if !quoted && (c.is_whitespace() || c == '|') {
            flush(out.last_mut().unwrap(), &mut word, &mut negative);
            if c == '|' { out.push(Group::default()); }
        } else if !quoted && word.is_empty() && c == '-' {
            negative = true;
        } else {
            word.push(c);
        }
    }
    flush(out.last_mut().unwrap(), &mut word, &mut negative);
    out.retain(|g| !g.include.is_empty() || !g.exclude.is_empty());
    out
}

struct Fields<'a> {
    names:&'a [String], mods:&'a [String], tags:&'a [String], tooltip:&'a [String], visible:bool,
}

fn matches(item: &Fields, term: &str) -> bool {
    let contains = |fields: &[String], s: &str| fields.iter().any(|f| f.contains(s));
    match term.as_bytes()[0] {
        b'@' => contains(&item.mods, &term[1..]),
        b'#' => contains(&item.tags, &term[1..]),
        b'$' => contains(&item.tooltip, &term[1..]),
        _ => contains(&item.names, term) || contains(&item.tooltip, term),
    }
}

pub(super) fn filter(rt: &Runtime, query: &str) -> Vec<usize> {
    filter_sorted(rt, query, SortMode::Mod)
}

pub(super) fn filter_sorted(rt: &Runtime, query: &str, sort: SortMode) -> Vec<usize> {
    // One intersection across types, including the negative-only fallback.
    let items:Vec<_>=rt.items.iter().map(|i|Fields{names:&i.names,mods:&i.mods,tags:&i.tags,
        tooltip:&i.tooltip,visible:i.visible()}).chain(rt.fluids.iter().map(|f|Fields{
        names:&f.names,mods:&f.mods,tags:&f.tags,tooltip:&[],visible:f.visible()})).collect();
    let mut groups = groups(query);
    // IngredientFilter.getSearchResults starts from all entries when the
    // positive intersection is empty and the group contains exclusions.
    for group in &mut groups {
        if !group.exclude.is_empty() && !items.iter().any(|i| group.include.iter().all(|t| matches(i,t))) {
            group.include.clear();
        }
    }
    let mut indices:Vec<_>=items.iter().enumerate().filter_map(|(idx,item)| {
        (item.visible && (groups.is_empty() || groups.iter().any(|g|
            g.include.iter().all(|t| matches(item,t)) && !g.exclude.iter().any(|t| matches(item,t))
        ))).then_some(idx)
    }).collect();
    match sort {
        SortMode::Mod => {
            if !rt.fluids.is_empty() {
                indices.sort_by_key(|&i| {
                    let m=items[i].mods;
                    (m[1]!="minecraft",&m[0],i>=rt.items.len())
                });
            }
        }
        SortMode::Name => {
            indices.sort_by(|&a, &b| {
                let na = items[a].names.first().map_or("", String::as_str);
                let nb = items[b].names.first().map_or("", String::as_str);
                let ia = rt.items.get(a).map(|i| i.id.as_str()).unwrap_or_else(|| rt.fluids[a - rt.items.len()].id.as_str());
                let ib = rt.items.get(b).map(|i| i.id.as_str()).unwrap_or_else(|| rt.fluids[b - rt.items.len()].id.as_str());
                na.cmp(nb).then_with(|| ia.cmp(ib))
            });
        }
        SortMode::Id => {
            indices.sort_by(|&a, &b| {
                let ia = rt.items.get(a).map(|i| i.id.as_str()).unwrap_or_else(|| rt.fluids[a - rt.items.len()].id.as_str());
                let ib = rt.items.get(b).map(|i| i.id.as_str()).unwrap_or_else(|| rt.fluids[b - rt.items.len()].id.as_str());
                ia.cmp(ib).then_with(|| a.cmp(&b))
            });
        }
    }
    indices
}
