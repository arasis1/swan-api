# Changelog

All notable changes to the **Swan API & Horizon Modpack Runtime Suite** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.17] - 2026-12-16

### Added
- **`mods/caelus` (`7.0.1`, `LGPL-3.0-or-later`)**: Clean-room, zero-binary Rust implementation of the Caelus API (`caelus:fall_flying` entity attribute, `c:elytra` item tag, localization bundles, 870 Rust LOC, 5 unit tests), bringing the suite past **50,000 Rust LOC** across **8 crates**.

### Fixed
- **Upstream Attribution URLs**: Populated verified GitHub repository links for `kubejs_curios` ([zhaijineet/KubeJS-Curios](https://github.com/zhaijineet/KubeJS-Curios)) and `renderjs` ([ch1335/RenderJS](https://github.com/ch1335/RenderJS)) in `README.md` and `THIRD_PARTY_LICENSES.md`.

## [0.1.16] - 2026-12-15

### Added
- **Four new clean-room, zero-binary, OSI-licensed infrastructure crates**:
  - `mods/curios` (`0.1.1`, `LGPL-3.0-or-later`): Accessory/equipment slot API, data-driven slot definitions, entity capability access (`curios::access`), attributes, drop rules, persistence, and network sync.
  - `mods/kubejs_curios` (`1.0.4`, `MIT`): KubeJS-to-Curios bridge for `attachCuriosCapability`, equipped curio inspection, and server `canEquip` / `canUnequip` / `drops` / `dropRules` callbacks.
  - `mods/renderjs` (`2101.2.4`, `MIT`): Client HUD, screen, living-entity, and item-decoration rendering callbacks with pose stack transforms and Z-axis HUD rotations.
  - `mods/bookshelf` (`21.1.81`, `LGPL-2.1-only`): Shared creative-tab item tags, `bookshelf:fake_player` damage type, localizations, and common library helpers on `swan_api`.
- **CI Quality Gate**: Added `python tools/lint_mod.py --all` to `.github/workflows/ci.yml` (`tools-check` job) alongside Python syntax compilation and full 7-crate Rust unit testing.
- **Documentation & Attribution**: Added `CHANGELOG.md`, CI/license/toolchain badges, 15-line Rust consumer examples, verified scale metrics, and an explicit **Upstream Credits & Non-Affiliation** table in `README.md` and `THIRD_PARTY_LICENSES.md`.

### Changed
- Expanded `tools/run_tests.py` to stage and test all 7 infrastructure crates (`swan-api`, `jei`, `kubejs`, `curios`, `kubejs_curios`, `renderjs`, `bookshelf`) plus `kubejs --features kubejs/jei` in a unified Cargo workspace.

## [0.1.15] - 2026-12-14

### Added
- **`swan-api` `0.1.15`**: Added generic `fe_bridge` (Forge Energy <-> Horizon energy capability adapters, NBT/item component buffers, neighbor/item transfers), zero-dependency `toml_config` parser & Horizon config hooks, and `recipe_sources` transform pipeline.
- **`kubejs` `0.1.46`**: Added generic `recipe_providers` & `IngredientProvider` traits, startup block/item/fluid content builders, server/client bindings, event priority ordering, and `item-name-languages` HEAD mixin.
- **Porting & Audit Tooling**: Added `tools/lint_mod.py`, `tools/scaffold_mod_from_jar.py`, and pure-Python `.class` outliner `tools/java_outline.py`.

## [0.1.13] - 2026-12-12

### Added
- **`jei` `0.1.0` enhancements**: Added bookmark bar (`bookmarks`), R/U recipe/usage viewer (`recipes`), tooltip targets, and pure `recipes_received` hook.

## [0.1.12] - 2026-12-11

### Added
- **`swan-api` `0.1.12`**: Added initial world-load recipe condition registry (`load_conditions`, `load_world_rest`) and publish hooks.

## [0.1.0] - 2026-12-10

### Added
- Initial public release of **Swan API** (`0.1.11`), native JVM/JS-free **KubeJS** (`0.1.32`), clean-room **JEI** (`0.1.0`), NeoForge `21.1.268` `c:*` common tags (`LGPL-2.1-only`), and offline modpack audit tools targeting unmodified official Horizon `26.3` (`11cd4438`).
