# Swan API & Horizon Modpack Runtime Suite

[![CI](https://github.com/arasis1/swan-api/actions/workflows/ci.yml/badge.svg)](https://github.com/arasis1/swan-api/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0%20%28%2B%20OSI%20crates%29-blue.svg)](THIRD_PARTY_LICENSES.md)
[![Rust](https://img.shields.io/badge/rust-edition%202024-orange.svg)](https://www.rust-lang.org/)
[![Horizon](https://img.shields.io/badge/Horizon-26.3%20%2811cd4438%29-purple.svg)](https://github.com/horizon-rust/horizon)

Clean-room Rust native infrastructure for **[Horizon](https://github.com/horizon-rust/horizon)** (the Rust Minecraft engine): a shared mod-interop API (**Swan API**), a JVM-free and JavaScript-runtime-free **KubeJS** script compiler/runtime, clean-room **Curios**, **JEI**, **KubeJSCurios**, **RenderJS**, **Bookshelf**, and **Caelus API** crates, plus offline modpack auditing and zero-token porting tools.

Everything targets **unmodified official Horizon releases** (`game = "26.3"`, `api = "0.2"`, pinned commit `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be`, mixins `e59da9094f0c2fdda6c627fe9eff22dec6a906f0`) using standard native mods and mixins—no engine forks, no private SDKs, and no JVM or JavaScript runtime required on Windows or Linux dedicated servers.

---

## Scale & Verification

> - **54,877 Rust LOC** across **10 clean-room Horizon native crates**
> - **416 passing Rust unit tests** across all 10 crates (**708 total test executions** including `kubejs --features kubejs/jei`, `0` failed)
> - **0 errors, 0 warnings** from `python tools/lint_mod.py --all` and **0 phase violations** from `python tools/audit_phase_hooks.py` (both enforced in GitHub Actions CI)
> - **0 JVM / JavaScript runtime dependencies** and **0 binary or proprietary assets**
> - **Production-validated** against a **400+ JAR Minecraft 1.21.1 modpack** (including live official Horizon `11cd4438` standalone server boots) without bundling any proprietary pack assets

---

## Why This Exists

Porting large modded Minecraft ecosystems to Horizon exposes two systemic problems that every mod author and pack developer runs into independently:

1. **Exclusive Hook & Interop Conflicts (`mods/swan-api`, `mods/curios`, `mods/bookshelf`)**: When multiple native mods need the same exclusive engine hook (such as `use_hand` placement interception, potion wire sync, dedicated/guest respawn resolution, crop growth, health listeners, Forge Energy capabilities, accessory slots, bounded command arguments, or join-time payload synchronization), each mod writing its own `OVERWRITE` collides at link/apply time. **Swan API** and its companion infrastructure crates own those shared boundaries once and expose clean Rust registration traits so dozens of independent mods compose without conflict.
2. **Pack Customization Without Embedding a JS Engine (`mods/kubejs`, `mods/kubejs_curios`, `mods/renderjs`, `mods/jei`)**: Modpacks rely heavily on `kubejs/` scripts for recipe edits, tag rules, fluid/item modifications, accessory hooks, client HUD rendering, game stages, and server events. Shipping a JVM or Rhino/V8 runtime defeats Horizon's native Rust server footprint. Our native crates parse and compile compatible scripts offline/at reload directly into Horizon data packs and native Rust handlers.

---

## Repository Contents

| Path | Mod / Crate | Version | Rust LOC | Unit Tests | License | Role |
|---|---|---|---:|---:|---|---|
| [`mods/swan-api`](mods/swan-api) | `swan-api` (`swan_api`) | `0.1.15` | 6,243 | 26 | `MIT OR Apache-2.0` *(data/c: `LGPL-2.1-only`)* | Shared placement, assisted placement, potions, respawn, growth, health, Forge Energy (`FE` + `fe_bridge`), `toml_config`, legacy ID alias registry (`aliases`), world-load conditions (`load_world_rest`), recipe source transforms (`recipe_sources`), crafting candidates, command parsers, stack queries, and join sync |
| [`mods/kubejs`](mods/kubejs) | `kubejs` | `0.1.46` | 28,877 | 292 | `LGPL-3.0-only` | Native Rust KubeJS parser/compiler for recipes (including generic `UnknownKubeRecipe` passthrough), generic `recipe_providers` & `IngredientProvider`, tags, startup blocks/items/fluids, item modifications & language overlay, server/client bindings, event priority, stages, persistent data, chest menus, and server events (zero JS/JVM runtime) |
| [`mods/curios`](mods/curios) | `curios` | `0.1.1` | 5,845 | 21 | `LGPL-3.0-or-later` | Flexible accessory/equipment slot API, data-driven slot definitions, entity capability access (`curios::access`), attribute modifiers, drop rules, persistence, phase-safe config/reload handling, and network sync |
| [`mods/jei`](mods/jei) | `jei` | `0.1.1` | 5,555 | 17 | `MIT` | Clean-room client/server item & recipe viewer: ingredient overlay, bookmarks, R/U recipe/usage viewer, recipe transfer (`+` grid fill), mod-screen integration, tooltips, search, and plugin API (optional `kubejs` viewer integration via `--features jei`) |
| [`mods/morejs`](mods/morejs) | `morejs` | `0.16.0` | 2,592 | 7 | `LGPL-3.0-only` | Extended KubeJS hooks for villager trades, wandering traders, enchantment tables, brewing recipes, and structure loot/events built on `kubejs` |
| [`mods/kubejs_curios`](mods/kubejs_curios) | `kubejs-curios` | `1.0.4` | 1,952 | 13 | `MIT` | Bridge connecting `kubejs` scripts to `curios` (`attachCuriosCapability`, equipped curio inspection, and server `canEquip`/`canUnequip`/`drops`/`dropRules` callbacks) |
| [`mods/renderjs`](mods/renderjs) | `renderjs` | `2101.2.4` | 1,751 | 25 | `MIT` | Client HUD, screen, living-entity, and item-decoration rendering callbacks for `kubejs` scripts with pose stack transforms and Z-axis HUD rotations |
| [`mods/caelus`](mods/caelus) | `caelus` | `7.0.1` | 870 | 5 | `LGPL-3.0-or-later` | Entity attribute API (`caelus:fall_flying`) and `c:elytra` item tag for modular elytra / fall-flying compatibility across accessories and armor |
| [`mods/attributefix`](mods/attributefix) | `attributefix` | `21.1.3` | 837 | 7 | `LGPL-2.1-only` | Configurable attribute range extension registry (`min`/`max` caps) with per-attribute JSON config loading and phase-safe reload lifecycle |
| [`mods/bookshelf`](mods/bookshelf) | `bookshelf` | `21.1.81` | 355 | 3 | `LGPL-2.1-only` | Shared creative-tab item tags, `bookshelf:fake_player` damage type, localization bundles, and common library helpers built on `swan_api` |
| [`tools/`](tools) | Modpack audit & porting utilities | — | Python + Rust | `py_compile` + `lint_mod` + `audit_phase_hooks` | `MIT OR Apache-2.0` | Unified test runner (`run_tests.py`), Horizon mod static cross-linter (`lint_mod.py`), `ModPhase` static safety auditor (`audit_phase_hooks.py`), NeoForge JAR scaffolder (`scaffold_mod_from_jar.py`), pure-Python `.class`/bytecode outliner (`java_outline.py`), modpack auditor (`audit.py`), KubeJS scanner (`kubejs_calls.py`), FTB Quests graph analyzer (`quest_paths.py`), block asset helper (`block_assets.py`), and Windows GUI build wrappers |

---

## Architecture Overview

```text
Modpack (kubejs/ scripts + configs + datapacks)
        │
        ▼
  ┌───────────┐   optional viewer sync    ┌─────────┐
  │  kubejs   │ ────────────────────────► │   jei   │  (client ingredient overlay)
  └──┬─────┬──┘                           └─────────┘
     │     ├────────► kubejs_curios ────► curios     (accessory slots & capability)
     │     └────────► renderjs                       (client HUD / item decorations)
     │  data packs / native hooks
     ▼
  ┌──────────────────────────────────────────────────────────┐
  │                 swan-api  (+ bookshelf)                  │
  │  Shared OVERWRITE & capability broker:                   │
  │  • placement & assisted placement  • FE + fe_bridge      │
  │  • potions & wire sync             • toml_config         │
  │  • dedicated & guest respawn       • recipe_sources      │
  │  • crop growth & health hooks      • bounded commands    │
  └──────────────────────────┬───────────────────────────────┘
                             │  official horizon-mod-api 0.2 + mixins
                             ▼
                Official Unmodified Horizon 26.3
```

---

## Consumer Examples (15-line Rust)

### 1. Forge Energy & TOML Config (`swan_api::{fe_bridge, toml_config}`)

```rust
use mod_api::{ConfigKind, RegisterConfigsEvent, Registrar};
use swan_api::fe_bridge::{FeLimits, register_nbt_block_fe};
use swan_api::toml_config::{TomlDoc, register_toml_config};

const DEFAULT_CFG: &str = "[machine]\ncapacity = 100000\nmax_receive = 1000\n";

pub fn register_machine(r: &mut dyn Registrar) {
    let block = r.block_key("example:crusher");
    let doc = TomlDoc::parse(DEFAULT_CFG);
    let limits = FeLimits::sink(
        doc.i32_or("machine.capacity", 100_000),
        doc.i32_or("machine.max_receive", 1_000),
    );
    register_nbt_block_fe(r, &block, "Energy", limits);
}

pub fn on_register_configs(e: &mut RegisterConfigsEvent) {
    register_toml_config(e, ConfigKind::Common, "example-common.toml", DEFAULT_CFG);
}
```

### 2. Custom Recipe & Ingredient Provider (`kubejs::recipe_providers`)

```rust
use kubejs::recipe_providers::{IngredientProvider, Provider, register, register_ingredient};
use mod_api::serde_json::Value;

static CUSTOM_INGREDIENT: IngredientProvider = IngredientProvider {
    owner: "example",
    kind: "example:nbt_match",
    matches: |ingredient, target_id, _tags| {
        Ok(ingredient.get("item").and_then(Value::as_str) == Some(target_id))
    },
};

pub fn register_kubejs_hooks(provider: &'static Provider) -> Result<(), String> {
    register_ingredient(&CUSTOM_INGREDIENT)?;
    register(provider)
}
```

### 3. JEI Client Plugin Registration (`jei::register_plugin`)

```rust
use jei::{Plugin, Runtime, register_plugin};

struct ExampleJeiPlugin;

impl Plugin for ExampleJeiPlugin {
    fn uid(&self) -> &'static str { "example:jei_plugin" }
    fn register_ingredients(&self, runtime: &mut Runtime) {
        runtime.hide_item("example:debug_wand");
    }
}

static PLUGIN: ExampleJeiPlugin = ExampleJeiPlugin;

pub fn register_client_viewer() -> bool {
    register_plugin(&PLUGIN)
}
```

### 4. Curios Equipped Accessory Lookup (`curios::access`)

```rust
use curios::access;
use mod_api::{EntityRef, ServerHost};

pub fn wearing_item(host: &mut dyn ServerHost, player: EntityRef, item_id: &str) -> bool {
    let Some(cap) = access::lookup(host, player) else {
        return false;
    };
    cap.first(false, |_ctx, stack| {
        (stack.id() == item_id).then_some(())
    })
    .ok()
    .flatten()
    .is_some()
}
```

---

## Quick Start

### Building & Installing as Horizon Native Mods

Each folder under `mods/` is a standard Horizon native mod package containing `horizon-mod.toml` and `Cargo.toml`.

1. Install an official Horizon Launcher build matching commit `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be` (Game `26.3`, API `0.2`).
2. Package or build a mod with Horizon Launcher's native builder against your instance (e.g., `horizon-launcher native-build mods/swan-api --instance <instance>`).
3. Consumer mods declare `swan_api = "^0.1.15"` in `horizon-mod.toml` and call `swan_api::*` APIs directly.

### Running Unit Tests & Linter Locally

Unit tests compile directly against the official `horizon-rust/horizon` checkout pinned to `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be`:

```bash
# 1. Clone official Horizon at the pinned commit (read-only SDK reference)
git clone --filter=blob:none --no-checkout https://github.com/horizon-rust/horizon.git .horizon-sdk
git -C .horizon-sdk checkout 11cd4438f756aa5ed1fb90802dfde0cf7a9e38be

# 2. Run all unit tests across all 10 crates + kubejs (--features kubejs/jei)
python tools/run_tests.py --horizon-sdk .horizon-sdk

# 3. Run static cross-linter, ModPhase safety auditor & Python syntax check
python tools/lint_mod.py --all
python tools/audit_phase_hooks.py --horizon-sdk .horizon-sdk
python -m py_compile tools/*.py
```

---

## Roadmap & Changelog

See [`CHANGELOG.md`](CHANGELOG.md) for release history (`v0.1.0` through `v0.1.18`).

- **Swan API (`0.2.x`)**:
  - ~~Initial world-load recipe condition registry & `load_world_rest`~~ *(shipped in `0.1.12`–`0.1.15`)*
  - ~~Generic `fe_bridge`, `toml_config`, and `recipe_sources` transform pipeline~~ *(shipped in `0.1.15`)*
  - Shared fluid & inventory capability traits complementing `swan_api::energy::FE`
  - Expanded cross-mod configuration reload and network channel utilities
- **KubeJS & Companion Ecosystem (`0.2.x`)**:
  - ~~Generic `recipe_providers` & `IngredientProvider`, startup content, bindings, `item-name-languages`, `curios`, `kubejs_curios`, `renderjs`, and `bookshelf`~~ *(shipped in `0.1.15`–`0.1.16`)*
  - Broader expression evaluator coverage for modded recipe schemas and tag filters
  - Additional client/server event handlers and structured diagnostics for unsupported JS constructs
- **JEI (`0.2.x`)**:
  - Recipe category display and transfer hooks synchronized with server recipe reloads

---

## Licensing & Non-Affiliation

This repository contains **zero third-party game textures, sounds, models, or proprietary modpack assets**. Original code in `mods/swan-api` (Rust source) and `tools/` is dual-licensed under [`MIT`](LICENSE-MIT) OR [`Apache-2.0`](LICENSE-APACHE).

### Upstream Credits & Non-Affiliation

> **Disclaimer:** Every compatibility crate below is an **independent, clean-room Rust reimplementation** for Horizon 26.3 with zero copied Java bytecode or copyrighted assets. None of these crates are affiliated with, endorsed by, or maintained by the upstream authors, NeoForged, or Mojang/Microsoft.

| Local Path | Crate | Upstream Project | Upstream Author(s) | Upstream URL | SPDX License |
|---|---|---|---|---|---|
| [`mods/kubejs`](mods/kubejs) | `kubejs` | KubeJS (`2101.7.2`) | `latvian.dev` | [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS) | [`LGPL-3.0-only`](mods/kubejs/LICENSE) |
| [`mods/jei`](mods/jei) | `jei` | Just Enough Items (`19.76.1`) | `mezz` | [mezz/JustEnoughItems](https://github.com/mezz/JustEnoughItems) | [`MIT`](mods/jei/LICENSE) |
| [`mods/curios`](mods/curios) | `curios` | Curios API (`9.6.1`) | `C4` | [TheIllusiveC4/Curios](https://github.com/TheIllusiveC4/Curios) | [`LGPL-3.0-or-later`](mods/curios/LICENSE) |
| [`mods/kubejs_curios`](mods/kubejs_curios) | `kubejs-curios` | KubeJSCurios (`1.0.4`) | `zhaiji` | [zhaijineet/KubeJS-Curios](https://github.com/zhaijineet/KubeJS-Curios) | [`MIT`](mods/kubejs_curios/LICENSE) |
| [`mods/renderjs`](mods/renderjs) | `renderjs` | RenderJS (`2101.2.4`) | `chen_1335` | [ch1335/RenderJS](https://github.com/ch1335/RenderJS) | [`MIT`](mods/renderjs/LICENSE) |
| [`mods/bookshelf`](mods/bookshelf) | `bookshelf` | Bookshelf (`21.1.81`) | `Darkhax` | [Darkhax-Minecraft/Bookshelf](https://github.com/Darkhax-Minecraft/Bookshelf) | [`LGPL-2.1-only`](mods/bookshelf/LICENSE) |
| [`mods/attributefix`](mods/attributefix) | `attributefix` | AttributeFix (`21.1.3`) | `Darkhax` | [Darkhax-Minecraft/AttributeFix](https://github.com/Darkhax-Minecraft/AttributeFix) | [`LGPL-2.1-only`](mods/attributefix/LICENSE) |
| [`mods/caelus`](mods/caelus) | `caelus` | Caelus API (`7.0.1`) | `Illusive Soulworks` | [illusivesoulworks/caelus](https://github.com/illusivesoulworks/caelus) | [`LGPL-3.0-or-later`](mods/caelus/LICENSE) |
| [`mods/morejs`](mods/morejs) | `morejs` | MoreJS (`0.16.0`) | `AlmostReliable` | [AlmostReliable/morejs](https://github.com/AlmostReliable/morejs) | [`LGPL-3.0-only`](mods/morejs/LICENSE) |
| [`mods/swan-api/data/c`](mods/swan-api/data/c) | `c:*` common tags | NeoForge (`21.1.268`) | NeoForged Contributors | [neoforged/NeoForge](https://github.com/neoforged/NeoForge) | [`LGPL-2.1-only`](mods/swan-api/data/c/LICENSE-LGPL-2.1) |

See [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) for complete attributions and license texts.

---

## Contributing & Security

- Contributions, issue reports, and new KubeJS syntax test cases are welcome—see [`CONTRIBUTING.md`](CONTRIBUTING.md).
- To report a security vulnerability or unsafe native-mixin boundary, see [`SECURITY.md`](SECURITY.md).
