use super::{Cursor, Edit, Error, Recipe, event::{Arrays, resource_id}, filter, literal::Mode, remove};
use mod_api::serde_json::{self, Map, Value};

/// Named, unconverted input. Component conversion, schema defaults and the
/// serializer belong to the provider. An object fallback uses deserialize.
pub struct SchemaCall {
    pub schema: String,
    pub id: String,
    pub line: usize,
    pub fields: Map<String, Value>,
    pub deserialize: bool,
}

/// Ordered calls after a schema constructor, excluding any explicit ID.
/// Only the owning mod can interpret method names or supply defaults.
#[derive(Debug, PartialEq)]
pub struct BuilderStep {
    pub method: String,
    pub args: Vec<Value>,
    pub line: usize,
}

/// Implementations must be side-effect free. A later call may reject the file.
pub trait SchemaProvider {
    /// JavaScript-visible callable on this builder in the active mod set.
    /// None means unknown, never permission to take a missing-method fallback.
    fn builder_method(&self, _schema: &str, _method: &str) -> Option<bool> { None }
    /// Return the ordered keys for this arity. An unknown schema is an error.
    /// None means a registered schema without a constructor for this arity.
    fn constructor(&self, schema: &str, arity: usize) -> Result<Option<&[&str]>, String>;
    /// Return the validated recipe body including the resolved serializer in type.
    fn encode(&self, call: &SchemaCall) -> Result<Value, String>;
    fn encode_chain(&self, call: &SchemaCall, steps: &[BuilderStep]) -> Result<Value, String> {
        if let Some(step) = steps.first() {
            return Err(format!("unsupported recipe chain .{} at line {}", step.method, step.line));
        }
        self.encode(call)
    }
    /// Override getOrCreateId for an encoded call without .id(). Return a
    /// complete resource location, or None without consuming counters to
    /// delegate to the ordinary KubeJS schema/hash path. No external mutation.
    fn direct_id(&self, _call: &SchemaCall, _steps: &[BuilderStep], _body: &Value,
                 _counters: &mut super::ProviderIdCounters) -> Result<Option<String>, String> {
        Ok(None)
    }
    /// Only for calls without .id(). In that case SchemaCall.id is empty
    /// during encoding and here. Resolve the serialization schema, including
    /// defaults and component-specific buildUniqueId. Never guess from fields.
    /// event.custom passes deserialize=true, the original body (including type)
    /// and no steps. For an unchanged custom body, json_keys=None retains its
    /// original member order. Constructors must supply the serialized key order.
    fn create_id(&self, _call: &SchemaCall, _steps: &[BuilderStep], _body: &Value,
                 _ignore_custom: bool) -> Result<super::CreateId, String> {
        Err("missing serialization schema for automatic recipe id".into())
    }
    /// Only opt in after checking the original serializer uses
    /// UnknownRecipeSchema (no constructor, unique fields or JSON rewrites).
    fn raw_json_id(&self, _serializer: &str) -> bool { false }

    /// Visit only INPUT components or the original recipe's getIngredients.
    /// The caller supplies Ingredient matching bound to the current tag overlay.
    fn matches_input(&self, recipe: &Value, _matches: &dyn Fn(&Value) -> Result<bool, String>)
        -> Result<bool, String> {
        Err(format!("unbound input components for {}", recipe["type"]))
    }

    /// Visit replaceable item INPUT ingredients in schema order. The callback
    /// sees an unsized ingredient and writes a string ID or #tag on change.
    /// Providers retain counts and encode changed values in their own codec.
    fn visit_item_inputs(&self, recipe: &mut Value,
        _visit: &mut dyn FnMut(&mut Value) -> Result<(), String>) -> Result<(), String> {
        Err(format!("unsupported replaceInput for {}", recipe["type"]))
    }

    /// KubeRecipe.hasOutput delegates to each OUTPUT component's matches().
    /// A named JSON field is insufficient evidence of that role.
    fn matches_output(&self, recipe: &Value, _items: &std::collections::HashSet<String>) -> Result<bool, String> {
        Err(format!("unbound output components for {}", recipe["type"]))
    }

    /// Look up an item tag by qualified ID without '#'. Members are in registry
    /// order for the current overlay. Missing tags are empty, unavailable lookup
    /// is an error. Tag-dependent originals must reach the overlay as pack rows.
    fn matches_output_with_tags(&self, recipe: &Value, items: &std::collections::HashSet<String>,
        _tags: &dyn Fn(&str) -> Result<Vec<String>, String>) -> Result<bool, String> {
        self.matches_output(recipe, items)
    }

    /// Visit mutable ItemStack OUTPUT components in schema order.
    fn visit_item_outputs(&self, recipe: &mut Value,
        _visit: &mut dyn FnMut(&mut Value) -> Result<(), String>) -> Result<(), String> {
        Err(format!("unsupported replaceOutput for {}", recipe["type"]))
    }
    /// Offline callers supply the complete original table. A live adapter
    /// with narrower authority must reject filters outside that table.
    fn check_removal(&self, _filter: &Value) -> Result<(), String> { Ok(()) }
}

pub fn compile_with_schemas(
    source: &str,
    originals: &[filter::Candidate<'_>],
    filters: &impl filter::Provider,
    schemas: &dyn SchemaProvider,
) -> Result<Vec<Edit>, Error> {
    compile_with_console(source, originals, filters, schemas, |line, _| Err(Error::missing_console(line)))
}

impl Error {
    pub(super) fn missing_console(line: usize) -> Self {
        Self { line, message: "console.log requires a KubeJS server console".into() }
    }
}

/// After parsing the entire file, deliver INFO messages in call order during
/// resolution. A later schema failure does not undo an earlier console call.
pub fn compile_with_console(
    source: &str,
    originals: &[filter::Candidate<'_>],
    filters: &impl filter::Provider,
    schemas: &dyn SchemaProvider,
    info: impl FnMut(usize, &str) -> Result<(), Error>,
) -> Result<Vec<Edit>, Error> {
    remove::resolve(&mut Cursor::new(source), originals, filters, Some(schemas), info, None)
}

pub(super) struct Invocation {
    pub schema: String,
    pub args: Vec<Value>,
    pub steps: Vec<BuilderStep>,
    pub id: Option<String>,
    pub line: usize,
}

impl Invocation {
    pub fn no_provider(&self) -> Error {
        Error { line: self.line, message: format!("missing recipe schema provider for {}", self.schema) }
    }

    pub fn resolve(self, provider: &dyn SchemaProvider, ids: Option<&mut super::ids::Allocation<'_>>) -> Result<Edit, Error> {
        let Self { schema, mut args, steps, id, line } = self;
        let error = |message: String| Error { line, message: format!("{schema}: {message}") };
        let arity = args.len();
        let keys = provider.constructor(&schema, arity).map_err(&error)?;
        let fields = if let Some(keys) = keys {
            if keys.len() != arity {
                return Err(error(format!("expected {} arguments, got {arity}", keys.len())));
            }
            let mut fields = Map::new();
            for (key, value) in keys.iter().zip(args) {
                if key.is_empty() || fields.insert((*key).to_owned(), value).is_some() {
                    return Err(error(format!("invalid constructor field {key:?}")));
                }
            }
            fields
        } else {
            // RecipeTypeFunction.createRecipe tries a single map only after arity lookup.
            match (arity, args.pop()) {
                (1, Some(Value::Object(fields))) => fields,
                _ => return Err(error(format!("no constructor with {arity} arguments"))),
            }
        };
        if id.is_none() && ids.is_none() {
            return Err(error("automatic recipe id requires server reload state".into()));
        }
        let call = SchemaCall { schema, id: id.unwrap_or_default(), line, fields, deserialize: keys.is_none() };
        let body = provider.encode_chain(&call, &steps)
            .map_err(|e| Error { line, message: format!("{}: {e}", call.schema) })?;
        let serializer = body.get("type").and_then(Value::as_str)
            .filter(|s| resource_id(s))
            .ok_or_else(|| Error { line, message: format!("{}: invalid serializer", call.schema) })?;
        if call.id.is_empty() {
            ids.expect("checked server state").allocate(provider, &call, &steps, &body)
                .map_err(|e| Error { line, message: format!("{}: {e}", call.schema) })
        } else {
            Ok(Edit::Add(Recipe { id: call.id, line, serializer: serializer.into(), json: body.to_string() }))
        }
    }
}

impl Cursor<'_> {
    pub(super) fn namespace_alias(&mut self, receiver: &str, name: String) -> Result<(), Error> {
        if self.ident()? != receiver {
            return Err(self.error(format!("expected {receiver}.recipes namespace")));
        }
        self.expect(".")?;
        if self.ident()? != "recipes" {
            return Err(self.error("expected recipes namespace"));
        }
        self.expect(".")?;
        let namespace = self.ident()?;
        if !resource_id(&format!("{namespace}:x")) {
            return Err(self.error(format!("invalid recipe namespace {namespace}")));
        }
        self.aliases.insert(name, namespace);
        Ok(())
    }

    pub(super) fn schema_name(
        &mut self, namespace: Option<String>, method: String,
    ) -> Result<String, Error> {
        let (namespace, function) = match namespace {
            Some(namespace) => (namespace, method),
            None => {
                self.expect(".")?;
                let namespace = self.ident()?;
                self.expect(".")?;
                (namespace, self.ident()?)
            }
        };
        let schema = format!("{namespace}:{function}");
        if !resource_id(&schema) {
            return Err(self.error(format!("invalid recipe schema {schema}")));
        }
        Ok(schema)
    }

    pub(super) fn schema_args(
        &mut self, method: &str, arrays: &Arrays,
    ) -> Result<(Vec<Value>, usize), Error> {
        self.expect("(")?;
        let mut args = Vec::new();
        let mut bytes = 0;
        while !self.eat(")")? {
            let mut json = String::new();
            self.literal_value(&mut json, 0, Mode::Schema(arrays))?;
            bytes += json.len();
            if bytes > 16 * 1024 * 1024 {
                return Err(self.error("recipe arguments exceed expansion limit"));
            }
            args.push(serde_json::from_str(&json)
                .map_err(|e| self.error(format!("invalid {method} argument: {e}")))?);
            if !self.eat(",")? {
                self.expect(")")?;
                break;
            }
        }
        Ok((args, bytes))
    }
}

#[cfg(test)]
mod builder_tests {
    use super::*;
    use serde_json::json;

    struct Builder;
    impl SchemaProvider for Builder {
        fn builder_method(&self, schema: &str, method: &str) -> Option<bool> {
            assert_eq!(schema, "test:machine");
            match method {
                "requireFuel" => Some(true),
                "optionalFuel" => Some(false),
                _ => None,
            }
        }
        fn constructor(&self, name: &str, arity: usize) -> Result<Option<&[&str]>, String> {
            assert_eq!(name, "test:machine");
            Ok(if arity == 2 { Some(&["name", "ticks"]) } else { None })
        }

        fn encode(&self, _: &SchemaCall) -> Result<Value, String> {
            panic!("builder calls must reach encode_chain")
        }

        fn encode_chain(&self, call: &SchemaCall, steps: &[BuilderStep]) -> Result<Value, String> {
            let mut operations = Vec::new();
            for step in steps {
                match step.method.as_str() {
                    "requireItem" | "requireFuel" | "produceItem" | "requireFluid" | "produceFluid" => {
                        operations.push(json!([step.method, step.args, step.line]));
                    }
                    other => return Err(format!("unsupported .{other}")),
                }
            }
            Ok(json!({"type":call.schema, "fields":call.fields, "id":call.id,
                      "map":call.deserialize, "operations":operations}))
        }
    }

    #[test]
    fn indexed_helper_mutates_the_selected_builder_in_call_order() {
        use super::super::ServerRecipeIds;
        let js = r#"const trace = false;
        function log() { if (!trace) return; console.log("enabled"); }
        function isTag(id) { return false; }
        function fuel(b, row) {
            var isTag = row.cost != null;
            if (isTag) b.requireFuel(row.cost);
            var extras = row.extras || [];
            for (var j=0; j<extras.length; j++) {
                var part=extras[j];
                if (!part) continue;
                log("extra", part);
                b.requireItem(part);
            }
        }
        function machines(event, list) {
            if (!list || !Array.isArray(list)) { throw new Error("bad list"); }
            for (var i=0; i<list.length; i++) {
                var r=list[i];
                var name=r.machine ? r.machine : "default";
                var builder;
                if (r.slow) {
                    builder=event.recipes.test.machine(name, 80);
                } else {
                    var time=r.time != null ? r.time : 20;
                    builder=event.recipes.test.machine(name, time);
                }
                if (r.id) builder.id(r.id);
                builder.requireItem(r.input);
                fuel(
                    builder, r
                );
                builder.produceItem(r.output);
            }
        }
        ServerEvents.recipes(e => {
            machines(e, [
                {id:"t:a",machine:"mill",slow:true,input:"t:x",cost:3,extras:[null,"t:salt"],output:"t:y"},
                {id:"t:b",input:"t:z",output:"t:w"}
            ]);
        });"#;
        let compile = |source: String| {
            let mut ids = ServerRecipeIds::delegated_only();
            let file = ids.load_script(source)?;
            ids.compile_loaded(&file, &[], &(), &Builder, |_,_| Ok(()), |n| Ok(("test.js".into(),n as i32)))
        };
        let edits = compile(js.into()).unwrap();
        let [Edit::Add(a), Edit::Add(b)] = edits.as_slice() else { panic!("{edits:?}") };
        assert_eq!((&*a.id,&*b.id),("t:a","t:b"));
        let first: Value = serde_json::from_str(&a.json).unwrap();
        let second: Value = serde_json::from_str(&b.json).unwrap();
        assert_eq!(first["fields"], json!({"name":"mill","ticks":80}));
        assert_eq!(second["fields"], json!({"name":"default","ticks":20}));
        assert_eq!(first["operations"][1][0],"requireFuel");
        assert_eq!(first["operations"][1][1], json!([3]));
        assert_eq!(first["operations"][2][1], json!(["t:salt"]));
        assert_eq!(first["operations"][3][0], "produceItem");
        let error = compile(js.replace("trace = false","trace = true")).unwrap_err();
        let line = js.lines().position(|s| s.trim() == "fuel(").unwrap() + 1;
        assert!(error.message.contains(&format!("machines:{line}: i=0: fuel:")), "{error:?}");
        assert_eq!(second["operations"].as_array().unwrap().len(),2);
        assert_eq!(second["operations"][1][0],"produceItem");
        let repeated = compile(js.replace("t:b","t:a")).unwrap();
        assert!(matches!(&repeated[..], [Edit::Add(a), Edit::Add(b)] if a.id == "t:a" && b.id == a.id));
        assert!(compile(js.replace("builder.produceItem","builder.unknown")).is_err());
    }

    #[test]
    fn optional_builder_methods_respect_catches_and_unresolved_calls() {
        use super::super::ServerRecipeIds;
        let js = r#"function validate(flag) {
            if (flag) throw new Error("fallback");
            return "ok";
        }
        function exposes(obj, name) {
            try { return obj && obj[name] != null; } catch (e) { return false; }
        }
        function add(b, r) {
            try {
                if (r.tag && typeof b.optionalFuel === "function") {
                    return b.requireFuel(99);
                }
                if (r.fail) throw "fallback";
            } catch (e) {
                if (e === "fallback") return b.requireFuel(5);
            }
            if (r.cost != null && exposes(b, "requireFuel")) {
                return b.requireFuel(r.cost);
            }
        }
        function emit(ev, rows) {
            for (var i=0;i<rows.length;i++) {
                var r=rows[i];
                var b;
                b=ev.recipes.test.machine("test:burner", 10);
                b.id(r.id);
                add(b, r);
                var index = 0;
                index++;
                var targets = ["t:a"];
                targets.push("t:b");
                var item = "t:";
                item += "b";
                if (item !== targets[index]) throw "bad target";
                r.tag ? b.produceItem(item, "slot") : b.produceItem(item);
            }
        }
        ServerEvents.recipes(e => {
            emit(e, [{id:"t:one",tag:true,cost:3},{id:"t:two",fail:true,cost:8}]);
        });"#;
        let compile = |source: String| {
            let mut ids = ServerRecipeIds::delegated_only();
            let file = ids.load_script(source)?;
            ids.compile_loaded(&file, &[], &(), &Builder, |_,_| Ok(()), |n| Ok(("test.js".into(),n as i32)))
        };
        let fuel = |s| compile(s).unwrap().into_iter().map(|edit| {
            let Edit::Add(recipe) = edit else { panic!() };
            let json: Value = serde_json::from_str(&recipe.json).unwrap();
            assert_eq!(json["operations"].as_array().unwrap().len(), 2);
            assert_eq!(json["operations"][1][0], "produceItem");
            let expected = if recipe.id == "t:one" { json!(["t:b", "slot"]) } else { json!(["t:b"]) };
            assert_eq!(json["operations"][1][1], expected);
            json["operations"][0][1][0].as_i64().unwrap()
        }).collect::<Vec<_>>();
        assert_eq!(fuel(js.into()), [3,5]);
        assert_eq!(fuel(js.replace("optionalFuel","requireFuel")), [99,5]);
        assert_eq!(fuel(js.replace("if (r.fail) throw \"fallback\";", "var status = validate(r.fail);")
            .replace("e === \"fallback\"", "e === \"Error: fallback\"")), [3,5]);
        assert!(compile(js.replace("optionalFuel","unknown")).unwrap_err().message.contains("unverified"));
        assert!(compile(js.replace("throw \"fallback\"", "unsupported()")).is_err());
        assert!(compile(js.replace("return false", "return true")).is_err());
    }

    #[test]
    fn fluid_stacks_preserve_helper_arguments_and_amounts() {
        let source = r#"ServerEvents.recipes(e => {
            function add(id, amount) {
                e.recipes.test.machine("vat", 20)
                    .requireFluid(Fluid.of(id, amount))
                    .produceFluid(Fluid.of("test:oil", 250,), "tank").id("test:mix")
            }
            add("test:water", 36000)
        })"#;
        let edits = compile_with_schemas(source, &[], &(), &Builder).unwrap();
        let [Edit::Add(recipe)] = edits.as_slice() else { panic!() };
        let body: Value = serde_json::from_str(&recipe.json).unwrap();
        assert_eq!(body["operations"], json!([
            ["requireFluid", [{"id":"test:water","amount":36000}], 4],
            ["produceFluid", [{"id":"test:oil","amount":250}, "tank"], 5]
        ]));
        for bad in ["id, 0", "id, 2147483648", "id, 1.5", "id, amount, {}", "'#test:tag', 1"] {
            let invalid = source.replace("Fluid.of(id, amount)", &format!("Fluid.of({bad})"));
            assert!(compile_with_schemas(&invalid, &[], &(), &Builder).is_err(), "{bad}");
        }
        let shadowed = source.replace("36000)", "36000)\n const Fluid = []");
        assert!(compile_with_schemas(&shadowed, &[], &(), &Builder).is_err());
    }

    #[test]
    fn ordered_steps_keep_bound_values_and_method_lines() {
        let source = r#"ServerEvents.recipes(e => {
            const m = e.recipes.test
            function add(item, ticks) {
                e.recipes.test.machine("mill", ticks)
                    .requireItem(item, "left")
                    .requireFuel() /* next */
                    .requireItem(item, "right",)
                    .produceItem({values:[ticks, true, null]}, 0.5)
                    .id(`test:${item.split(":")[1]}`)
            }
            add("test:grain", 20)
            m.machine({ticks:5}).requireFuel().id("test:other")
        })"#;
        let edits = compile_with_schemas(source, &[], &(), &Builder).unwrap();
        let [Edit::Add(a), Edit::Add(b)] = edits.as_slice() else { panic!() };
        assert_eq!((a.id.as_str(), a.line), ("test:grain", 4));
        assert_eq!(serde_json::from_str::<Value>(&a.json).unwrap(), json!({
            "type":"test:machine", "fields":{"name":"mill","ticks":20},
            "id":"test:grain", "map":false, "operations":[
                ["requireItem",["test:grain","left"],5], ["requireFuel",[],6],
                ["requireItem",["test:grain","right"],7],
                ["produceItem",[{"values":[20,true,null]},0.5],8]]
        }));
        let body: Value = serde_json::from_str(&b.json).unwrap();
        assert_eq!(body["map"], true);
        assert_eq!(body["operations"], json!([["requireFuel",[],12]]));
    }

    #[test]
    fn rejects_the_whole_script_on_invalid_chains() {
        for tail in [
            ".unknown().id('a:b')", ".requireItem(dynamic()).id('a:b')",
            ".requireItem(...items).id('a:b')", ".requireFuel()", ".id('a:b').requireFuel()",
            ".id('a:b').id('a:c')", ".id('a:First')", ".id('bad')",
        ] {
            let source = format!("ServerEvents.recipes(e=>{{e.custom({{type:'a:b'}}).id('a:first');
                e.recipes.test.machine('mill',5).requireFuel(){tail}}})");
            let error = compile_with_schemas(&source, &[], &(), &Builder).unwrap_err();
            if tail.starts_with(".unknown") {
                assert!(error.message.contains("unsupported .unknown"));
            }
        }
    }

    #[test]
    fn default_provider_does_not_drop_steps() {
        struct Plain;
        impl SchemaProvider for Plain {
            fn constructor(&self, _: &str, _: usize) -> Result<Option<&[&str]>, String> {
                Ok(Some(&[]))
            }

            fn encode(&self, call: &SchemaCall) -> Result<Value, String> {
                Ok(json!({"type":call.schema}))
            }
        }
        let source = "ServerEvents.recipes(e=>{e.recipes.test.plain().id('a:first');
            e.recipes.test.plain()
                .requireFuel().id('a:second')})";
        let err = compile_with_schemas(source, &[], &(), &Plain).unwrap_err();
        assert!(err.message.contains(".requireFuel at line 3"));
    }

    #[test]
    fn counts_steps_and_expanded_arguments_against_file_limits() {
        let ids = (0..64).map(|n| format!("'a:{n}',")).collect::<String>();
        for (array, chain) in [
            (String::new(), ".requireFuel()".repeat(64)),
            (format!("const data=[{}];", format!("'{}',", "x".repeat(1024)).repeat(64)),
             ".requireItem(data)".repeat(4)),
        ] {
            let source = format!("ServerEvents.recipes(e=>{{{array}const ids=[{ids}];
                for(let key of ids){{e.recipes.test.machine('mill',5){chain}.id(key)}}}})");
            let error = compile_with_schemas(&source, &[], &(), &Builder).unwrap_err();
            assert!(error.message.contains("expansion limit"), "{error:?}");
        }
    }
}
