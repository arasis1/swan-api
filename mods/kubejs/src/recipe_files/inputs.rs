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
#[cfg(test)]
pub(super) fn select(scripts: Vec<Script>, loaded: Option<&HashSet<String>>) -> Result<Vec<Script>, String> {
    select_with_routes(scripts, &crate::server_events::routes(loaded, &[]))
}

pub(super) fn select_with_routes(mut scripts: Vec<Script>, routes: &crate::server_events::Routes)
    -> Result<Vec<Script>, String>
{
    let mut files = Vec::new();
    let mut declarations = HashMap::<String, Vec<usize>>::new();
    let mut needed = HashSet::new();
    let mut pending = Vec::new();
    // Event targets are resolved at registration, before callback closures
    // see the complete set of constants from this reload.
    let mut aliases = HashMap::new();
    super::sort_scripts(&mut scripts);
    for (i, mut file) in scripts.into_iter().enumerate() {
        // These trees already have consumers for declarations, tags, viewer,
        // native and extension bindings alongside the recipe handlers.
        if file.location.starts_with("server_scripts:recipes/") ||
            file.location.starts_with("server_scripts:unification/") {
            needed.insert(i);
            files.push((file, Index::default()));
            continue;
        }
        let index = project(&mut file, routes, &mut aliases)?;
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
    // Native callbacks can close over constants from otherwise unselected
    // scripts. Keep these out of the recipe globals and never run the file.
    let mut names: HashSet<_> = files.iter().flat_map(|(_, index)| &index.native_refs).collect();
    let mut locals = crate::recipes::Globals::default();
    if !names.is_empty() {
        let mut order: Vec<_> = files.iter().enumerate().filter(|(i, _)| !needed.contains(i)).collect();
        order.sort_by(|(_, (a, _)), (_, (b, _))| super::script_order(a, b));
        // Initializers can refer to earlier constants. Walk backwards to find
        // those dependencies, then evaluate in the original declaration order.
        for (_, (_, index)) in order.iter().rev() {
            for constant in index.constants.iter().rev() {
                if names.contains(&constant.name) { names.extend(&constant.references); }
            }
        }
        for (_, (file, index)) in order {
            for Constant { name, span, .. } in &index.constants {
                if names.contains(name) {
                    crate::recipes::listeners::capture_const(&mut locals, &file.source[span.clone()], &routes.bindings)
                        .map_err(|e| format!("{}:{}: {name}: {}", file.location,
                            file.source[..span.start].matches('\n').count() + e.line, e.message))?;
                }
            }
        }
    }
    Ok(files.into_iter().enumerate().filter_map(|(i, (mut file, index))| {
        for listener in &mut file.listeners {
            if listener.native_class.is_some() { listener.capture(&locals); }
        }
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
    let Some(source) = project(&mut file, &crate::server_events::routes(None, &[]), &mut HashMap::new())?.viewer else { return Ok(None) };
    file.source = source;
    Ok(Some(file))
}

struct Constant {
    name: String,
    span: std::ops::Range<usize>,
    references: Vec<String>,
}

#[derive(Default)]
struct Index {
    native_refs: HashSet<String>,
    constants: Vec<Constant>,
    server_data: bool,
    viewer: Option<String>,
    declarations: Vec<String>,
    references: HashSet<String>,
}

fn project(file: &mut Script, routes: &crate::server_events::Routes,
    aliases: &mut HashMap<String, String>) -> Result<Index, String>
{
    use crate::recipes::listeners::{event_class_literal, projected_native};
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
    let references = |start: usize, end: usize| {
        let first = identifiers.partition_point(|(pos, _)| *pos <= start);
        let last = identifiers.partition_point(|(pos, _)| *pos < end);
        identifiers[first..last].iter().map(|(_, id)| id.to_string())
    };
    for (i, &(start, name)) in tokens.iter().enumerate() {
        // Parentheses can continue a preceding expression even across a newline.
        if !routes.listeners.is_empty() && name == "("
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
                aliases.remove(*ident);
                let java = matches!(tokens.get(i+3), Some((_, "Java")));
                if (name == "const" || java) && !routes.native.is_empty()
                    && matches!(tokens.get(i+2), Some((_, "=")))
                    && let Some(last) = (i+3..tokens.len()).find(|&j| standalone(&tokens, i, j, source))
                {
                    let (at, token) = tokens[last];
                    let end = at + token.len();
                    if java && let Some(class) = event_class_literal(&source[tokens[i+3].0..end])
                        && routes.native.contains(&class)
                    {
                        aliases.insert(ident.to_string(), class);
                    }
                    index.constants.push(Constant { name: ident.to_string(), span: start..end,
                        references: references(tokens[i+2].0, end).collect() });
                }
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
            if event == "NativeEvents.onEvent" && standalone(&tokens, i, i+4, source)
            {
                let line = 1 + source[..start].matches(['\n','\u{2028}','\u{2029}']).count();
                routes.bindings.require_native(&file.location, line)?;
                if let Some(call) = projected_native(source, *open, *end, aliases)
                    && routes.native.contains(&call.class)
                {
                    if call.java { routes.bindings.require_java().map_err(|e| error(start, &e))?; }
                    let priority = call.priority.map_err(|e| error(start, &e.message))?;
                    index.native_refs.extend(references(call.first, *end).filter(|id| !call.callback.parameters.contains(id)));
                    file.listeners.push(crate::recipes::listeners::Projected::native(call.class, priority, call.callback, line));
                }
            } else if !routes.listeners.is_empty() && standalone(&tokens, i, i+4, source)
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
