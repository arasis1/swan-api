use super::{Script, at, open_checked};
use std::{collections::{HashMap, HashSet}, fs, io::{self, Read}, path::Path};

pub(super) fn pack_mode(root: &Path) -> Result<String, String> {
    let dir = root.join("kubejs/config");
    let optional = |path: &Path, directory| -> Result<Option<fs::File>, String> {
        match open_checked(path, directory) {
            Ok(f) => Ok(Some(f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(at(path, e)),
        }
    };
    let Some(_guard) = optional(&dir, true)? else { return Ok(String::new()) };
    let path = dir.join("common.json");
    let Some(mut file) = optional(&path, false)? else { return Ok(String::new()) };
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|e| at(&path, e))?;
    use mod_api::serde_json::{self, Value};
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| at(&path, e))?;
    match &value["packmode"] {
        Value::Null => Ok(String::new()),
        Value::String(mode) => Ok(mode.clone()),
        Value::Bool(_) | Value::Number(_) => Ok(value["packmode"].to_string()),
        _ => Err(at(&path, "unsupported packmode")),
    }
}

// Only route events here. The declaration and recipe parsers still validate the
// entire selected program. Never extract a callback out of a branch or alias.
pub(super) fn select(scripts: Vec<Script>, loaded: Option<&HashSet<String>>) -> Result<Vec<Script>, String> {
    let routes = crate::server_events::routes(loaded);
    let mut files = Vec::new();
    let mut declarations = HashMap::<String, Vec<usize>>::new();
    let mut needed = HashSet::new();
    let mut pending = Vec::new();
    for (i, mut file) in scripts.into_iter().enumerate() {
        // These trees already have consumers for declarations, tags, viewer,
        // native and extension bindings alongside the recipe handlers.
        if file.location.starts_with("server_scripts:recipes/") ||
            file.location.starts_with("server_scripts:unification/") {
            needed.insert(i);
            files.push((file, Index::default()));
            continue;
        }
        let index = project(&mut file, &routes)?;
        if index.server_data { pending.push(i); }
        for name in &index.declarations {
            declarations.entry(name.clone()).or_default().push(i);
        }
        files.push((file, index));
    }
    // Include shared declaration files transitively, retaining discovery order
    // for the stable priority sort. Never load a helper once per caller.
    while let Some(i) = pending.pop() {
        if !needed.insert(i) { continue; }
        for name in &files[i].1.references {
            if let Some(indices) = declarations.get(name) { pending.extend(indices); }
        }
    }
    Ok(files.into_iter().enumerate().filter_map(|(i, (mut file, index))| {
        if !needed.contains(&i) {
            if index.viewer.is_none() && file.listeners.is_empty() { return None; }
            file.source = index.viewer.unwrap_or_default();
        }
        Some(file)
    }).collect())
}

#[cfg(feature = "jei")]
pub(super) fn client_viewer(mut file: Script) -> Result<Option<Script>, String> {
    if !file.source.contains("RecipeViewerEvents") { return Ok(None); }
    let Some(source) = project(&mut file, &Default::default())?.viewer else { return Ok(None) };
    file.source = source;
    Ok(Some(file))
}

#[derive(Default)]
struct Index {
    server_data: bool,
    viewer: Option<String>,
    declarations: Vec<String>,
    references: HashSet<String>,
}

fn project(file: &mut Script, routes: &crate::server_events::Routes) -> Result<Index, String> {
    let source = file.source.as_str();
    let error = |pos: usize, message: &str| {
        let line = 1 + source[..pos].matches(['\n', '\u{2028}', '\u{2029}']).count();
        format!("{}:{line}: {message}", file.location)
    };
    let mut tokens = Vec::new();
    let mut stack = Vec::new();
    let mut pos = 0;
    let mut index = Index::default();
    let mut identifiers = Vec::new();
    let mut skip = Vec::new();
    let mut previous = "";
    let mut nested = None;
    let mut nested_tags = Vec::new();
    while pos < source.len() {
        let start = pos;
        let rest = &source[pos..];
        let c = rest.chars().next().unwrap();
        pos += c.len_utf8();
        if stack.last() == Some(&'\x60') {
            match c {
                '\\' => if let Some(x) = source[pos..].chars().next() { pos += x.len_utf8(); },
                '\x60' => { stack.pop(); previous = "literal"; }
                '$' if source[pos..].starts_with('{') => {
                    pos += 1;
                    stack.push('{');
                    previous = "{";
                }
                _ => {}
            }
            continue;
        }
        if c.is_whitespace() { continue; }
        if rest.starts_with("//") {
            pos = start + rest.find(['\n','\u{2028}','\u{2029}']).unwrap_or(rest.len());
            continue;
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            pos = start + 4 + comment.find("*/").ok_or_else(|| error(start, "unclosed comment"))?;
            continue;
        }
        let regex = c == '/' && matches!(previous, "" | "=" | "(" | "[" | "," | ":" | "!" | "return" | ">" | ";" | "{");
        if c == '_' || c == '$' || c.is_alphanumeric() {
            pos = start + rest.find(|x: char| x != '_' && x != '$' && !x.is_alphanumeric()).unwrap_or(rest.len());
        } else if matches!(c, '\'' | '"') || regex {
            let mut closed = false;
            let mut class = false;
            while pos < source.len() {
                let x = source[pos..].chars().next().unwrap();
                pos += x.len_utf8();
                if regex && x == '[' { class = true; }
                if regex && x == ']' { class = false; }
                if x == c && !class { closed = true; break; }
                if x == '\\' {
                    if let Some(next) = source[pos..].chars().next() { pos += next.len_utf8(); }
                }
            }
            if !closed { return Err(error(start, "unclosed literal")); }
        }
        let token = &source[start..pos];
        if let Some((at, dot)) = nested.take() {
            match (dot, token) {
                (false, ".") => nested = Some((at, true)),
                // Keep the enclosing condition for the registration parser.
                (true, "tags") => {
                    index.server_data = true;
                    nested_tags.push(at);
                }
                (true, method) if method != "recipes" && method.starts_with(char::is_alphabetic) => {}
                _ => return Err(error(at, "unsupported nested ServerEvents reference")),
            }
        }
        if previous != "." && (c == '_' || c == '$' || c.is_alphabetic()) {
            identifiers.push((start, token));
        }
        if matches!(token, "eval" | "Function" | "globalThis" | "\\") ||
            previous == "[" && matches!(token, "'ServerEvents'" | "\"ServerEvents\"") {
            return Err(error(start, "unsupported dynamic server script"));
        }
        previous = token;
        if token == "ServerEvents" && !stack.is_empty() {
            nested = Some((start, false));
        }
        match c {
            '(' | '{' | '[' | '\x60' => {
                if stack.is_empty() { tokens.push((start, token)); }
                stack.push(c);
            }
            ')' | '}' | ']' => {
                if !matches!((stack.pop(), c), (Some('('), ')') | (Some('{'), '}') | (Some('['), ']')) {
                    return Err(error(start, "unbalanced server script"));
                }
                if stack.is_empty() { tokens.push((start, token)); }
            }
            _ if stack.is_empty() => tokens.push((start, token)),
            _ => {}
        }
    }
    if !stack.is_empty() { return Err(error(source.len(), "unclosed server script")); }
    for (i, &(start, name)) in tokens.iter().enumerate() {
        // Parentheses can continue a preceding expression even across a newline.
        if routes.listeners && name == "("
            && let [(_, ")"), (_, "("), (end, ")"), ..] = &tokens[i+1..]
            && statement_prefix(&tokens[..i]) && standalone(&tokens, i, i+3, source)
            && let Some(listeners) = crate::recipes::listeners::projected_iife(source, start, *end)
        {
            file.listeners.extend(listeners);
            let after = match tokens.get(i+4) {
                Some((semicolon, ";")) => semicolon + 1,
                _ => end + 1,
            };
            skip.push(start..after);
            continue;
        }
        if matches!(name, "let" | "const" | "var" | "function") {
            if let Some((_, ident)) = tokens.get(i+1) {
                index.declarations.push((*ident).to_owned());
            }
        }
        if !name.ends_with("Events") && name != "LootJS" { continue; }
        let [(_, "."), (_, method), (open, "("), (end, ")"), ..] = &tokens[i+1..] else {
            if name == "ServerEvents" { return Err(error(start, "unsupported dynamic ServerEvents reference")); }
            continue;
        };
        let event = format!("{name}.{method}");
        if name == "RecipeViewerEvents" && matches!(*method, "removeCategories" | "removeEntries") {
            if i > 0 {
                let (pos, prev) = tokens[i-1];
                if prev != ";" && prev != "}" && !(prev == ")" && source[pos+1..start].contains('\n')) {
                    return Err(error(start, "expected standalone viewer registration"));
                }
                if prev == ")" && i >= 3 && matches!(tokens[i-3].1, "if" | "while" | "for") {
                    return Err(error(start, "conditional viewer registration"));
                }
            }
            // Preserve line numbers for standalone viewer registrations in mixed files.
            let out = index.viewer.get_or_insert_with(String::new);
            let line = source[..start].matches('\n').count();
            out.extend(std::iter::repeat_n('\n', line - out.matches('\n').count()));
            out.push_str(&source[start..=*end]);
            out.push(';');
        } else if (name == "ServerEvents" && matches!(*method, "recipes" | "tags"))
            || routes.events.contains(event.as_str()) {
            // Named builders share the file's declarations and dependency closure.
            index.server_data = true;
        } else {
            // A listener has no name inventory. Keep only complete standalone
            // callbacks for its owner to claim; do not admit the enclosing file.
            if routes.listeners && standalone(&tokens, i, i+4, source)
                && let Some(callback) = crate::recipes::listeners::projected_callback(source, *open, *end)
            {
                let line = 1 + source[..start].matches(['\n','\u{2028}','\u{2029}']).count();
                file.listeners.push(crate::recipes::listeners::Projected::global(event, callback, line));
            }
            let mut after = end + 1;
            if let Some((semicolon, ";")) = tokens.get(i+5) { after = semicolon + 1; }
            skip.push(start..after);
        }
    }
    for (pos, ident) in identifiers {
        if !skip.iter().any(|range| range.contains(&pos)) {
            index.references.insert(ident.to_owned());
        }
    }
    if skip.is_empty() { return Ok(index); }
    if let Some(pos) = nested_tags.into_iter().find(|pos| skip.iter().any(|span| span.contains(pos))) {
        return Err(error(pos, "unsupported tag registration inside another event"));
    }
    // Preserve offsets and diagnostic lines even for non-ASCII callbacks.
    let mut bytes = std::mem::take(&mut file.source).into_bytes();
    for span in skip {
        for b in &mut bytes[span] {
            if *b != b'\n' { *b = b' '; }
        }
    }
    file.source = String::from_utf8(bytes).unwrap();
    Ok(index)
}

fn statement_prefix(mut before: &[(usize, &str)]) -> bool {
    // A declaration can end without a semicolon. An object literal or
    // function expression followed by '(' is still part of a call chain.
    while let [prefix @ .., (_, "function"), _, (_, "("), (_, ")"), (_, "{"), (_, "}")] = before {
        before = prefix;
    }
    matches!(before, [] | [.., (_, ";")])
}

fn standalone(tokens: &[(usize, &str)], i: usize, end: usize, source: &str) -> bool {
    let newline = |left: usize, right: usize| source[left..right].contains(['\n','\u{2028}','\u{2029}']);
    if i > 0 {
        let (pos, prev) = tokens[i-1];
        if !matches!(prev, ";" | "}") {
            if !newline(pos + prev.len(), tokens[i].0) { return false; }
            if prev == ")" && i >= 3 && matches!(tokens[i-3].1, "if" | "while" | "for" | "with") {
                return false;
            }
            if matches!(prev, "else" | "do" | "new" | "void" | "typeof" | "delete" | "await" | "instanceof" | "in")
                || !(matches!(prev, ")" | "]") || prev.starts_with(['\'', '"', '_', '$']) || prev.starts_with(char::is_alphanumeric))
            { return false; }
        }
    }
    match tokens.get(end+1) {
        None | Some((_, ";")) => true,
        Some((pos, next)) => newline(tokens[end].0 + 1, *pos)
            && (next.starts_with(char::is_alphabetic) || next.starts_with(['_', '$', '\'', '"', '{'])),
    }
}
