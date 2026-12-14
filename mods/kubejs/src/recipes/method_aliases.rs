//! RecipeTypeFunction.call uses the event and serializer captured at lookup,
//! independently of the JavaScript call receiver. Keep namespace aliases as
//! namespaces and store function references as qualified schema identifiers.
use super::{Arrays, Cursor, Error, Output, arrays::Element, helpers};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Captures {
    pub(super) helpers: HashMap<String, (usize, usize)>,
    pub(super) names: HashSet<String>,
}

// RecipesKubeEvent exposes these as RecipeTypeFunction fields. Methods such
// as remove/custom are receiver-dependent Java methods, not those fields.
const FUNCTIONS: &[(&str, &str)] = &[
    ("shaped", "kubejs:shaped"), ("shapeless", "kubejs:shapeless"),
    ("stonecutting", "minecraft:stonecutting"), ("smelting", "minecraft:smelting"),
    ("smoking", "minecraft:smoking"), ("blasting", "minecraft:blasting"),
    ("campfireCooking", "minecraft:campfire_cooking"),
    ("smithing", "minecraft:smithing_transform"), ("smithingTrim", "minecraft:smithing_trim"),
];

impl Cursor<'_> {
    pub(super) fn method_reference(&mut self, receiver: &str) -> Result<Option<String>, Error> {
        let start = self.pos;
        let Ok(root) = self.ident() else { self.pos = start; return Ok(None); };
        if root == receiver && !self.aliases.contains_key(&root) {
            self.expect(".")?;
            let field = self.ident()?;
            if field != "recipes" {
                return FUNCTIONS.iter().find(|(name, _)| *name == field)
                    .map(|(_, id)| Some((*id).to_owned()))
                    .ok_or_else(|| self.error(format!("unsupported recipe function reference {field}")));
            }
            self.expect(".")?;
            let namespace = self.ident()?;
            if self.eat(".")? {
                let method = self.ident()?;
                return self.schema_name(Some(namespace), method).map(Some);
            }
        } else if let Some(target) = self.aliases.get(&root).cloned() {
            let end = self.pos;
            if !target.contains(':') && self.eat(".")? {
                let method = self.ident()?;
                return self.schema_name(Some(target), method).map(Some);
            }
            self.pos = end;
            return Ok(Some(target));
        }
        self.pos = start;
        Ok(None)
    }

    pub(super) fn local_method_reference(&mut self, receiver: &str, arrays: &Arrays,
        functions: &helpers::Functions) -> Result<bool, Error>
    {
        let start = self.pos;
        let Ok(name) = self.ident() else { self.pos = start; return Ok(false); };
        if self.eat("=")? && let Some(target) = self.method_reference(receiver)? {
            let end = self.pos;
            self.pos = start;
            self.local_name(receiver, arrays)?;
            if functions.contains_key(&name) || self.binding.as_ref().is_some_and(|b| b.contains_key(&name)) {
                return Err(self.error("conflicting local recipe reference"));
            }
            self.pos = end;
            self.statement_end()?;
            self.aliases.insert(name, target);
            return Ok(true);
        }
        self.pos = start;
        Ok(false)
    }

    pub(super) fn recipe_target(&mut self, target: &str) -> Result<(String, Option<String>), Error> {
        let alias = self.aliases.get(target).cloned();
        if let Some(id) = alias.as_ref().filter(|id| id.contains(':')) {
            if let Some((name, _)) = FUNCTIONS.iter().find(|(_, key)| key == id)
                && !matches!(*name, "smithing" | "smithingTrim")
            {
                return Ok(((*name).into(), None));
            }
            return Ok((String::new(), alias));
        }
        self.expect(".")?;
        let method = self.ident()?;
        if alias.is_some() || method == "recipes" {
            return Ok((String::new(), Some(self.schema_name(alias, method)?)));
        }
        Ok((method, None))
    }

    pub(super) fn invoke_local(&mut self, name: &str, helper: &mut helpers::Helper,
        receiver: &str, arrays: &Arrays, out: &mut Output, row: Option<&Element>) -> Result<(), Error>
    {
        let caller = self.line();
        let start = self.pos;
        if !out.captures.names.contains(name) && self.aliases.is_empty() && !self.binding.as_ref().is_some_and(|b|
            b.keys().any(|key| out.captures.names.contains(key))) {
            if let Some(value) = row {
                return helper.invoke(self, receiver, arrays, vec![value.clone()], out);
            }
            let bytes = self.copied_bytes;
            if let Ok(args) = self.helper_arguments() {
                return helper.invoke(self, receiver, arrays, args, out);
            }
            self.copied_bytes = bytes;
            self.pos = start;
        }
        let &(params, end) = out.captures.helpers.get(name)
            .ok_or_else(|| self.error("missing local recipe function"))?;
        self.pos = params;
        self.expect("(")?;
        let mut names = Vec::new();
        while !self.eat(")")? {
            names.push(self.ident()?);
            if !self.eat(",")? { self.expect(")")?; break; }
        }
        self.expect("{")?;
        let body = self.pos;
        self.pos = start;
        let mut scope = HashMap::new();
        let mut aliases = self.aliases.clone();
        aliases.retain(|key, _| out.captures.names.contains(key));
        if row.is_some() {
            if names.len() != 1 { return Err(self.error("expected unary forEach helper")); }
        } else {
            self.expect("(")?;
        }
        for (i, param) in names.iter().enumerate() {
            if i > 0 { self.expect(",")?; }
            aliases.remove(param);
            if let Some(value) = row {
                scope.insert(param.clone(), value.clone());
            } else if let Some(target) = self.method_reference(receiver)? {
                aliases.insert(param.clone(), target);
            } else {
                let value = if let Some(stack) = self.stack_expression()? { Element::ItemStack(stack) }
                    else { self.static_element(false, 0)? };
                scope.insert(param.clone(), value);
            }
        }
        if row.is_none() {
            if !names.is_empty() { self.eat(",")?; }
            self.expect(")")?;
        }
        // Only the defining callback's bindings are free variables. A row
        // at the call site is visible solely through explicit arguments.
        for key in &out.captures.names {
            if !scope.contains_key(key) && !aliases.contains_key(key)
                && self.binding.as_ref().is_some_and(|values| values.contains_key(key))
            {
                let value = self.copy_member(key, 0)?;
                scope.insert(key.clone(), value);
            }
        }
        let resume = self.pos;
        let previous = self.binding.replace(scope);
        let previous_aliases = std::mem::replace(&mut self.aliases, aliases);
        self.pos = body;
        let result = self.loop_body(receiver, arrays, &mut helpers::Functions::new(), out);
        let complete = self.pos == end;
        self.binding = previous;
        self.aliases = previous_aliases;
        self.pos = resume;
        helper.used = true;
        result.map_err(|mut e| {
            e.message = format!("{name} called at line {caller}: {}", e.message);
            e
        })?;
        if !complete { return Err(self.error("incomplete local recipe function")); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::recipes::{compile, Edit, ServerRecipeIds};
    use mod_api::serde_json::{self, Value, json};

    #[test]
    fn captured_and_passed_builders_keep_arguments_chains_and_row_scope() {
        let rows = compile(r#"ServerEvents.recipes(e => {
            const cut = e.stonecutting;
            const input = 't:base';
            var make = function(output) {
                cut(output, input).id(output);
            };
            function heat(fn, output, ingredient) {
                const emit = fn;
                emit(Item.of(output, 2), ingredient).xp(0.5).cookingTime(40).id(output);
            }
            const outputs = ['t:first','t:second'];
            outputs.forEach(make);
            outputs.forEach(output => {
                const fire = e.blasting;
                heat(fire, `${output}_hot`, output);
            });
        })"#).unwrap();
        assert_eq!(rows.len(), 4);
        for (i, id) in ["t:first","t:second"].iter().enumerate() {
            assert_eq!(&rows[i].id, id);
            assert_eq!(rows[i].serializer, "minecraft:stonecutting");
            let base: Value = serde_json::from_str(&rows[i].json).unwrap();
            assert_eq!(base["ingredient"], "t:base");
            let hot: Value = serde_json::from_str(&rows[i+2].json).unwrap();
            assert_eq!(hot, json!({"type":"minecraft:blasting","ingredient":id,
                "result":{"id":format!("{id}_hot"),"count":2},"experience":0.5,"cookingtime":40}));
        }
    }

    #[test]
    fn references_use_the_same_crafting_chain_and_id_scope() {
        let rows = compile(r#"ServerEvents.recipes(e => {
            const make = e.shapeless;
            const copy = make;
            copy('t:out', ['t:tool']).damageIngredient('t:tool').id('t:crafted')
        })"#).unwrap();
        assert_eq!(rows[0].serializer,"kubejs:shapeless");
        assert!(rows[0].json.contains("kubejs:damage"));
        let repeated = compile("ServerEvents.recipes(e=>{const f=e.stonecutting; f('t:a','t:b').id('t:r'); e.stonecutting('t:b','t:c').id('t:r')})").unwrap();
        assert_eq!(repeated.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["t:r", "t:r"]);
        for bad in [
            "const f=e.remove; f({id:'t:a'})",
            "const f=e.stonecutting; f('t:a','t:b').unknown(1).id('t:r')",
            "const f=e.stonecutting; f=e.smelting",
            "const f=e.stonecutting; const f=e.shaped",
            "const xs=['t:b']; xs.forEach(x=>{const f=e.stonecutting; f(x,x).id(x)}); f('t:a','t:b').id('t:r')",
            "const f=e.stonecutting; function g(y){f(y,x).id(y)} const xs=['t:x']; xs.forEach(x=>{g(x)})",
            "const f=e.stonecutting; }); ServerEvents.recipes(e=>{f('t:a','t:b').id('t:r')",
        ] {
            assert!(compile(&format!("ServerEvents.recipes(e=>{{{bad}}})")).is_err(), "{bad}");
        }
    }

    #[test]
    fn namespace_and_schema_references_forward_ordered_steps() {
        use super::super::{Call, Cursor};
        let calls = Cursor::new(r#"ServerEvents.recipes(e => {
            const ns = e.recipes.example;
            const first = ns.process;
            const second = e.recipes.example.process;
            first('t:in', 3).time(40).chance(0.5).id('t:one');
            second('t:in', 3).time(40).chance(0.5).id('t:two');
        })"#).calls(false).unwrap();
        assert_eq!(calls.len(), 2);
        for (call, id) in calls.iter().zip(["t:one", "t:two"]) {
            let Call::Schema(call) = call else { panic!("expected a schema invocation") };
            assert_eq!(call.schema, "example:process");
            assert_eq!(call.args, vec![json!("t:in"),json!(3)]);
            assert_eq!(call.id.as_deref(), Some(id));
            assert_eq!(call.steps.len(), 2);
            assert_eq!(call.steps[0].method, "time");
            assert_eq!(call.steps[0].args, vec![json!(40)]);
            assert_eq!(call.steps[1].method, "chance");
            assert_eq!(call.steps[1].args, vec![json!(0.5)]);
        }
    }

    #[test]
    fn local_method_alias_expires_when_function_returns() {
        let source = r#"ServerEvents.recipes(e => {
            const make = function(id) {
                const run = e.stonecutting;
                run(id, 't:input').id(id);
            };
            make('t:first');
            make('t:second');
        })"#;
        assert_eq!(compile(source).unwrap().len(), 2);
        assert!(compile(&source.replace("make('t:second')", "run('t:second','t:input').id('t:second')")).is_err());
    }

    #[test]
    fn shared_function_receives_explicit_references_only() {
        let mut ids = ServerRecipeIds::delegated_only();
        let js = r#"function emit(event, fn, id) { fn(id, 't:input').id(id); }
            function useBuilder(fn, id) { fn(id, 't:input').id(id); }
            ServerEvents.recipes(e => {
                const cut = e.stonecutting;
                emit(e, cut, 't:first');
                useBuilder(e.smelting, 't:second');
            });"#;
        let script = ids.load_script(js.into()).unwrap();
        let active = crate::recipe_providers::Active::default();
        let table = active.table(None).unwrap();
        let edits = ids.compile_loaded(&script, &[], &(), &table, |_,_| Ok(()),
            |line| Ok(("test.js".into(),line as i32))).unwrap();
        let [Edit::Add(first), Edit::Add(second)] = edits.as_slice() else { panic!("{edits:?}") };
        assert_eq!(first.serializer,"minecraft:stonecutting");
        assert_eq!(second.serializer,"minecraft:smelting");
    }
}
