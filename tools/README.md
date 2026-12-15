# Horizon Modpack Audit & Build Utilities

Pack-agnostic Python and Rust utilities for auditing Minecraft Java modpacks against official Horizon SDKs and running headless Windows native builds.

| Tool | Purpose |
|---|---|
| `run_tests.py` | Runs unified Cargo unit tests across `swan-api`, `jei`, and `kubejs` (default + `--features jei`) against a pinned Horizon SDK checkout |
| `lint_mod.py` | Static pre-build / pre-commit cross-linter for Horizon 26.3 Rust mods (manifests, mixin conflicts, `swan_api` dependencies, item models, optional `--check-pack` & `--forbid-token`) |
| `scaffold_mod_from_jar.py` | Pack-agnostic NeoForge 1.21.1 JAR -> Horizon 26.3 mod crate scaffolder and compact `summary.json` generator |
| `java_outline.py` | Pure-Python `.class` outliner (`--list`, `--outline`) and `javap` single-method bytecode slicer (`--method`) for inspecting local mod JARs |
| `audit.py` | Offline diff comparing client/server mod JARs against Horizon's mod catalog and SDK manifest |
| `kubejs_calls.py` | Static scanner that inventories KubeJS script entry points, event hooks, and call sites without running a JS engine |
| `quest_paths.py` | Dependency-graph analyzer for tab-indented FTB Quests SNBT chapters |
| `block_assets.py` | Helper for inspecting/collecting static blockstate and model definitions from a user's own local mod JARs |
| `windows_hidden_git_proxy.rs` | Minimal Windows GUI-subsystem Git proxy to avoid console-window flashes during automated native builds |
| `windows_hidden_rustc_wrapper.rs` | Minimal Windows GUI-subsystem `RUSTC_WRAPPER` for headless native builds |

## License

Dual-licensed under `MIT OR Apache-2.0` (see [`../LICENSE-MIT`](../LICENSE-MIT) and [`../LICENSE-APACHE`](../LICENSE-APACHE)).
