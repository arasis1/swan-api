//! Native callbacks and constants belong to the same KubeJS reload.
use curios::{extensions, slots::validation::{EquipResult, SlotResult}};
use kubejs::{native_events::Event, recipes::{Globals, listeners::Function}};
use mod_api::*;
use regex::Regex;
use std::{collections::HashSet, sync::{LazyLock, Mutex}};

const CLASS: &str = "top.theillusivec4.curios.api.event.CurioCanEquipEvent";
static EQUIP: Event<Rule> = Event {
    owner: crate::ids::MOD_ID,
    class: CLASS,
    compile: |_, globals, callback| compile(callback, globals, |path| {
        globals.native_handle::<EquipResult>(path).copied()
    }),
};

pub fn register() -> Result<(), String> { EQUIP.register() }

static MESSAGES: Mutex<Vec<(EntityRef, Text)>> = Mutex::new(Vec::new());

pub fn clear() {
    MESSAGES.lock().unwrap().clear();
}

pub fn flush(host: &mut dyn ServerHost) {
    let out = std::mem::take(&mut *MESSAGES.lock().unwrap());
    for (wearer, text) in out {
        if let Some(player) = host.players().server_players().into_iter().find(|p| p.entity() == wearer) {
            if let Err(e) = player.action_bar(host, text) {
                eprintln!("[kubejs_curios] action bar: {e:?}");
            }
        }
    }
}

#[derive(Debug)]
struct Rule {
    incoming: HashSet<String>,
    worn: HashSet<String>,
    message: Option<(String, String)>,
    result: EquipResult,
}

impl Rule {
    fn matches(&self, item: &str, mut equipped: impl Iterator<Item=String>) -> bool {
        self.incoming.contains(item) && equipped.any(|id| self.worn.contains(&id))
    }
}

pub fn check(host: &dyn Host, test: &SlotResult<'_, EntityRef, ItemStack>, mut current: EquipResult) -> EquipResult {
    let Some(&wearer) = test.entity else { return current };
    if !wearer.kind(host).is_some_and(|k| k.id(host).to_string() == "minecraft:player") {
        return current;
    }
    let incoming = test.stack.item().id(host).to_string();
    // Never reacquire the inventory lock while Curios is validating a change.
    extensions::with_active_inventory(wearer, |inv| {
        EQUIP.dispatch(&mut current, |_| false, |rule, current| {
            if rule.matches(&incoming, equipped_slots(inv).map(|s| slot_id(host, s))) {
                if let Some((key, color)) = &rule.message {
                    let mut text = Text::translate(key.clone(), vec![]);
                    text.style.color = Some(color.clone());
                    MESSAGES.lock().unwrap().push((wearer, text));
                }
                *current = rule.result;
            }
        });
    });
    current
}

// CurioInventoryCapability.getEquippedCurios combines getStacks() handlers.
// Empty and inactive cells retain their indices, cosmetic stacks are separate.
pub(super) fn equipped_slots<S: curios::equipment::Stack>(
    inv: &curios::equipment::Inventory<S>,
) -> impl Iterator<Item = Option<&S>> {
    inv.handlers().flat_map(move |(id, size)| (0..size).map(move |i| inv.get(id, i, false)))
}

pub(super) fn slot_id(host: &dyn Host, stack: Option<&ItemStack>) -> String {
    stack.map_or_else(|| "minecraft:air".into(), |s| s.item().id(host).to_string())
}

pub fn tokens(source: &str) -> Vec<&str> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?s)//[^\r\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|[$\w]+|===|!==|==|!=|=>|>=|<=|&&|\|\||\+\+|\S"#
    ).unwrap());
    TOKEN.find_iter(source).map(|m| m.as_str())
        .filter(|t| !t.starts_with("//") && !t.starts_with("/*")).collect()
}

pub fn literal(s: &str) -> Result<String, String> {
    if s.starts_with('"') {
        return serde_json::from_str(s).map_err(|e| e.to_string());
    }
    s.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')).filter(|v| !v.contains('\\'))
        .map(str::to_owned).ok_or_else(|| format!("expected literal string, got {s}"))
}

fn compile(callback: &Function, globals: &Globals,
    resolve_state: impl Fn(&[&str]) -> Result<EquipResult, String>) -> Result<Rule, String> {
    let [event] = callback.parameters.as_slice() else { return Err("expected one event".into()) };
    let raw = tokens(&callback.body);
    let mut rest = raw.as_slice();
    let mut words = Vec::new();
    while let Some((&word, tail)) = rest.split_first() {
        if let ["entity", ".", "getEquippedCurios", "(", ")", more @ ..] = rest {
            words.extend(["entity", ".", "equippedCurios"]);
            rest = more;
        } else {
            words.push(word);
            rest = tail;
        }
    }
    let ["const", "{", "stack", ",", "entity", "}", "=", source, ";",
        "try", "{", "if", "(", "!", "entity", ".", "isPlayer", "(", ")", ")", "return", ";",
        "for", "(", "let", counter, "=", "0", ";", index, "<", "entity", ".", "equippedCurios",
        ".", "getSlots", "(", ")", ";", step, "++", ")", "{",
        "let" | "const", entry, "=", "entity", ".", "equippedCurios", ".", "getStackInSlot",
        "(", at, ")", ";", "if", "(", worn, ".", "includes", "(", value, ".", "id", ")",
        "&&", incoming, ".", "includes", "(", "stack", ".", "id", ")", ")", "{",
        body @ .., ";", "}", "}", "}", "catch", "(", _, ")", "{", "}"]
        = words.as_slice() else { return Err("unsupported CurioCanEquipEvent callback".into()) };
    let set = body.windows(4).position(|w| w[1..] == [".", "setEquipResult", "("])
        .ok_or("expected equip result setter")?;
    let (effects, setter) = body.split_at(set);
    let target = &setter[0];
    let end = setter.windows(3).position(|w| w == [")", ";", "return"])
        .filter(|&i| i > 4).ok_or("expected equip result and return")?;
    let state = |expr: &[&str]| match expr {
        [alias] => resolve_state(&[alias]),
        [class, ".", field] => resolve_state(&[class, field]),
        _ => Err("expected native constant or field".into()),
    };
    let result = state(&setter[4..end])?;
    // The wrapper ignores the return value, but the expression must still resolve.
    state(&setter[end+3..])?;
    if source != event || target != event || counter != index || counter != step || counter != at ||
        entry != value || [counter, entry, &"entity", &"stack"].contains(&incoming) ||
        [counter, entry, &"entity", &"stack"].contains(&worn) {
        return Err("unresolved CurioCanEquipEvent binding".into());
    }
    let message = match effects {
        [] => None,
        ["entity", ".", "sendSystemMessage", "(", "Text", ".", "translate", "(", key, ")",
            ".", color, "(", ")", ",", "true", ")", ";"] => Some((literal(key)?, color.to_string())),
        _ => return Err("unsupported equip side effect".into()),
    };
    let resolve = |key: &str| -> Result<HashSet<String>, String> {
        let values = globals.literal(&[key])?;
        values.as_array().ok_or_else(|| format!("expected array {key}"))?.iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(|| format!("expected item id in {key}")))
            .collect()
    };
    Ok(Rule { incoming: resolve(incoming)?, worn: resolve(worn)?, message,
        result })
}

#[test]
fn combined_slots_include_empty_and_inactive_but_not_cosmetic() {
    use curios::{equipment::{Inventory, Mode, Stack}, slots::{Slot, DropRule}};
    #[derive(Clone, PartialEq, Debug)]
    struct TestStack(u32);
    impl Stack for TestStack {
        fn count(&self) -> u32 { self.0 }
        fn with_count(&self, n: u32) -> Self { Self(n) }
        fn compatible(&self, _: &Self) -> bool { true }
    }
    let slot = |id: &str, size, order| Slot {
        id: id.into(), size, order, icon: String::new(), drop_rule: DropRule::Default,
        use_native_gui: true, add_cosmetic: true, render_toggle: true, validators: Default::default(),
    };
    let mut inv = Inventory::new(&[slot("ring", 2, 2), slot("belt", 1, 1)]);
    for (id, i, cosmetic, count) in [("belt", 0, true, 9), ("ring", 1, false, 1)] {
        assert!(inv.insert(id, i, cosmetic, TestStack(count), 64, Mode::Commit, |_, _| true).is_none());
    }
    assert!(inv.flags("ring", 1, false, false));
    assert_eq!(equipped_slots(&inv).collect::<Vec<_>>(), [None, None, Some(&TestStack(1))]);
}

#[test]
fn equipped_list_from_script() {
    use kubejs::recipes::{ServerRecipeIds, listeners::Registration};
    let source = std::env::var_os("CURIO_EVENT_FIXTURE").map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(|| format!(r#"
        const items = ['test:a', 'test:b',];
        NativeEvents.onEvent("{CLASS}", e => {{
            const {{stack,entity}} = e;
            try {{
                if (!entity.isPlayer()) return;
                for(let n=0;n<entity.equippedCurios.getSlots();n++) {{
                    const s = entity.equippedCurios.getStackInSlot(n);
                    if(items.includes(s.id) && items.includes(stack.id)) {{
                        entity.sendSystemMessage(Text.translate('test.denied').red(), true);
                        e.setEquipResult(State.FALSE);
                        return State.FALSE;
                    }}
                }}
            }} catch(err) {{}}
        }});"#));
    // Test the consume side independently of the private reload publisher.
    let words = tokens(&source);
    let start = words.windows(5).position(|w| w[..4] == ["NativeEvents", ".", "onEvent", "("]
        && literal(w[4]).as_deref() == Ok(CLASS)).unwrap();
    let mut depth = 0;
    let end = (start+3..words.len()).find(|&i| {
        match words[i] { "(" => depth += 1, ")" => depth -= 1, _ => {} }
        depth == 0
    }).unwrap();
    let script = ServerRecipeIds::delegated_only().load_script(words[start..=end].join(" ")+";").unwrap();
    let Registration::Native { callback, .. } = &script.bindings[0].registration else { panic!() };
    let mut globals = Globals::default();
    for decl in words[..start].windows(4) {
        if let ["const", name, "=", "["] = decl {
            if !tokens(&callback.body).contains(name) { continue; }
            let begin = words.windows(4).position(|w| w == decl).unwrap()+3;
            let stop = (begin..start).find(|&i| words[i] == "]").unwrap();
            globals.load_startup(&format!("global.{name} = {};", words[begin..=stop].join(" "))).unwrap();
        }
    }
    let state = |path: &[&str]| crate::events::result(path.last().ok_or("empty path")?);
    let rule = compile(callback, &globals, state).unwrap();
    assert_eq!(rule.result, EquipResult::False);
    assert!(rule.message.as_ref().is_some_and(|(key, color)| !key.is_empty() && color == "red"));
    for item in &rule.incoming {
        assert!(!rule.matches(item, std::iter::empty()));
        assert!(!rule.matches(item, std::iter::once("test:unrelated".into())));
        for equipped in &rule.worn {
            assert!(rule.matches(item, std::iter::once(equipped.clone())));
        }
    }
    assert!(!rule.incoming.is_empty() && !rule.worn.is_empty());
    let mut getter = callback.clone();
    getter.body = getter.body.replace("equippedCurios", "getEquippedCurios()");
    assert_eq!(compile(&getter, &globals, state).unwrap().worn, rule.worn);
    let mut alias = getter.clone();
    let parts = tokens(&alias.body);
    let at = parts.iter().position(|s| *s == "setEquipResult").unwrap();
    let reference = parts[at+2..at+5].join(" ");
    alias.body = parts.join(" ").replace(&reference, "selected");
    let selected = compile(&alias, &globals, |path| {
        assert_eq!(path, ["selected"]);
        Ok(EquipResult::True)
    }).unwrap();
    assert_eq!(selected.result, EquipResult::True);
    assert!(compile(callback, &globals, |_| Err("unresolved handle".into())).is_err());
    assert!(compile(callback, &Globals::default(), state).is_err());
    getter.body = getter.body.replace("setEquipResult", "unimplemented");
    assert!(compile(&getter, &globals, state).is_err());
}
