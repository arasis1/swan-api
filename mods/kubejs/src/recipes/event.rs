use super::*;
use std::collections::HashSet;
use super::arrays::Parameters;
pub(super) use super::arrays::Arrays;
#[path = "helpers.rs"]
mod helpers;
#[path = "shared.rs"]
mod shared;
#[path = "indexed.rs"]
mod indexed;
#[path = "event/generated.rs"]
mod generated;
#[path = "event/entries.rs"]
mod entries;
#[path = "event/entries_body.rs"]
mod entries_body;
#[path = "source_actions.rs"]
mod source_actions;
#[path = "method_aliases.rs"]
mod method_aliases;

pub(super) fn resource_id(value: &str) -> bool {
    let Some((namespace, path)) = value.split_once(':') else {
        return false;
    };
    let common = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b);
    !namespace.is_empty()
        && !path.is_empty()
        && namespace.bytes().all(common)
        && path.bytes().all(|b| common(b) || b == b'/')
}

pub(super) fn reserved(name: &str) -> bool {
    const WORDS: &str = "break case catch class const continue debugger default delete do else \
        enum export extends false finally for function if import in instanceof new null return \
        super switch this throw true try typeof var void while with";
    WORDS.split_ascii_whitespace().any(|word| word == name)
}

pub(super) enum Call {
    Info { line: usize, message: String },
    Add(Recipe),
    Guarded(super::GuardedRecipe),
    AutoJson { line: usize, serializer: String, json: String },
    AutoCrafting { line: usize, serializer: String, json: String },
    Schema(schema::Invocation),
    Remove { line: usize, value: mod_api::serde_json::Value },
    Rename { line: usize, filter: mod_api::serde_json::Value, suffix: String },
    Merge { line: usize, filter: mod_api::serde_json::Value, patches: Vec<mod_api::serde_json::Value> },
    ReplaceInput(InputReplacement),
    ReplaceOutput(OutputReplacement),
}

#[derive(Default)]
struct Output<'a> {
    schemas: Option<&'a dyn SchemaProvider>,
    captures: method_aliases::Captures,
    empty_global_lists: HashSet<String>,
    used_empty_global: bool,
    member_depth: usize,
    nested_rows: usize,
    index_depth: usize,
    work: locals::Budget,
    calls: Vec<Call>,
    allow_remove: bool,
    expanded: usize,
    bytes: usize,
}

impl Output<'_> {
    fn indexed_row(&mut self, cursor: &Cursor<'_>) -> Result<(), Error> {
        self.reserve_rows(cursor, 1)
    }

    fn reserve_rows(&mut self, cursor: &Cursor<'_>, count: usize) -> Result<(), Error> {
        if count > 4096usize.saturating_sub(self.nested_rows) {
            return Err(cursor.error("indexed recipe row limit exceeded"));
        }
        self.nested_rows += count;
        Ok(())
    }

    fn account(&mut self, cursor: &Cursor<'_>, bytes: usize) -> Result<(), Error> {
        self.expanded += 1;
        self.bytes += bytes;
        if self.expanded > 4096 || self.bytes > 16 * 1024 * 1024 {
            return Err(cursor.error("recipe expansion limit exceeded"));
        }
        Ok(())
    }
}

impl Cursor<'_> {
    pub(super) fn events(&mut self) -> Result<Vec<Recipe>, Error> {
        self.calls(false)?.into_iter().map(|call| match call {
            Call::Info { line, .. } => Err(Error::missing_console(line)),
            Call::Add(recipe) => Ok(recipe),
            Call::Guarded(g) => Err(Error { line: g.recipe.line, message: "guarded output requires server registries".into() }),
            Call::AutoJson { line, .. } => Err(Error { line, message: "custom recipe needs server ID allocation".into() }),
            Call::AutoCrafting { line, .. } => Err(Error { line, message: "crafting recipe needs server ID allocation".into() }),
            Call::Schema(call) => Err(call.no_provider()),
            Call::Remove { line, .. } => Err(Error { line, message: "remove requires original recipes".into() }),
            Call::Rename { .. } => unreachable!("calls(false) rejects findRecipes"),
            Call::Merge { .. } => unreachable!("calls(false) rejects merge callbacks"),
            Call::ReplaceInput(_) => unreachable!("calls(false) rejects replaceInput"),
            Call::ReplaceOutput(_) => unreachable!("calls(false) rejects replaceOutput"),
        }).collect()
    }

    pub(super) fn calls(&mut self, allow_remove: bool) -> Result<Vec<Call>, Error> {
        self.calls_with_schemas(allow_remove, None)
    }

    pub(super) fn calls_with_schemas(&mut self, allow_remove: bool, schemas: Option<&dyn SchemaProvider>)
        -> Result<Vec<Call>, Error>
    {
        let mut out = Output { allow_remove, schemas, ..Output::default() };
        // Script constants share the lookup table but do not create global properties.
        out.empty_global_lists = self.globals.iter().filter_map(|(key, value)| {
            matches!(value, arrays::Element::Array(rows) if rows.is_empty()).then(|| key.clone())
        }).collect();
        self.declarations(allow_remove)?;
        let globals: Arrays = self.globals.iter().filter_map(|(name, value)| match value {
            arrays::Element::Array(items) => Some((name.clone(), items.clone())),
            _ => None,
        }).collect();
        loop {
            self.skip()?;
            if self.remaining().is_empty() {
                return Ok(out.calls);
            }
            self.expect("ServerEvents")?;
            self.expect(".")?;
            self.expect("recipes")?;
            self.expect("(")?;
            let receiver = self.callback_receiver()?;
            self.expect("{")?;
            self.aliases.clear();
            out.captures = Default::default();
            out.used_empty_global = false;
            self.prefixes.clear();
            self.used_global_fluid = false;
            let mut arrays = globals.clone();
            let mut functions = helpers::Functions::new();
            let first_call = out.calls.len();
            let mut used_entries = false;
            while !self.eat("}")? {
                let line = self.line();
                let word = self.ident()?;
                match word.as_str() {
                    "function" => {
                        let name = self.local_name(&receiver, &arrays)?;
                        if self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
                            return Err(self.error("helper conflicts with local binding"));
                        }
                        let start = self.pos;
                        let helper = self.helper_definition(&receiver, &arrays, &name)?;
                        out.captures.helpers.insert(name.clone(), (start, self.pos));
                        if let Some(separator) = self.prefix_function(&helper) {
                            self.prefixes.insert(name.clone(), (separator, false));
                        }
                        self.eat(";")?; // optional empty statement after a declaration
                        if functions.insert(name, helper).is_some() {
                            return Err(self.error("duplicate recipe helper"));
                        }
                    }
                    "var" | "let" | "const" => {
                        let name = self.binding_name(&receiver, &arrays, true)?;
                        // Rhino rejects even a repeated var in the same scope. The
                        // callback's array map also contains inherited lists.
                        if !out.captures.names.insert(name.clone()) || functions.contains_key(&name)
                            || self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
                            return Err(self.error("duplicate local or conflicting recipe helper"));
                        }
                        self.expect("=")?;
                        self.skip()?;
                        if globals.contains_key(&name) && !self.remaining().starts_with('[') {
                            return Err(self.error(format!("invalid or conflicting binding {name}")));
                        }
                        if self.remaining().strip_prefix("function").is_some_and(|tail|
                            !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')))
                        {
                            self.expect("function")?;
                            let start = self.pos;
                            let helper = self.helper_definition(&receiver, &arrays, &name)?;
                            out.captures.helpers.insert(name.clone(), (start, self.pos));
                            functions.insert(name, helper);
                            self.statement_end()?;
                        } else if self.remaining().starts_with('[') {
                            let values = self.static_array(allow_remove)?;
                            if values.is_empty() {
                                if word != "const" { return Err(self.error("empty recipe array")); }
                                arrays.insert(name.clone(), values);
                                self.generate_rows(&receiver, &mut arrays, &functions, &mut out, &name)?;
                            } else {
                                arrays.insert(name, values);
                            }
                        } else if let Some(stack) = self.stack_expression()? {
                            self.statement_end()?;
                            self.binding.get_or_insert_default().insert(name, arrays::Element::ItemStack(stack));
                        } else if self.remaining().starts_with(['"', '\'', '`'])
                            || self.remaining().starts_with(|c: char| c.is_ascii_digit())
                        {
                            let value = self.static_element(false, 0)?;
                            self.statement_end()?;
                            self.binding.get_or_insert_default().insert(name, value);
                        } else {
                            if let Some(target) = self.method_reference(&receiver)? {
                                self.aliases.insert(name, target);
                            } else {
                                self.namespace_alias(&receiver, name)?;
                            }
                            self.statement_end()?;
                        }
                    }
                    "for" => self.for_of(&receiver, &arrays, &mut functions, &mut out)?,
                    "if" => self.guarded_rows(&receiver, &arrays, &mut functions, &mut out)?,
                    _ if word == receiver || self.aliases.contains_key(&word) =>
                        self.recipe_call(line, &word, &arrays, &mut out)?,
                    "Object" if !arrays.contains_key("Object") && !functions.contains_key("Object") => {
                        used_entries = true;
                        self.entries_loop(&receiver, &arrays, &mut out, |cursor, out| {
                            cursor.entries_body(&receiver, out)
                        })?;
                    }
                    _ if arrays.contains_key(&word) =>
                        self.for_each(&receiver, &arrays, &word, &mut functions, &mut out)?,
                    _ if self.shared_function(&word).is_some() =>
                        self.with_event_arrays(&mut arrays, &mut out, |c, out| {
                            c.shared_call(&word, &receiver, out)
                        })?,
                    _ if word == "global" || self.globals.contains_key(&word) =>
                        self.member_for_each(&receiver, &arrays, &word, &mut functions, &mut out)?,
                    "console" if !functions.contains_key(&word) => self.console_log(line, &mut out)?,
                    _ => {
                        let helper = functions.get_mut(&word).ok_or_else(||
                            self.error(format!("expected recipe receiver {receiver}")))?;
                        self.invoke_local(&word, helper, &receiver, &arrays, &mut out, None)?;
                        self.statement_end()?;
                    }
                }
            }
            // Declarations later in the same callback can shadow the global too.
            if out.used_empty_global && (receiver == "global" || self.globals.contains_key("global")
                || out.captures.names.contains("global") || functions.contains_key("global")) {
                return Err(self.error("shadowed global in recipe forEach"));
            }
            if used_entries && ["Object", "global"].iter().any(|&name| {
                receiver == name || self.globals.contains_key(name)
                    || out.captures.names.contains(name) || functions.contains_key(name)
            }) {
                return Err(self.error("shadowed Object.entries source"));
            }
            if self.used_global_fluid && (receiver == "Fluid" || arrays.contains_key("Fluid")
                || self.binding.as_ref().is_some_and(|b| b.contains_key("Fluid"))
                || self.aliases.contains_key("Fluid") || functions.contains_key("Fluid"))
            {
                return Err(self.error("shadowed Fluid in recipe callback"));
            }
            if (arrays.contains_key("console") || self.aliases.contains_key("console")
                || self.binding.as_ref().is_some_and(|b| b.contains_key("console"))
                || functions.contains_key("console"))
                && out.calls[first_call..].iter().any(|call| matches!(call, Call::Info { .. }))
            {
                return Err(self.error("shadowed console in recipe callback"));
            }
            self.binding = None;
            if let Some((name, _)) = functions.iter().find(|(name, f)| !f.used &&
                !self.prefixes.get(*name).is_some_and(|(_, used)| *used)) {
                return Err(self.error(format!("unverified unused recipe helper {name}")));
            }
            self.expect(")")?;
            self.statement_end()?;
        }
    }

    pub(super) fn local_name(&mut self, receiver: &str, arrays: &Arrays) -> Result<String, Error> {
        self.binding_name(receiver, arrays, false)
    }

    // Tuple parameters and callback arrays can shadow a script list.
    // Callers check for duplicates in the new scope.
    pub(super) fn binding_name(&mut self, receiver: &str, arrays: &Arrays, allow_list_shadow: bool) -> Result<String, Error> {
        let name = self.ident()?;
        let shadows_list = allow_list_shadow && matches!(self.globals.get(&name), Some(arrays::Element::Array(_)));
        if reserved(&name)
            || matches!(name.as_str(), "let" | "Item" | "Math" | "ServerEvents" | "arguments")
            || name == receiver
            || (!shadows_list && (self.globals.contains_key(&name) || arrays.contains_key(&name)))
            || self.aliases.contains_key(&name)
        {
            return Err(self.error(format!("invalid or conflicting binding {name}")));
        }
        Ok(name)
    }

    fn static_array(&mut self, filters: bool) -> Result<Vec<arrays::Element>, Error> {
        self.skip()?;
        if !self.remaining().starts_with('[') {
            return Err(self.error("unsupported declaration initializer; expected a fixed array"));
        }
        let values = self.array_elements(filters, 0)?;
        self.statement_end()?;
        Ok(values)
    }

    fn for_of(&mut self, receiver: &str, arrays: &Arrays,
              functions: &mut helpers::Functions, out: &mut Output) -> Result<(), Error> {
        self.expect("(")?;
        let kind = self.ident()?;
        if !matches!(kind.as_str(), "let" | "var") {
            return Err(self.error("expected let or var in recipe loop"));
        }
        let name = self.local_name(receiver, arrays)?;
        if self.eat("=")? {
            return self.indexed_loop(receiver, arrays, functions, out, &name, kind == "let");
        }
        if kind != "let" || self.ident()? != "of" {
            return Err(self.error("expected of in recipe loop"));
        }
        let array = self.ident()?;
        self.expect(")")?;
        self.expand(receiver, arrays, &array, Parameters::Single(name), functions, out)
    }

    // for (var i = 0; i < rows.length; i++) { var row = rows[i]; ... }
    // Only accept the canonical traversal. Never reinterpret arbitrary loop bounds.
    fn indexed_header(&mut self, index: &str, arrays: &Arrays) -> Result<String, Error> {
        if self.number()? != "0" { return Err(self.error("expected zero-based loop")); }
        self.expect(";")?;
        if self.ident()? != index { return Err(self.error("wrong loop counter")); }
        self.expect("<")?;
        let name = self.ident()?;
        if !arrays.contains_key(&name) { return Err(self.error("expected fixed array")); }
        self.expect(".")?;
        if self.ident()? != "length" { return Err(self.error("expected array length")); }
        self.index_increment(index)?;
        Ok(name)
    }

    fn index_increment(&mut self, index: &str) -> Result<(), Error> {
        self.expect(";")?;
        if self.ident()? != index || self.skip_has_newline()? {
            return Err(self.error("expected postfix loop increment"));
        }
        self.expect("++")?;
        self.expect(")")?;
        self.expect("{")?;
        self.skip()
    }

    fn indexed_loop(&mut self, receiver: &str, arrays: &Arrays, functions: &mut helpers::Functions,
                    out: &mut Output, index: &str, scoped: bool) -> Result<(), Error> {
        if scoped && let Some(range) = self.integer_range(index)? {
            let count = usize::try_from(range.end - range.start)
                .map_err(|_| self.error("invalid recipe range"))?;
            out.reserve_rows(self, count)?;
            return self.scoped_index(receiver, arrays, functions, out, index, range);
        }
        let name = self.indexed_header(index, arrays)?;
        let rows = &arrays[&name];
        if scoped && self.remaining().starts_with("let") {
            return self.scoped_index(receiver, arrays, functions, out, index, 0..rows.len() as i64);
        }
        if out.index_depth > 0 { return Err(self.error("expected block-scoped indexed row")); }
        let row_kind = self.ident()?;
        if !matches!(row_kind.as_str(), "var" | "let" | "const") {
            return Err(self.error("expected indexed row binding"));
        }
        let row = self.local_name(receiver, arrays)?;
        if row == index || [row.as_str(), index].iter().any(|n| functions.contains_key(*n) || *n == "console") {
            return Err(self.error("conflicting indexed loop binding"));
        }
        self.expect("=")?;
        if self.ident()? != name { return Err(self.error("expected loop array")); }
        self.expect("[")?;
        if self.ident()? != index { return Err(self.error("expected loop index")); }
        self.expect("]")?;
        self.statement_end()?;
        if rows.is_empty() { return Err(self.error("cannot verify empty recipe loop")); }
        let scope = self.binding.get_or_insert_default();
        if scope.contains_key(index) || scope.contains_key(&row) {
            return Err(self.error("indexed loop shadows an outer binding"));
        }
        let outer: HashSet<_> = scope.keys().cloned().collect();
        let start = self.pos;
        for (i, value) in rows.iter().enumerate() {
            self.pos = start;
            let scope = self.binding.as_mut().unwrap();
            scope.retain(|name, _| outer.contains(name));
            scope.insert(index.to_owned(), arrays::Element::Integer(i as i64));
            scope.insert(row.clone(), value.clone());
            self.loop_body(receiver, arrays, functions, out).map_err(|mut e| {
                e.message = format!("{name}[{i}]: {}", e.message); e
            })?;
        }
        let scope = self.binding.as_mut().unwrap();
        scope.retain(|name, _| outer.contains(name));
        if !scoped { scope.insert(index.to_owned(), arrays::Element::Integer(rows.len() as i64)); }
        if row_kind == "var" { scope.insert(row, rows.last().unwrap().clone()); }
        Ok(())
    }

    fn for_each(&mut self, receiver: &str, arrays: &Arrays, array: &str,
                functions: &mut helpers::Functions, out: &mut Output) -> Result<(), Error> {
        self.expect(".")?;
        self.expect("forEach")?;
        self.expect("(")?;
        self.skip()?;
        if !functions.is_empty() && !self.remaining().starts_with('(') {
            let start = self.pos;
            let name = self.ident()?;
            if let Some(helper) = functions.get_mut(&name) {
                self.expect(")")?;
                if arrays[array].is_empty() {
                    return Err(self.error("cannot verify empty forEach callback"));
                }
                for value in &arrays[array] {
                    self.invoke_local(&name, helper, receiver, arrays, out, Some(value))?;
                }
                return self.statement_end();
            }
            self.pos = start;
        }
        let params = self.array_parameters(receiver, arrays)?;
        self.expand(receiver, arrays, array, params, functions, out)?;
        self.expect(")")?;
        self.statement_end()
    }

    fn expand(&mut self, receiver: &str, arrays: &Arrays, array: &str, params: Parameters,
              functions: &mut helpers::Functions, out: &mut Output) -> Result<(), Error> {
        let values = arrays.get(array)
            .ok_or_else(|| self.error(format!("unknown recipe array {array}")))?;
        if values.is_empty() {
            return Err(self.error("cannot verify empty recipe loop"));
        }
        self.expect("{")?;
        let start = self.pos;
        let outer = self.binding.as_ref().map(|b| b.keys().cloned().collect::<HashSet<_>>());
        for (index, value) in values.iter().enumerate() {
            self.pos = start;
            let scope = params.bind(value)
                .map_err(|e| self.error(format!("{array}[{index}]: {e}")))?;
            if scope.keys().any(|key| outer.as_ref().is_some_and(|b| b.contains(key))) {
                return Err(self.error(format!("{array}: conflicting forEach binding")));
            }
            self.binding.get_or_insert_default().extend(scope);
            let result = self.loop_body(receiver, arrays, functions, out);
            if let Some(outer) = &outer {
                self.binding.as_mut().unwrap().retain(|key, _| outer.contains(key));
            } else {
                self.binding = None;
            }
            result.map_err(|mut error| {
                error.message = format!("{array}[{index}]: {}", error.message);
                error
            })?;
        }
        Ok(())
    }

    fn guarded_rows(&mut self, receiver: &str, arrays: &Arrays, functions: &mut helpers::Functions,
        out: &mut Output) -> Result<(), Error>
    {
        self.expect("(")?;
        if self.eat("Array")? {
            if arrays.contains_key("Array") || self.globals.contains_key("Array")
                || receiver == "Array" || functions.contains_key("Array") || self.aliases.contains_key("Array") {
                return Err(self.error("shadowed Array"));
            }
            self.parts(&[".", "isArray", "("])?;
            let list = self.ident()?;
            self.parts(&[")", "&&", &list, ".", "length", ">", "0", ")", "{"])?;
            let values = arrays.get(&list).ok_or_else(|| self.error("expected a known recipe array"))?;
            if values.is_empty() { return function_decls::scan(self, Some('}')); }
            let line = self.line();
            if self.ident()? != receiver { return Err(self.error("expected recipe receiver")); }
            let start = self.pos;
            self.parts(&[".", "remove", "(", &list, ")"])?;
            self.pos = start;
            self.recipe_call(line, receiver, arrays, out)?;
            return self.expect("}");
        }
        if self.remaining().trim_start().starts_with("Platform.") {
            if receiver == "Platform" || self.globals.contains_key("Platform")
                || arrays.contains_key("Platform") || functions.contains_key("Platform")
                || self.binding.as_ref().is_some_and(|b| b.contains_key("Platform"))
                || self.aliases.contains_key("Platform") {
                return Err(self.error("shadowed Platform"));
            }
            let enabled = self.entry_predicate(true)?;
            self.parts(&[")", "{"])?;
            if !enabled { return function_decls::scan(self, Some('}')); }
            return self.entries_body(receiver, out);
        }
        let flag = self.startup_key()?;
        self.expect("===")?;
        let expected = match self.ident()?.as_str() {
            "true" => true, "false" => false, _ => return Err(self.error("expected boolean guard")),
        };
        self.parts(&[")", "{"])?;
        let Some(arrays::Element::Bool(value)) = self.globals.get(&flag) else {
            return Err(self.error(format!("unknown global flag {flag}")));
        };
        if *value != expected { return function_decls::scan(self, Some('}')); }
        while !self.eat("}")? {
            let name = self.ident()?;
            if name != "global" { return Err(self.error("expected guarded global loop")); }
            self.member_for_each(receiver, arrays, &name, functions, out)?;
        }
        Ok(())
    }

    fn member_for_each(&mut self, receiver: &str, arrays: &Arrays, name: &str,
                       functions: &mut helpers::Functions, out: &mut Output) -> Result<(), Error> {
        if out.member_depth >= 4 {
            return Err(self.error("nested recipe forEach limit exceeded"));
        }
        let empty_global = if name == "global" && !self.binding.as_ref().is_some_and(|b| b.contains_key(name)) {
            let start = self.pos;
            self.expect(".")?;
            let key = self.ident()?;
            self.pos = start;
            out.empty_global_lists.contains(&key)
        } else { false };
        out.used_empty_global |= empty_global;
        out.member_depth += 1;
        let local_array = matches!(self.binding.as_ref().and_then(|b| b.get(name)), Some(arrays::Element::Array(_)));
        let result = self.member_loop(receiver, arrays, name, local_array || empty_global, |c| {
            if out.member_depth > 1 {
                out.nested_rows += 1;
                if out.nested_rows > 4096 { return Err(c.error("nested recipe forEach limit exceeded")); }
            }
            c.loop_body(receiver, arrays, functions, out)
        });
        out.member_depth -= 1;
        result
    }

    // A resolved, empty startup or tag list produces zero side effects.
    // Other recipe members still require a row for schema verification.
    pub(super) fn member_loop(&mut self, receiver: &str, arrays: &Arrays, name: &str, allow_empty: bool,
        mut visit: impl FnMut(&mut Self) -> Result<(), Error>) -> Result<(), Error> {
        let arrays::Element::Array(rows) = self.copy_member(name, 0)? else {
            return Err(self.error("expected a fixed member array"));
        };
        if rows.is_empty() && !allow_empty {
            return Err(self.error("cannot verify empty member forEach"));
        }
        self.expect(".")?;
        self.expect("forEach")?;
        self.expect("(")?;
        let params = self.array_parameters(receiver, arrays)?;
        let names = match &params {
            Parameters::Single(name) => std::slice::from_ref(name),
            Parameters::Tuple(names) => names.as_slice(),
        };
        for param in names {
            if self.binding.as_ref().is_some_and(|b| b.contains_key(param)) {
                return Err(self.error(format!("conflicting forEach binding {param}")));
            }
        }
        self.expect("{")?;
        if rows.is_empty() {
            super::function_decls::scan(self, Some('}'))?;
            self.expect(")")?;
            return self.statement_end();
        }
        let start = self.pos;
        // Only the current block may create locals or push into its own lists.
        // Retain the outer rows without cloning the whole tree per iteration.
        let outer = self.binding.is_some();
        let names: HashSet<_> = self.binding.get_or_insert_default().keys().cloned().collect();
        let result = rows.into_iter().enumerate().try_for_each(|(index, row)| {
            self.pos = start;
            let scope = self.binding.as_mut().unwrap();
            match &params {
                Parameters::Single(name) => { scope.insert(name.clone(), row); }
                Parameters::Tuple(keys) => {
                    let arrays::Element::Array(row) = row else {
                        return Err(self.error("expected tuple in member forEach"));
                    };
                    let mut fields = row.into_iter();
                    for k in keys {
                        scope.insert(k.clone(), fields.next().unwrap_or(arrays::Element::Undefined));
                    }
                }
            }
            let result = visit(self);
            self.binding.as_mut().unwrap().retain(|key, _| names.contains(key));
            result.map_err(|mut e| {
                e.message = format!("{name} forEach[{index}]: {}", e.message);
                e
            })
        });
        if !outer { self.binding = None; }
        result?;
        self.expect(")")?;
        self.statement_end()
    }

    fn loop_body(&mut self, receiver: &str, arrays: &Arrays,
                 functions: &mut helpers::Functions, out: &mut Output) -> Result<(), Error> {
        self.loop_block(receiver, arrays, functions, out, 0, locals::Scope::default())
    }

    fn loop_block(&mut self, receiver: &str, arrays: &Arrays,
                  functions: &mut helpers::Functions, out: &mut Output, depth: usize,
                  local: locals::Scope) -> Result<(), Error> {
        let aliases = self.aliases.clone();
        let result = self.scoped_block(receiver, arrays, functions, out, depth, local);
        self.aliases = aliases;
        result
    }

    fn scoped_block(&mut self, receiver: &str, arrays: &Arrays,
                  functions: &mut helpers::Functions, out: &mut Output, depth: usize,
                  mut local: locals::Scope) -> Result<(), Error> {
        if depth > 12 { return Err(self.error("recipe branch nesting limit exceeded")); }
        let before = out.calls.len();
        let mut conditional = false;
        let mut mutable = HashSet::new();
        let mut vars = HashSet::new();
        let mut used_console = false;
        while !self.eat("}")? {
            let line = self.line();
            let statement = self.ident()?;
            if statement == receiver || self.aliases.contains_key(&statement) {
                self.recipe_call(line, &statement, arrays, out)?;
            } else if matches!(statement.as_str(), "const" | "let" | "var")
                && self.local_method_reference(receiver, arrays, functions)? {
                continue;
            } else if out.index_depth > 0 && statement == "let" {
                self.indexed_binding(receiver, arrays)?;
            } else if out.index_depth > 0 && statement == "for" {
                self.for_of(receiver, arrays, functions, out)?;
            } else if statement == "const" && self.array_choice(receiver, arrays, functions)? {
                continue;
            } else if statement == "var" {
                vars.insert(self.var_binding(receiver, arrays)?);
            } else if statement == "while" {
                self.local_while(receiver, arrays, out, &vars)?;
                conditional = true;
            } else if statement == "let" {
                let name = self.local_name(receiver, arrays)?;
                if self.binding.as_ref().unwrap().contains_key(&name) {
                    return Err(self.error("conflicting local binding"));
                }
                self.expect("=")?;
                if let Some(stack) = self.stack_expression()? {
                    self.statement_end()?;
                    self.binding.as_mut().unwrap().insert(name, arrays::Element::ItemStack(stack));
                    continue;
                }
                let text = self.string_value()?;
                self.statement_end()?;
                self.binding.as_mut().unwrap().insert(name.clone(), arrays::Element::Text(text));
                mutable.insert(name);
            } else if statement == "if" && let Some(selected) = self.listed(arrays)? {
                self.expect("{")?;
                if !selected {
                    function_decls::scan(self, Some('}'))?;
                    continue;
                }
                let name = self.ident()?;
                if name == "return" {
                    self.statement_end()?;
                    self.expect("}")?;
                    return function_decls::scan(self, Some('}'));
                } else if mutable.contains(&name) {
                    self.expect("=")?;
                    let value = self.string_value()?;
                    self.statement_end()?;
                    self.binding.as_mut().unwrap().insert(name, arrays::Element::Text(value));
                    if !self.eat("}")? {
                        let names: HashSet<_> = self.binding.as_ref().unwrap().keys().cloned().collect();
                        let result = self.loop_block(receiver, arrays, functions, out, depth + 1, local.clone());
                        self.binding.as_mut().unwrap().retain(|key, _| names.contains(key));
                        result?;
                    }
                } else {
                    return Err(self.error("expected return or assignment to mutable local"));
                }
            } else if statement == "if" && !mutable.is_empty() && self.rewrite_text(&mutable)? {
                continue;
            } else if statement == "if" && let Some(selected) = self.row_guard()? {
                conditional = true;
                let branch = self.pos;
                let braced = self.eat("{")?;
                if self.eat("return")? {
                    self.statement_end()?;
                    if braced { self.expect("}")?; }
                    if selected { return function_decls::scan(self, Some('}')); }
                    continue;
                }
                self.pos = branch;
                if !braced {
                    local.push_block(self, selected, &mut out.work)?;
                    continue;
                }
                let mut take = selected;
                let mut matched = false;
                let mut last = false;
                loop {
                    self.expect("{")?;
                    if take {
                        matched = true;
                        let names: HashSet<_> = self.binding.as_ref().unwrap().keys().cloned().collect();
                        self.loop_block(receiver, arrays, functions, out, depth + 1, local.clone())?;
                        self.binding.as_mut().unwrap().retain(|name, _| names.contains(name));
                    } else {
                        function_decls::scan(self, Some('}'))?;
                    }
                    if last { break; }
                    let start = self.pos;
                    if !self.ident().is_ok_and(|word| word == "else") { self.pos = start; break; }
                    last = !self.eat("if")?;
                    take = if last {
                        !matched
                    } else if matched {
                        self.expect("(")?;
                        function_decls::scan(self, Some(')'))?;
                        false
                    } else {
                        self.row_guard()?.ok_or_else(|| self.error("unsupported else if condition"))?
                    };
                }
            } else if statement == "switch" {
                self.recipe_switch(receiver, out)?;
            } else if statement == "if" && self.object_branch(receiver, arrays, out)? {
                continue;
            } else if self.object_binding(&statement) || self.bound_for_each(&statement)? {
                self.member_for_each(receiver, arrays, &statement, functions, out)?;
                conditional = true;
            } else if let Some(rows) = arrays.get(&statement) && !self.binding.as_ref().unwrap().contains_key(&statement) {
                // Charge the inner visits even when a guard returns without
                // emitting a recipe. Share the depth limit with member loops.
                out.nested_rows += rows.len();
                if out.member_depth >= 4 || out.nested_rows > 4096 {
                    return Err(self.error("nested recipe forEach limit exceeded"));
                }
                out.member_depth += 1;
                let result = self.for_each(receiver, arrays, &statement, functions, out);
                out.member_depth -= 1;
                result?;
                conditional = true;
            } else if self.shared_function(&statement).is_some() {
                self.shared_call(&statement, receiver, out)?;
                conditional = true;
            } else if let Some(helper) = functions.get_mut(&statement) {
                self.invoke_local(&statement, helper, receiver, arrays, out, None)?;
                self.statement_end()?;
            } else if statement == "console"
                && !self.binding.as_ref().is_some_and(|scope| scope.contains_key("console"))
            {
                self.console_log(line, out)?;
                used_console = true;
            } else {
                local.statement(self, &statement, receiver, arrays, &mut out.work)?;
            }
        }
        // A later const shadows the helper for the entire block as well.
        if used_console && self.binding.as_ref().is_some_and(|scope| scope.contains_key("console")) {
            return Err(self.error("shadowed console in recipe loop"));
        }
        if self.binding.as_ref().is_some_and(|scope| scope.keys().any(|k| functions.contains_key(k))) {
            return Err(self.error("shadowed recipe helper"));
        }
        if depth == 0 && !conditional && out.calls.len() == before {
            return Err(self.error("empty recipe loop"));
        }
        Ok(())
    }

    fn array_choice(&mut self, receiver: &str, arrays: &Arrays, functions: &helpers::Functions)
        -> Result<bool, Error>
    {
        let start = self.pos;
        let name = self.fresh_name(receiver, arrays)?;
        self.expect("=")?;
        let expr = self.pos;
        if !self.ident().is_ok_and(|id| id == "Array") {
            self.pos = start;
            return Ok(false);
        }
        if name == "Array" || receiver == "Array" || arrays.contains_key("Array")
            || functions.contains_key("Array") || self.aliases.contains_key("Array")
            || self.globals.contains_key("Array") || self.binding.as_ref().unwrap().contains_key("Array") {
            return Err(self.error("shadowed Array"));
        }
        self.pos = expr;
        let value = self.helper_expr()?;
        self.statement_end()?;
        self.binding.as_mut().unwrap().insert(name, value);
        Ok(true)
    }

    fn rewrite_text(&mut self, mutable: &HashSet<String>) -> Result<bool, Error> {
        let start = self.pos;
        self.expect("(")?;
        let name = self.ident()?;
        if !mutable.contains(&name) || !self.eat("===")? { self.pos = start; return Ok(false); }
        let expected = self.string()?;
        self.parts(&[")", "{"])?;
        if self.ident()? != name { self.pos = start; return Ok(false); }
        self.expect("=")?;
        let replacement = self.string_value()?;
        self.statement_end()?;
        self.expect("}")?;
        if let Some(arrays::Element::Text(text)) = self.binding.as_mut().unwrap().get_mut(&name)
            && *text == expected { *text = replacement; }
        Ok(true)
    }

    fn row_guard(&mut self) -> Result<Option<bool>, Error> {
        use arrays::Element;
        let start = self.pos;
        self.expect("(")?;
        let Ok(name) = self.ident() else { self.pos = start; return Ok(None); };
        let value = self.binding.as_ref().and_then(|b| b.get(&name));
        let selected = match (name.as_str(), value) {
            ("global", None) => {
                let values = match self.copy_member(&name, 0)? {
                    Element::Bool(flag) => { self.expect(")")?; return Ok(Some(flag)); }
                    Element::Array(values) => values,
                    _ => return Err(self.error("expected global boolean or inclusion list")),
                };
                self.parts(&[".", "includes", "("])?;
                let key = self.string_value()?;
                self.expect(")")?;
                values.iter().any(|v| matches!(v, Element::Text(s) if s == &key))
            }
            // ItemWrapper.exists queries registry membership, including air.
            // The display inventory excludes air, but a loaded registry has it.
            ("Item", None) if !self.globals.contains_key("Item") => {
                self.parts(&[".", "exists", "("])?;
                let id = self.string_value()?;
                self.expect(")")?;
                let id = if id.contains(':') { id } else { format!("minecraft:{id}") };
                if !resource_id(&id) { return Err(self.error("invalid item ID for Item.exists")); }
                let ids = self.item_ids.ok_or_else(|| self.error("missing registered items for Item.exists"))?;
                id == "minecraft:air" || ids.iter().any(|s| s == &id)
            }
            // IngredientWrapper.of(Ingredient) is identity. A fixed, valid
            // ingredient is never JS undefined, even when it has no matches.
            ("Ingredient", None) if !self.globals.contains_key("Ingredient") => {
                self.parts(&[".", "of", "("])?;
                self.crafting_ingredient(false)?;
                self.parts(&[")", "!==", "undefined"])?;
                true
            }
            (_, Some(Element::Text(text))) if self.remaining().trim_start().starts_with("===") => {
                let text = text.clone();
                self.expect("===")?;
                let selected = self.string()? == text;
                let end = self.pos;
                self.expect(")")?;
                self.eat("{")?;
                // Non-return comparisons still use custom_arms, which
                // validates the two recipe bodies and their shared IDs.
                if !self.eat("return")? { self.pos = start; return Ok(None); }
                self.pos = end;
                selected
            }
            (_, Some(Element::Text(text))) if self.remaining().trim_start().starts_with("!==") => {
                let text = text.clone();
                let mut selected = true;
                loop {
                    self.expect("!==")?;
                    selected &= text != self.string()?;
                    if !self.eat("&&")? { break; }
                    if self.ident()? != name { return Err(self.error("mismatched exclusion binding")); }
                }
                selected
            }
            (_, Some(Element::Object(_))) if self.remaining().trim_start().starts_with(')') => true,
            (_, Some(Element::Object(_))) => {
                self.expect(".")?;
                let key = self.ident()?;
                self.skip()?;
                if self.remaining().starts_with("==") {
                    self.pos = start;
                    return Ok(None);
                }
                let mut selected = self.field(&name, &key)?.is_some_and(Element::truthy);
                while self.eat("&&")? {
                    let object = self.ident()?;
                    self.expect(".")?;
                    let field = self.ident()?;
                    // Consume the syntax, but never resolve a short-circuited member.
                    selected = selected && self.field(&object, &field)?.is_some_and(Element::truthy);
                }
                selected
            }
            (_, Some(Element::Array(_))) if self.remaining().trim_start().starts_with('.') => {
                self.pos = start;
                self.expect("(")?;
                self.helper_expr()?.truthy()
            }
            (_, Some(Element::Array(_))) => {
                self.expect("[")?;
                let index = self.number()?.parse::<usize>().map_err(|_| self.error("expected fixed row index"))?;
                self.expect("]")?;
                let negate = self.eat("!==")?;
                if !negate { self.expect("===")?; }
                self.expect("false")?;
                let Element::Array(row) = &self.binding.as_ref().unwrap()[&name] else { unreachable!() };
                negate != matches!(row.get(index), Some(Element::Bool(false)))
            }
            (_, Some(Element::Integer(n))) if self.remaining().trim_start().starts_with("===") => {
                let n = *n;
                self.expect("===")?;
                self.number()?.parse::<i64>().map_err(|_| self.error("expected integer comparison"))? == n
            }
            (_, Some(v @ (Element::Bool(_) | Element::Undefined | Element::Null))) => {
                let flag = matches!(v, Element::Bool(false));
                self.parts(&["===", "false"])?;
                flag
            }
            _ => { self.pos = start; return Ok(None); }
        };
        self.expect(")")?;
        Ok(Some(selected))
    }

    // A row may contain another list, including a tuple parameter. Leave
    // .push to the current block's separate ownership checks.
    fn bound_for_each(&mut self, name: &str) -> Result<bool, Error> {
        if !matches!(self.binding.as_ref().and_then(|b| b.get(name)), Some(arrays::Element::Array(_))) {
            return Ok(false);
        }
        let start = self.pos;
        let matches = self.eat(".")? && self.eat("forEach")?;
        self.pos = start;
        Ok(matches)
    }

    pub(super) fn listed(&mut self, arrays: &Arrays) -> Result<Option<bool>, Error> {
        let start = self.pos;
        self.expect("(")?;
        self.skip()?;
        let mut literal = Vec::new();
        let name = if self.remaining().starts_with('[') {
            literal = self.array_elements(false, 0)?;
            None
        } else if let Ok(name) = self.ident() && arrays.contains_key(&name) {
            Some(name)
        } else {
            self.pos = start;
            return Ok(None);
        };
        self.parts(&[".", "includes", "("])?;
        let value = self.string_value()?;
        self.parts(&[")", ")"])?;
        let values = if let Some(key) = name {
            match self.binding.as_ref().and_then(|b| b.get(&key)) {
                Some(arrays::Element::Array(local)) => local,
                Some(_) => return Err(self.error("expected a list for includes")),
                None => &arrays[&key],
            }
        } else { &literal };
        Ok(Some(values.iter().any(|v| matches!(v, arrays::Element::Text(s) if s == &value))))
    }

    // Each arm contains one shared call and an explicit break. Only the
    // selected arm can allocate recipe IDs or mutate shared recipe lists.
    fn recipe_switch(&mut self, receiver: &str, out: &mut Output) -> Result<(), Error> {
        self.expect("(")?;
        let value = self.string_value()?;
        self.parts(&[")", "{"])?;
        let mut matched = false;
        let mut default = false;
        while !self.eat("}")? {
            if default { return Err(self.error("expected final default arm")); }
            let selected = match self.ident()?.as_str() {
                "case" => self.string()? == value && !matched,
                "default" => { default = true; !matched }
                _ => return Err(self.error("expected recipe switch label")),
            };
            self.expect(":")?;
            let helper = self.ident()?;
            if selected {
                self.shared_call(&helper, receiver, out)?;
                matched = true;
            } else {
                self.expect("(")?;
                function_decls::scan(self, Some(')'))?;
                self.statement_end()?;
            }
            self.expect("break")?;
            self.statement_end()?;
        }
        Ok(())
    }

    fn object_branch(&mut self, receiver: &str, arrays: &Arrays, out: &mut Output) -> Result<bool, Error> {
        use arrays::Element;
        let start = self.pos;
        self.expect("(")?;
        let Ok(name) = self.ident() else {
            self.pos = start;
            return Ok(false);
        };
        if let Some(Element::Text(value)) = self.binding.as_ref().and_then(|b| b.get(&name)) {
            let value = value.clone();
            if !self.eat("===")? { self.expect("==")?; }
            let selected = self.string()? == value;
            self.expect(")")?;
            return self.custom_arms(receiver, arrays, out, selected);
        }
        if !self.object_binding(&name) {
            self.pos = start;
            return Ok(false);
        }
        self.expect(".")?;
        let key = self.ident()?;
        if !self.eat("===")? { self.expect("==")?; }
        // Both operands must be strings, so loose equality needs no JS coercion.
        let expected = self.string()?;
        let selected = match self.field(&name, &key)? {
            Some(Element::Text(value)) => value == &expected,
            _ => return Err(self.error("expected string field for comparison")),
        };
        self.expect(")")?;
        self.custom_arms(receiver, arrays, out, selected)
    }

    fn custom_arms(&mut self, receiver: &str, arrays: &Arrays, out: &mut Output, selected: bool) -> Result<bool, Error> {
        // Validate both arms. Only the selected arm may affect the shared ID set.
        let mut inactive = Output::default();
        for arm in [true, false] {
            if !arm && self.ident()? != "else" {
                return Err(self.error("expected else after object flag branch"));
            }
            self.expect("{")?;
            self.skip()?;
            let line = self.line();
            if self.ident()? != receiver {
                return Err(self.error("expected recipe receiver in object flag branch"));
            }
            let method = self.pos;
            self.expect(".")?;
            if self.ident()? != "custom" {
                return Err(self.error("expected custom recipe in object flag branch"));
            }
            self.pos = method;
            self.recipe_call(line, receiver, arrays, if arm == selected { out } else { &mut inactive })?;
            self.expect("}")?;
        }
        Ok(true)
    }

    fn recipe_call(&mut self, line: usize, target: &str, arrays: &Arrays, out: &mut Output) -> Result<(), Error> {
        let (method, schema) = self.recipe_target(target)?;
        if let Some(schema) = schema {
            let (args, bytes) = self.schema_args(&schema, arrays)?;
            let mut steps = Vec::new();
            let id = loop {
                let end = self.pos;
                if !self.eat(".")? {
                    self.pos = end;
                    self.statement_end()?;
                    break None;
                }
                self.skip()?;
                let line = self.line();
                let method = self.ident()?;
                if method == "id" {
                    break Some(self.id_argument(out)?);
                }
                let (args, bytes) = self.schema_args(&method, arrays)?;
                out.account(self, method.len() + bytes)?;
                steps.push(BuilderStep { method, args, line });
            };
            out.account(self, id.as_ref().map_or(0, String::len) + schema.len() + bytes)?;
            out.calls.push(Call::Schema(schema::Invocation { schema, args, steps, id, line }));
            return Ok(());
        }
        self.expect("(")?;
        self.skip()?;
        let object_line = self.line();
        if matches!(method.as_str(), "remove" | "replaceInput" | "replaceOutput" | "findRecipes" | "forEachRecipe") {
            if !out.allow_remove {
                return Err(Error { line, message: format!("{method} requires original recipes") });
            }
            let (value, bytes) = self.filter_value(arrays)?;
            if matches!(method.as_str(), "findRecipes" | "forEachRecipe") {
                let find = method == "findRecipes";
                if find {
                    self.eat(",")?;
                    self.parts(&[")", ".", "forEach", "("])?;
                } else {
                    self.expect(",")?;
                }
                let (call, extra_bytes) = self.original_callback(line, value, find)?;
                self.eat(",")?;
                self.expect(")")?;
                self.statement_end()?;
                out.account(self, bytes + extra_bytes)?;
                out.calls.push(call);
                return Ok(());
            }
            let (call, bytes) = if matches!(method.as_str(), "replaceInput" | "replaceOutput") {
                self.expect(",")?;
                let from = self.text_expression()?;
                self.expect(",")?;
                let to = self.text_expression()?;
                let error = |message| Error { line, message };
                if method == "replaceInput" {
                    let rule = InputReplacement::parse(&value, &from, &to).map_err(error)?;
                    let bytes = bytes + rule.from.len() + rule.to.len();
                    (Call::ReplaceInput(rule), bytes)
                } else {
                    let rule = OutputReplacement::parse(&value, &from, &to).map_err(error)?;
                    let bytes = bytes + rule.from.len() + rule.to.len();
                    (Call::ReplaceOutput(rule), bytes)
                }
            } else {
                (Call::Remove { line, value }, bytes)
            };
            self.eat(",")?;
            self.expect(")")?;
            self.statement_end()?;
            out.account(self, bytes)?;
            out.calls.push(call);
            return Ok(());
        }
        let (mut serializer, mut json) = if matches!(method.as_str(),
            "smelting" | "blasting" | "smoking" | "campfireCooking" | "stonecutting")
        {
            self.cooking(&method)?
        } else {
            let recipe = match method.as_str() {
                "custom" => self.recipe_object()?,
                "shaped" | "shapeless" => self.crafting(method == "shaped", arrays)?,
                _ => return Err(Error {
                    line, message: format!("unsupported recipe method {method}"),
                }),
            };
            self.expect(")")?;
            recipe
        };
        if !resource_id(&serializer) {
            return Err(Error {
                line: object_line,
                message: format!("invalid recipe type {serializer:?}"),
            });
        }
        if matches!(method.as_str(), "custom" | "stonecutting") && !self.remaining().trim_start().starts_with('.') {
            let end = self.pos;
            self.skip()?;
            let implicit = !self.remaining().starts_with('.');
            self.pos = end;
            if implicit {
                self.statement_end()?;
                out.account(self, serializer.len() + json.len())?;
                // Stonecutting uses the same unique result stack as shaped and shapeless.
                out.calls.push(if method == "stonecutting" {
                    Call::AutoCrafting { line, serializer, json }
                } else {
                    Call::AutoJson { line, serializer, json }
                });
                return Ok(());
            }
        }
        // Automatic custom IDs need the original Gson object before slot conversion.
        if method == "custom" {
            super::crafting::vanilla_slots(&serializer, &mut json).map_err(|msg| self.error(msg))?;
        }
        let id = if matches!(method.as_str(), "shaped" | "shapeless") {
            let Some(id) = self.crafting_chain(&method, arrays, out, &mut serializer, &mut json)? else {
                out.account(self, serializer.len() + json.len())?;
                out.calls.push(Call::AutoCrafting { line, serializer, json });
                return Ok(());
            };
            id
        } else {
            self.explicit_id(out)?
        };
        if self.binding.is_some() {
            out.account(self, id.len() + serializer.len() + json.len())?;
        }
        out.calls.push(Call::Add(Recipe { id, serializer, json, line }));
        Ok(())
    }

    fn original_callback(&mut self, line: usize, filter: mod_api::serde_json::Value, allow_rename: bool)
        -> Result<(Call, usize), Error>
    {
        let recipe = self.callback_receiver()?;
        self.expect("{")?;
        if self.ident()? != recipe {
            return Err(self.error("expected recipe callback parameter"));
        }
        self.expect(".")?;
        let method = self.ident()?;
        match method.as_str() {
            "id" if allow_rename => {
                let suffix = self.rename_id_suffix(&recipe)?;
                let len = suffix.len();
                self.statement_end()?;
                self.expect("}")?;
                Ok((Call::Rename { line, filter, suffix }, len))
            }
            "merge" => {
                let mut patches = Vec::new();
                let mut bytes = 0usize;
                loop {
                    self.expect("(")?;
                    let mut json = String::new();
                    self.literal_value(&mut json, 0, super::literal::Mode::Merge)?;
                    self.eat(",")?;
                    self.expect(")")?;
                    bytes = bytes.checked_add(json.len()).filter(|&n| n <= 16 * 1024 * 1024)
                        .ok_or_else(|| self.error("recipe expansion limit exceeded"))?;
                    let patch = mod_api::serde_json::from_str(&json)
                        .map_err(|e| self.error(format!("invalid merge patch: {e}")))?;
                    patches.push(patch);
                    let end = self.pos;
                    if !self.eat(".")? {
                        // Restore skipped comments/newlines for automatic semicolon insertion.
                        self.pos = end;
                        self.statement_end()?;
                        if self.eat("}")? { break; }
                        if self.ident()? != recipe {
                            return Err(self.error("expected recipe callback parameter"));
                        }
                        self.expect(".")?;
                    }
                    if self.ident()? != "merge" {
                        return Err(self.error("expected recipe merge"));
                    }
                }
                Ok((Call::Merge { line, filter, patches }, bytes))
            }
            _ => Err(self.error(format!("unsupported recipe callback method .{method}"))),
        }
    }

    fn rename_id_suffix(&mut self, recipe: &str) -> Result<String, Error> {
        self.expect("(")?;
        if self.ident()? != recipe {
            return Err(self.error("expected recipe callback parameter"));
        }
        self.expect(".")?;
        self.expect("getId")?;
        self.expect("(")?;
        self.expect(")")?;
        self.expect("+")?;
        self.skip()?;
        if !self.remaining().starts_with(['\'', '"']) {
            return Err(self.error("expected literal recipe ID suffix"));
        }
        let suffix = self.string()?;
        self.expect(")")?;
        Ok(suffix)
    }

    // Fixed string operands only. Numeric addition and JS coercions need
    // separate semantics. Chained split calls operate on each prior result.
    fn text_expression(&mut self) -> Result<String, Error> {
        let mut out = String::new();
        loop {
            let value = self.text_operand()?;
            let mut part = value.as_str();
            while self.eat(".")? { part = self.split_part(part)?; }
            if out.len() + part.len() > 16 * 1024 * 1024 {
                return Err(self.error("recipe text expansion limit exceeded"));
            }
            out.push_str(part);
            if !self.eat("+")? { return Ok(out); }
            if self.remaining().starts_with('+') { return Err(self.error("unexpected increment")); }
        }
    }

    // ConsoleJS.log(Object...) calls info separately for each argument.
    fn console_log(&mut self, line: usize, out: &mut Output) -> Result<(), Error> {
        if self.binding.as_ref().is_some_and(|scope| scope.contains_key("console")) {
            return Err(self.error("shadowed console in recipe statement"));
        }
        self.expect(".")?;
        if self.ident()? != "log" {
            return Err(self.error("unsupported recipe console method"));
        }
        self.expect("(")?;
        while !self.eat(")")? {
            let message = self.text_expression()?;
            out.account(self, message.len())?;
            out.calls.push(Call::Info { line, message });
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        self.statement_end()
    }

    fn explicit_id(&mut self, out: &mut Output) -> Result<String, Error> {
        self.expect(".")?;
        let method = self.ident()?;
        if method != "id" {
            return Err(self.error(format!("unsupported recipe chain .{method}; expected explicit recipe id")));
        }
        self.id_argument(out)
    }

    fn id_argument(&mut self, out: &mut Output) -> Result<String, Error> {
        let id = self.read_recipe_id(out)?;
        self.statement_end()?;
        Ok(id)
    }

    fn read_recipe_id(&mut self, _out: &mut Output) -> Result<String, Error> {
        self.expect("(")?;
        self.skip()?;
        let id_line = self.line();
        let id = self.text_expression()?;
        self.expect(")")?;
        if !resource_id(&id) {
            return Err(Error {
                line: id_line,
                message: format!("invalid recipe id {id:?}"),
            });
        }
        Ok(id)
    }

    pub(super) fn callback_receiver(&mut self) -> Result<String, Error> {
        let parenthesized = self.eat("(")?;
        let first = self.ident()?;
        let function = !parenthesized && first == "function";
        let receiver = if function {
            self.expect("(")?;
            self.ident()?
        } else {
            first
        };
        if reserved(&receiver) || self.globals.contains_key(&receiver)
            || matches!(receiver.as_str(), "let" | "Item" | "Math") {
            return Err(self.error("invalid callback parameter"));
        }
        if parenthesized || function {
            self.expect(")")?;
        }
        if !function {
            if self.skip_has_newline()? {
                return Err(self.error("line break before =>"));
            }
            self.expect("=>")?;
        }
        Ok(receiver)
    }

    // Include line terminators inside block comments, even when skip consumes them.
    pub(super) fn skip_has_newline(&mut self) -> Result<bool, Error> {
        let start = self.pos;
        self.skip()?;
        Ok(self.source[start..self.pos].contains(['\r', '\n', '\u{2028}', '\u{2029}']))
    }

    pub(super) fn statement_end(&mut self) -> Result<(), Error> {
        let newline = self.skip_has_newline()?;
        if self.eat(";")?
            || newline
            || self.remaining().is_empty()
            || self.remaining().starts_with('}')
        {
            Ok(())
        } else {
            Err(self.error("expected semicolon or line break"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "ServerEvents.recipes(($r)=>{\n$r.custom({type:'a:b'}).id('a:one')";
    const SECOND: &str = "$r.custom({type:'c:d'}).id('a:two')";

    #[test]
    fn rename_keeps_filter_line_and_following_calls() {
        let source = r#"ServerEvents.recipes($ev => {
            $ev . findRecipes( { input: 'a:b' } )
                . forEach( row2 => { row2 . id( row2.getId( ) /* suffix */ + '_x' ); } )
            $ev.remove({id:'a:old'});
        })"#;
        let calls = Cursor::new(source).calls(true).unwrap();
        let [Call::Rename { line: 2, filter, suffix }, Call::Remove { line: 4, .. }] =
            calls.as_slice() else { panic!("expected ordered rename and remove") };
        assert_eq!(filter["input"], "a:b");
        assert_eq!(suffix, "_x");
        assert_eq!(compile(source).unwrap_err().line, 2);
    }

    #[test]
    fn rename_rejects_other_receivers_and_mutations() {
        let source = r#"ServerEvents.recipes(e=>{
            e.findRecipes({input:'a:b'}).forEach((r)=>{r.id(r.getId()+"_x")});
        })"#;
        assert!(Cursor::new(source).calls(true).is_ok());
        for (from, to) in [
            ("e.findRecipes", "other.findRecipes"), ("r.id", "e.id"),
            ("r.getId", "other.getId"), ("r.id", "r.remove"),
            ("getId()", "getId(1)"), ("getId()", "id"),
            ("\"_x\"", "suffix"), ("\"_x\"", "'_x' + '_y'"),
            (")}", "); r.remove()}"), ("});", "}).remove();"),
            ("(r)=>", "(r)\n=>"), ("});", "}) e.remove({id:'a:b'});"),
        ] {
            let invalid = source.replace(from, to);
            assert!(Cursor::new(&invalid).calls(true).is_err(), "{invalid}");
        }
    }

    #[test]
    fn rename_charges_one_call_and_filter_and_suffix_bytes() {
        let src = ".findRecipes({input:'a:b'}).forEach(r=>{r.id(r.getId()+'_x')})";
        let bytes = r#"{"input":"a:b"}"#.len() + 2;
        for (expanded, used, ok) in [(4095, 0, true), (4096, 0, false), (0, 1, false)] {
            let mut out = Output {
                allow_remove: true, expanded, bytes: 16 * 1024 * 1024 - bytes + used,
                ..Output::default()
            };
            let result = Cursor::new(src).recipe_call(1, "e", &Arrays::default(), &mut out);
            assert_eq!(result.is_ok(), ok);
            assert_eq!(out.calls.len(), usize::from(ok));
        }
    }

    #[test]
    fn merge_callbacks_compile_with_originals_for_id_filter_and_preserve_order() {
        let source = r#"ServerEvents.recipes($ev => {
            $ev.forEachRecipe({ id: 'a:one' }, (r) => { r.merge({ cookingtime: 100, ok: true, nested: { k: 'v' }, arr: [1, -2, 0.5, null] }); });
            $ev.findRecipes({ id: 'a:two' }).forEach(function(row) { row.merge({ 'custom': 'x' }) });
            $ev.remove({ id: 'a:old' });
        })"#;
        let edits = compile_with_originals(source, &[], &()).unwrap();
        let [
            Edit::Merge { line: 2, filter: first_filter, patch: first_patch },
            Edit::Merge { line: 3, filter: second_filter, patch: second_patch },
            Edit::Remove { .. },
        ] = edits.as_slice() else { panic!("{edits:?}") };
        assert_eq!(first_filter["id"], "a:one");
        assert_eq!(first_patch["cookingtime"], 100);
        assert_eq!(first_patch["ok"], true);
        assert_eq!(first_patch["nested"]["k"], "v");
        assert_eq!(first_patch["arr"][0], 1);
        assert_eq!(first_patch["arr"][1], -2);
        assert_eq!(first_patch["arr"][2], 0.5);
        assert!(first_patch["arr"][3].is_null());
        assert_eq!(second_filter["id"], "a:two");
        assert_eq!(second_patch["custom"], "x");
        assert_eq!(compile(source).unwrap_err().line, 2);
    }

    #[test]
    fn merge_callbacks_reject_wrong_receiver_and_unsupported_body_without_prefix() {
        let by_pattern = "ServerEvents.recipes(e=>{e.forEachRecipe(/a:b/, r=>{r.merge({a:1})})})";
        assert!(matches!(compile_with_originals(by_pattern, &[], &()).unwrap().as_slice(), [Edit::Merge { .. }]));
        for bad in [
            "$r.forEachRecipe({input:'a:b'}, r => { r.merge({a:1}); });",
            "$r.forEachRecipe({unknown:'a:b'}, r => { r.merge({a:1}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { other.merge({a:1}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { $r.merge({a:1}); });",
            "$r.findRecipes({id:'a:one'}).forEach(r => { r2.merge({a:1}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({type:'a:b'}); });",
            "$r.findRecipes({id:'a:one'}).forEach(r => { r.merge({'type':'a:b'}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}); other.merge({b:2}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}) r.merge({b:2}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}).merge({pattern: /x/}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}).merge({b:x}).merge({b:2}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}); r.merge([1]); });",
            "$r.findRecipes({id:'a:one'}).forEach(r => { r.merge({a:1}).merge({type:'a:b'}).merge({a:2}); });",
            "$r.findRecipes({id:'a:one'}).forEach(r => { r.merge({a:1}); r.id(r.getId()+'_x'); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.remove(); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.id(r.getId()+'_x'); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:x}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1+2}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({pattern: /x/}); });",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge([1]); });",
            "$r.forEachRecipe({id:'a:one'}, r => r.merge({a:1}));",
            "$r.forEachRecipe({id:'a:one'}, r => { r.merge({a:1}).id('a:x'); });",
        ] {
            let source = format!("{FIRST};\n{bad}}});");
            assert_eq!(compile_with_originals(&source, &[], &()).unwrap_err().line, 3, "{bad}");
        }
        let source = "ServerEvents.recipes(e=>{\n e.findRecipes({id:'a:one'}).forEach(r=>{r.merge({a:1})});\n})";
        assert_eq!(compile(source).unwrap_err().line, 2);
    }

    #[test]
    fn merge_charges_one_call_and_filter_and_patch_bytes() {
        let bytes = r#"{"id":"a:b"}"#.len() + 3 * r#"{"n":1}"#.len();
        for src in [
            ".forEachRecipe({id:'a:b'},r=>{r.merge({n:1}).merge({n:2});r.merge({n:3})})",
            ".findRecipes({id:'a:b'}).forEach(r=>{r.merge({n:1});r.merge({n:2}).merge({n:3})})",
        ] {
            for (expanded, used, ok) in [(4095, 0, true), (4096, 0, false), (0, 1, false)] {
                let mut out = Output {
                    allow_remove: true, expanded, bytes: 16 * 1024 * 1024 - bytes + used,
                    ..Output::default()
                };
                let result = Cursor::new(src).recipe_call(1, "e", &Arrays::default(), &mut out);
                assert_eq!(result.is_ok(), ok, "{src}");
                assert_eq!(out.calls.len(), usize::from(ok), "{src}");
            }
        }
    }

    #[test]
    fn replace_input_preserves_edit_order_and_qualifies_ids() {
        let source = r##"ServerEvents.recipes((event) => {
            event.replaceInput({type: "minecraft:crafting_shaped"},
                "minecraft:water_bucket", "#c:buckets/water");
            event.remove({id: "example:old"});
            event.custom({type: "example:test"}).id("example:new");
            event.replaceInput({type: "crafting_shapeless"}, "stone", "#rocks",);
        });"##;
        let edits = compile_with_originals(source, &[], &()).unwrap();
        let [Edit::ReplaceInput(first), Edit::Remove { .. }, Edit::Add(_), Edit::ReplaceInput(last)] =
            edits.as_slice() else { panic!("{edits:?}") };
        assert_eq!(first, &InputReplacement {
            kind: Some("minecraft:crafting_shaped".into()), id: None,
            from: "minecraft:water_bucket".into(),
            to: "#c:buckets/water".into(),
        });
        assert_eq!(last, &InputReplacement {
            kind: Some("minecraft:crafting_shapeless".into()), id: None,
            from: "minecraft:stone".into(),
            to: "#minecraft:rocks".into(),
        });
        assert_eq!(compile(source).unwrap_err().line, 2);
    }

    #[test]
    fn replace_input_rejects_unsupported_semantics_without_returning_a_prefix() {
        for args in [
            "{}, 'stone', '#rocks'",
            "{type:'other:crafting_shaped'}, 'stone', '#rocks'",
            "{type:'crafting_shaped', mod:'a'}, 'stone', '#rocks'",
            "{type:'crafting_shaped'}, /stone/, '#rocks'",
            "{type:'crafting_shaped'}, '/stone/', '#rocks'",
            "{id:/stone/}, '#rocks', '#stones'",
            "{type:'crafting_shaped'}, dynamic(), '#rocks'",
            "{id:'stone'}, 'stone', '##dirt'",
            "{type:'crafting_shaped'}, 'stone', '#'",
            "{type:'crafting_shaped'}, 'stone', '#rocks', {exact:true}",
        ] {
            let source = format!("{FIRST};\n$r.replaceInput({args});}});");
            assert_eq!(compile_with_originals(&source, &[], &()).unwrap_err().line, 3, "{args}");
        }
    }

    #[test]
    fn replace_output_preserves_mixed_edit_order_and_guard() {
        let source = r#"ServerEvents.recipes((event) => {
            event.replaceOutput({type: "minecraft:crafting_shaped"},
                "minecraft:iron_ingot", "minecraft:gold_ingot");
            event.replaceInput({type: "minecraft:crafting_shapeless"},
                "minecraft:stick", "minecraft:blaze_rod");
            event.remove({id: "example:old"});
            event.custom({type: "example:test"}).id("example:new");
            event.replaceOutput({id: "example:target"},
                "example:old_out", "example:new_out",);
        });"#;
        let edits = compile_with_originals(source, &[], &()).unwrap();
        let [
            Edit::ReplaceOutput(first),
            Edit::ReplaceInput(input),
            Edit::Remove { .. },
            Edit::Add(_),
            Edit::ReplaceOutput(last),
        ] = edits.as_slice() else { panic!("{edits:?}") };
        assert_eq!(first, &OutputReplacement {
            kind: Some("minecraft:crafting_shaped".into()), id: None,
            from: "minecraft:iron_ingot".into(),
            to: "minecraft:gold_ingot".into(),
        });
        assert_eq!(input, &InputReplacement {
            kind: Some("minecraft:crafting_shapeless".into()), id: None,
            from: "minecraft:stick".into(),
            to: "minecraft:blaze_rod".into(),
        });
        assert_eq!(last, &OutputReplacement {
            kind: None, id: Some("example:target".into()),
            from: "example:old_out".into(),
            to: "example:new_out".into(),
        });
        assert_eq!(compile(source).unwrap_err().line, 2);
        let extra_arg = format!(
            "{FIRST};\n$r.replaceOutput({{type:'minecraft:crafting_shaped'}}, 'minecraft:iron_ingot', 'minecraft:gold_ingot', {{exact:true}});}});"
        );
        assert_eq!(compile_with_originals(&extra_arg, &[], &()).unwrap_err().line, 3);
    }

    #[test]
    fn callback_arrays_shadow_only_the_inherited_list() {
        for kind in ["var", "let", "const"] {
            let source = format!(r#"const rows = ['outer'];
                ServerEvents.recipes(e => {{
                    {kind} rows = ['first', 'second'];
                    for (let row of rows) {{ e.custom({{type:'a:b'}}).id(`a:${{row}}`) }}
                }});
                ServerEvents.recipes(e => {{
                    for (let row of rows) {{ e.custom({{type:'a:b'}}).id(`a:${{row}}`) }}
                }});"#);
            let recipes = compile(&source).unwrap();
            assert_eq!(recipes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                ["a:first", "a:second", "a:outer"]);
            for second in ["var", "let", "const"] {
                let duplicate = source.replacen("for (let", &format!("{second} rows = ['again']; for (let"), 1);
                assert_eq!(compile(&duplicate).unwrap_err().line, 4);
            }
        }
    }

    #[test]
    fn expands_in_array_then_statement_order_at_original_lines() {
        let source = r#"ServerEvents.recipes((event) => {
            var colors = ['white', 'light_gray',]
            for (let color of colors) {
                event.shaped(Item.of(`chisel:glassdyed_${color}/bubble`, 8),
                    ['GGG','GGG','GGD'], {G:`minecraft:${color}_stained_glass`, D:`#c:dyes/${color}`})
                    .id(`ftb:chisel_modern/${color}_bubble_glass`);
                event.custom({type:'a:b'}).id(`a:${color}`)
            }
            event.custom({type:'a:b'}).id('a:end')
        });"#;
        let recipes = compile(source).unwrap();
        let rows: Vec<_> = recipes.iter().map(|r| (r.id.as_str(), r.line)).collect();
        assert_eq!(rows, [
            ("ftb:chisel_modern/white_bubble_glass", 4),
            ("a:white", 7),
            ("ftb:chisel_modern/light_gray_bubble_glass", 4),
            ("a:light_gray", 7),
            ("a:end", 9),
        ]);
        assert!(recipes[2].json.contains("#c:dyes/light_gray"));
    }

    #[test]
    fn invalid_id_in_later_iteration_restores_binding_and_rejects_file() {
        let mut cursor = Cursor::new(r#"ServerEvents.recipes(e=>{
            const ids = ['red','RED'];
            for (let id of ids) {
                e.custom({type:'a:b'}).id(`a:${id}`);
            }
        })"#);
        let error = cursor.events().unwrap_err();
        assert_eq!(error.line, 4);
        assert!(error.message.contains("ids[1]"));
        assert!(cursor.binding.is_none());
    }

    #[test]
    fn row_fields_are_passed_in_order_and_caller_scope_is_restored() {
        let src = r#"ServerEvents.recipes(e=>{
            function add(id,n) { e.custom({type:"a:b",count:n}).id(id) }
            const rows=[{id:"a:x",n:2},{id:"a:y",n:4}]
            rows.forEach(row=>{
                add(row.id,row.n)
                e.custom({type:"a:c",value:row.n}).id(`a:copy_${row.n}`)
            })
        })"#;
        let rows = compile(src).unwrap();
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                   ["a:x", "a:copy_2", "a:y", "a:copy_4"]);
        for (from, to) in [
            ("n:4", "other:4"), ("a:y", "a:X"), ("row.n)", "row.n())"),
            ("row.id,row.n", "row.id"), ("row.id", "row[key]"),
            ("row.id", "row.constructor"), ("add(row.id,row.n)", "add(row.id,row.n); const add=1"),
        ] {
            assert!(compile(&src.replace(from, to)).is_err(), "{to}");
        }
    }

    #[test]
    fn row_fields_select_only_the_first_matching_helper() {
        let src = r#"ServerEvents.recipes(e=>{
            function add(id) { e.custom({type:'a:b'}).id(id); }
            const rows = [{}, {x:'a'}, {x:'a',y:'b'}];
            rows.forEach(r=>{
                if (r.x && r.y) { add('a:three'); }
                else if (r.x) { add('a:two'); }
                else { add('a:one'); }
            });
        })"#;
        let rows = compile(src).unwrap();
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["a:one", "a:two", "a:three"]);
    }

    #[test]
    fn row_conditions_short_circuit_member_access() {
        let src = r#"ServerEvents.recipes(e=>{
            const rows = [{x:''}];
            rows.forEach(r=>{
                if (r.x && r.constructor) { bad(); }
                else if (r.y) { bad(); }
                else { e.custom({type:'a:b'}).id('a:ok'); }
            });
        })"#;
        for value in ["''", "0", "null", "false"] {
            assert_eq!(compile(&src.replace("''", value)).unwrap()[0].id, "a:ok");
        }
        assert!(compile(&src.replace("''", "'yes'")).is_err());
        let taken = src.replace("r.x && r.constructor", "r.x && r.x")
            .replace("''", "'yes'").replace("r.y", "r.constructor")
            .replacen("bad()", "e.custom({type:'a:b'}).id('a:first')", 1);
        assert_eq!(compile(&taken).unwrap()[0].id, "a:first");
    }

    #[test]
    fn fixed_string_comparison_checks_both_branches_without_coercion() {
        let src = r#"ServerEvents.recipes(e=>{
            const rows=[{x:'a'},{x:'b'}]
            rows.forEach(r=>{
                if(r.x == 'a'){e.custom({type:'a:b'}).id('a:first')}
                else {e.custom({type:'a:b'}).id('a:second')}
            })
        })"#;
        for op in ["==", "==="] {
            let rows = compile(&src.replace("==", op)).unwrap();
            assert_eq!((&*rows[0].id, &*rows[1].id), ("a:first", "a:second"));
        }
        assert!(compile(&src.replace("x:'b'", "x:1")).is_err());
        assert!(compile(&src.replace("== 'a'", "== dynamic()")).is_err());
        assert!(compile(&src.replace(",{x:'b'}", "").replace("'a:second'", "dynamic()")).is_err());
    }

    #[test]
    fn integer_ranges_use_scoped_counters_and_charge_each_visit() {
        let script = |header: &str| format!(
            "ServerEvents.recipes(e=>{{ for ({header}) {{ e.custom({{type:'a:b',n:k}}); }} }})"
        );
        for header in ["let k=-1; k<=1; k++", "let k=-1; k<2; k++"] {
            let source = script(header);
            let mut c = Cursor::new(&source);
            let calls = c.calls(true).unwrap();
            assert!(c.binding.is_none());
            assert_eq!(calls.len(), 3);
            for (call, n) in calls.iter().zip(-1..=1) {
                let Call::AutoJson { json, .. } = call else { panic!("expected custom recipe") };
                assert_eq!(json, &format!(r#"{{"type":"a:b","n":{n}}}"#));
            }
        }
        for header in [
            "var k=1; k<=9; k++", "let k=1; j<=9; k++", "let k=1; k<=9; j++",
            "let k=1; k<=9; k--", "let k=1; k<=9; k\n++", "let k=1; k<=9; k+=2",
            "let k=1; k<=9.5; k++", "let k=1; k<=external(); k++",
            "let k=1; k<=9007199254740992; k++",
        ] {
            assert!(Cursor::new(&script(header)).calls(true).is_err(), "{header}");
        }
        let source = script("let k=1; k<=4097; k++");
        let err = Cursor::new(&source).calls(true).err().unwrap();
        assert!(err.message.contains("indexed recipe row limit"));
    }

    #[test]
    fn conditional_push_keeps_row_scope_and_custom_member_order() {
        let source = r#"ServerEvents.recipes(e=>{
            const rows = [{ids:['a','b'],n:2},{ids:'c',n:0,flag:false},
                {ids:'d',n:null,flag:''},{ids:[],n:7},{ids:'e',flag:true}];
            rows.forEach(row=>{
                const parts = [];
                if (row.n)
                    parts.push({type:'x:n',amount:row.n});
                if (row.flag) parts.push({type:'x:f',amount:row.flag});
                const ids = Array.isArray(row.ids) ? row.ids : [row.ids];
                ids.forEach(id=>{
                    if (parts.length > 0) {
                        e.custom({type:'x:t',input:{item:id},parts:parts});
                    }
                });
            });
        })"#;
        let bodies: Vec<_> = Cursor::new(source).calls(true).unwrap().into_iter().map(|call| {
            let Call::AutoJson { json, .. } = call else { panic!("expected custom body") };
            json
        }).collect();
        assert_eq!(bodies, [
            r#"{"type":"x:t","input":{"item":"a"},"parts":[{"type":"x:n","amount":2}]}"#,
            r#"{"type":"x:t","input":{"item":"b"},"parts":[{"type":"x:n","amount":2}]}"#,
            r#"{"type":"x:t","input":{"item":"e"},"parts":[{"type":"x:f","amount":true}]}"#,
        ]);
        for invalid in [
            source.replace("parts.push", "rows.push"),
            source.replace("amount:row.n", "amount:row.missing"),
            source.replace("rows.forEach(row=>", "rows.forEach(Array=>").replace("row.", "Array."),
        ] {
            assert!(Cursor::new(&invalid).calls(true).is_err());
        }
    }

    #[test]
    fn empty_global_for_each_requires_a_resolved_startup_list() {
        let startup = r#"global.rows = [];
            if (Platform.isLoaded("industrialforegoing")) { global.rows.push(["gold"]); }"#;
        let source = r#"ServerEvents.recipes(e=>{
            global.rows.forEach(entry=>{
                const material = entry[0];
                e.custom({type:"a:t"}).id(`a:${material}`);
            });
            e.custom({type:"a:t"}).id("a:after");
        })"#;
        let run = |script: &str, init: &str, loaded: HashSet<String>| {
            let mut globals = Globals::default();
            globals.load_lists(init, &loaded)?;
            let mut cursor = Cursor::new(script);
            cursor.globals = globals.0;
            cursor.events()
        };
        let rows = run(source, startup, HashSet::new()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "a:after");
        let rows = run(source, startup, HashSet::from(["industrialforegoing".into()])).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "a:gold");
        assert_eq!(rows[1].id, "a:after");
        let missing = run(source, "", HashSet::new()).unwrap_err();
        assert!(missing.message.contains("unresolved global rows"));
        for bad in [
            source.replace("global.rows", "global.absent"),
            source.replace("entry=>", "e=>"),
            source.replace("});", "};"),
            source.replace("e.custom({type:\"a:t\"}).id(\"a:after\");", "const global = 'shadow';"),
            source.replace("\"a:after\"", "entry[0]"),
        ] {
            assert!(run(&bad, startup, HashSet::new()).is_err(), "{bad}");
        }
        assert!(run(source, "global.rows = false;", HashSet::new()).is_err());
        assert!(run(&format!("const rows = []; {source}"), "", HashSet::new()).is_err());
    }

    #[test]
    fn nested_member_rows_preserve_outer_constants_and_reject_dynamic_values() {
        let source = r#"
            const Names = Object.freeze({first: "a:one", second: "a:two"})
            const Data = {groups:[
                {name:Names.first, rows:[{ticks:3, loot:[{chance:1.3}]}]},
                {name:Names.second, rows:[{ticks:11, loot:[{chance:0.25}]}]}
            ]}
            ServerEvents.recipes(e=>{
                Data.groups.forEach(group=>{
                    const label = group.name
                    group.rows.forEach(row=>{
                        const ticks = row.ticks
                        const n = Math.max(1, Math.floor(ticks / 4))
                        const loot = row.loot
                        const key = `${label}` + "/" + `${n}`
                        e.custom({type:"a:t", count:n, loot:loot}).id(key)
                    })
                })
            })
        "#;
        let rows = compile(source).unwrap();
        assert_eq!([rows[0].id.as_str(), rows[1].id.as_str()], ["a:one/1", "a:two/2"]);
        assert_eq!(rows[0].json, r#"{"type":"a:t","count":1,"loot":[{"chance":1.3}]}"#);
        assert_eq!(rows[1].json, r#"{"type":"a:t","count":2,"loot":[{"chance":0.25}]}"#);
        for (from, to) in [
            ("Object.freeze", "Object.assign"),
            ("Names.first", "Names[dynamic]"),
            ("group.rows", "group.missing"),
            ("row=>", "group=>"),
            ("row.ticks", "row.ticks()"),
            ("Math.max", "Math.min"),
            ("ticks / 4", "ticks / 0"),
            ("+ `${n}`", "+ n"),
            ("const loot", "row.loot.push('x'); const loot"),
        ] {
            assert!(source.contains(from), "{from}");
            assert!(compile(&source.replace(from, to)).is_err(), "{to}");
        }
    }

    #[test]
    fn rejects_dynamic_nested_or_conflicting_bindings() {
        for bad in [
            "var xs = []",
            "var xs = [value]",
            "const e = ['x']",
            "let Item = ['x']",
            "let xs = ['x']; var xs = ['y']",
            "for (let x of missing) { e.custom({type:'a:b'}).id('a:b') }",
            "let xs = ['x']; for (let xs of xs) { e.custom({type:'a:b'}).id('a:b') }",
            "let xs = ['x']; for (let x of xs) { for (let y of xs) {} }",
            "let xs = ['x']; for (let x of xs) { e.custom({type:'a:b'}).id('a:b') }
                e.custom({type:'a:b'}).id(`a:${x}`)",
        ] {
            let source = format!("{FIRST}}}); ServerEvents.recipes(e=>{{{bad}}});");
            assert!(compile(&source).is_err(), "{bad}");
        }
    }

    #[test]
    fn equivalent_callback_forms() {
        let source = format!("{FIRST}}});");
        let expected = compile(&source).unwrap();
        for header in ["$r =>", "function ($r)"] {
            assert_eq!(compile(&source.replace("($r)=>", header)).unwrap(), expected);
        }
    }

    #[test]
    fn rejects_line_break_before_bare_arrow_after_valid_registration() {
        let source = format!("{FIRST}}});\nServerEvents.recipes(e/*\n*/=>{{}});");
        assert_eq!(compile(&source).unwrap_err().line, 4);
    }

    #[test]
    fn preserves_order_and_statement_lines() {
        let source = format!(
            "{FIRST}/*\n*/{SECOND}}})\nServerEvents.recipes((x)=>{{x\n.custom({{type:'a:b'}}).id('a:3')}})"
        );
        let result = compile(&source).unwrap();
        let rows: Vec<_> = result.iter().map(|r| (r.id.as_str(), r.line)).collect();
        assert_eq!(rows, [("a:one", 2), ("a:two", 3), ("a:3", 4)]);
        assert_eq!(result[1].serializer, "c:d");
    }

    #[test]
    fn checks_statement_and_arrow_boundaries() {
        for sep in [";", "\r", "\n", "\u{2028}", "\u{2029}", "// text\n"] {
            assert!(compile(&format!("{FIRST}{sep}{SECOND}}});")).is_ok());
        }
        assert_eq!(compile(&format!("{FIRST}/* */{SECOND}}})")).unwrap_err().line, 2);
        assert!(compile("ServerEvents.recipes((e)/*\n*/=>{})").is_err());
        assert!(compile("ServerEvents.recipes((e)=>{}) ServerEvents.recipes((f)=>{})").is_err());
    }

    #[test]
    fn rejects_entire_file_on_unsupported_edits_or_invalid_ids() {
        for bad in [
            "other.custom({type:'a:b'}).id('a:x')",
            "if (true) {}",
            "for (;;) {}",
            "$r.remove({})",
            "$r.custom({type:'bad'}).id('a:x')",
            "$r.custom({type:'a:b'}).id('a:X')",
        ] {
            let source = format!("{FIRST}}});\nServerEvents.recipes(($r)=>{{{bad}}});");
            assert_eq!(compile(&source).unwrap_err().line, 3, "{bad}");
        }
        assert!(compile(&format!("{FIRST}\n.remove()}})")).is_err());
        assert!(compile(&format!("edit();{FIRST}}})")).is_err());
        assert!(compile(&format!("{FIRST}}});edit()")).is_err());
    }
}
