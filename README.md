# Swan API & Horizon Modpack Runtime Suite

Clean-room Rust native infrastructure for **[Horizon](https://github.com/horizon-rust/horizon)** (the Rust Minecraft engine): a shared mod-interop API (**Swan API**), a JVM-free and JavaScript-runtime-free **KubeJS** script compiler/runtime, a clean-room **JEI** ingredient-list overlay/plugin API, and offline modpack auditing tools.

Everything targets **unmodified official Horizon releases** (`game = "26.3"`, `api = "0.2"`, pinned commit `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be`, mixins `e59da9094f0c2fdda6c627fe9eff22dec6a906f0`) using standard native mods and mixins—no engine forks, no private SDKs, and no JVM or JavaScript runtime required on Windows or Linux dedicated servers.

---

## Why This Exists

Porting large modded Minecraft ecosystems to Horizon exposes two systemic problems that every mod author and pack developer runs into independently:

1. **Exclusive Hook & Interop Conflicts (`mods/swan-api`)**: When multiple native mods need the same exclusive engine hook (such as `use_hand` placement interception, potion wire sync, dedicated/guest respawn resolution, crop growth, health listeners, Forge Energy capabilities, bounded command arguments, or join-time payload synchronization), each mod writing its own `OVERWRITE` collides at link/apply time. **Swan API** owns those shared boundaries once and exposes clean Rust registration traits so dozens of independent mods compose without conflict.
2. **Pack Customization Without Embedding a JS Engine (`mods/kubejs`)**: Modpacks rely heavily on `kubejs/` scripts for recipe edits, tag rules, fluid/item modifications, game stages, and server events. Shipping a JVM or Rhino/V8 runtime defeats Horizon's native Rust server footprint. Our native `kubejs` crate parses and compiles compatible KubeJS scripts offline/at reload directly into Horizon data packs and native Rust handlers.

---

## Repository Contents

| Path | Mod / Crate | Version | Rust LOC | License | Role |
|---|---|---|---:|---|---|
| [`mods/swan-api`](mods/swan-api) | `swan-api` (`swan_api`) | `0.1.15` | ~6,000 | `MIT OR Apache-2.0` *(data/c: `LGPL-2.1-only`)* | Shared placement, assisted placement, potions, respawn, growth, health, Forge Energy (`FE` + `fe_bridge`), `toml_config`, world-load conditions (`load_world_rest`), recipe source transforms (`recipe_sources`), crafting candidates, command parsers, stack queries, and join sync |
| [`mods/kubejs`](mods/kubejs) | `kubejs` | `0.1.46` | ~28,600 | `LGPL-3.0-only` | Native Rust KubeJS parser/compiler for recipes, generic `recipe_providers` & `IngredientProvider`, tags, startup blocks/items/fluids, item modifications & language overlay, server/client bindings, event priority, stages, persistent data, chest menus, and server events (zero JS/JVM runtime) |
| [`mods/jei`](mods/jei) | `jei` | `0.1.0` | ~5,000 | `MIT` | Clean-room client ingredient-list overlay, bookmarks, R/U recipe/usage viewer, search, and plugin API (optional `kubejs` viewer integration via `--features jei`) |
| [`tools/`](tools) | Modpack audit & zero-token porting utilities | — | Python + Rust | `MIT OR Apache-2.0` | Unified test runner (`run_tests.py`), Horizon mod static cross-linter (`lint_mod.py`), NeoForge JAR scaffolder & summarizer (`scaffold_mod_from_jar.py`), pure-Python `.class`/bytecode outliner (`java_outline.py`), modpack auditor (`audit.py`), KubeJS scanner (`kubejs_calls.py`), FTB Quests graph analyzer (`quest_paths.py`), block asset helper (`block_assets.py`), and Windows GUI build wrappers |

---

## Architecture Overview

```text
Modpack (kubejs/ scripts + configs + datapacks)
        │
        ▼
  ┌───────────┐   optional viewer sync    ┌─────────┐
  │  kubejs   │ ────────────────────────► │   jei   │  (client ingredient overlay)
  └─────┬─────┘                           └─────────┘
        │  data packs / native hooks
        ▼
  ┌──────────────────────────────────────────────────────────┐
  │                        swan-api                          │
  │  Shared OVERWRITE & capability broker:                   │
  │  • placement & assisted placement  • Forge Energy (FE)   │
  │  • potions & wire sync             • crafting candidates │
  │  • dedicated & guest respawn       • bounded commands    │
  │  • crop growth & health hooks      • stack queries/join  │
  └──────────────────────────┬───────────────────────────────┘
                             │  official horizon-mod-api 0.2 + mixins
                             ▼
                Official Unmodified Horizon 26.3
```

---

## Quick Start

### Building & Installing as Horizon Native Mods

Each folder under `mods/` is a standard Horizon native mod package containing `horizon-mod.toml` and `Cargo.toml`.

1. Install an official Horizon Launcher build matching commit `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be` (Game `26.3`, API `0.2`).
2. Package or build a mod with Horizon Launcher's native builder against your instance (e.g., `horizon-launcher native-build mods/swan-api --instance <instance>`).
3. Consumer mods declare `swan_api = "^0.1.15"` in `horizon-mod.toml` and call `swan_api::*` APIs directly.

### Running Unit Tests Locally

Unit tests compile directly against the official `horizon-rust/horizon` checkout pinned to `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be`:

```bash
# 1. Clone official Horizon at the pinned commit (read-only SDK reference)
git clone --filter=blob:none --no-checkout https://github.com/horizon-rust/horizon.git .horizon-sdk
git -C .horizon-sdk checkout 11cd4438f756aa5ed1fb90802dfde0cf7a9e38be

# 2. Run all unit tests across swan-api, jei, and kubejs (default + --features jei)
python tools/run_tests.py --horizon-sdk .horizon-sdk
```

---

## Roadmap

- **Swan API (`0.2.x`)**:
  - ~~Initial world-load recipe condition registry & `load_world_rest`~~ *(shipped in `swan-api 0.1.12`–`0.1.15`)*
  - ~~Generic `fe_bridge`, `toml_config`, and `recipe_sources` transform pipeline~~ *(shipped in `swan-api 0.1.15`)*
  - Shared fluid & inventory capability traits complementing `swan_api::energy::FE`
  - Expanded cross-mod configuration reload and network channel utilities
- **KubeJS (`0.2.x`)**:
  - ~~Generic `recipe_providers` & `IngredientProvider`, startup block/item/fluid content, server/client bindings, event priority, and `item-name-languages` HEAD mixin~~ *(shipped in `kubejs 0.1.46`)*
  - Broader expression evaluator coverage for modded recipe schemas and tag filters
  - Additional client/server event handlers and structured diagnostics for unsupported JS constructs
- **JEI (`0.2.x`)**:
  - Recipe category display and transfer hooks synchronized with server recipe reloads

---

## Licensing & Non-Affiliation

This repository contains **zero third-party game textures, sounds, models, or proprietary modpack assets**. Each component is clearly licensed under an OSI-approved license:

- **`mods/swan-api` (Rust source) & `tools/`**: Dual-licensed under [`MIT`](LICENSE-MIT) OR [`Apache-2.0`](LICENSE-APACHE).
- **`mods/swan-api/data/c/`**: NeoForge 21.1.268 compatible common convention tags (`c:*`), licensed under [`LGPL-2.1-only`](mods/swan-api/data/c/LICENSE-LGPL-2.1).
- **`mods/kubejs`**: Clean-room Rust/Horizon reimplementation compatible with KubeJS scripts, licensed under [`LGPL-3.0-only`](mods/kubejs/LICENSE) in alignment with upstream [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS).
- **`mods/jei`**: Clean-room Rust/Horizon reimplementation compatible with JEI plugin patterns, licensed under [`MIT`](mods/jei/LICENSE) in alignment with upstream [mezz/JustEnoughItems](https://github.com/mezz/JustEnoughItems).

See [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md) for complete attributions.

> **Disclaimer:** `mods/kubejs` and `mods/jei` are unofficial, independent Rust implementations for Horizon and are not affiliated with, endorsed by, or maintained by KubeJS-MC, LatvianModder, mezz, NeoForged, or Mojang/Microsoft.

---

## Contributing & Security

- Contributions, issue reports, and new KubeJS syntax test cases are welcome—see [`CONTRIBUTING.md`](CONTRIBUTING.md).
- To report a security vulnerability or unsafe native-mixin boundary, see [`SECURITY.md`](SECURITY.md).
