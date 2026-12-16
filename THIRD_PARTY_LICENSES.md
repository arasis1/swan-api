# Third-Party Licenses and Attributions

This repository contains original, clean-room Rust implementations and tooling written for the official [Horizon](https://github.com/horizon-rust/horizon) engine. Where compatibility data or upstream project alignment applies, the relevant upstream authors, URLs, and OSI-approved licenses are documented below.

## Upstream Credits & Non-Affiliation

> **Non-Affiliation Notice:** Every crate listed below is an **independent, clean-room Rust reimplementation** written from scratch for Horizon 26.3 with **zero copied Java bytecode, zero proprietary modpack assets, and zero binary textures/audio**. None of these crates are affiliated with, maintained by, or endorsed by the upstream Java mod authors, NeoForged, or Mojang/Microsoft.

| Local Path | Clean-Room Crate | Upstream Project | Upstream Author(s) | Upstream URL | SPDX License |
|---|---|---|---|---|---|
| [`mods/kubejs/`](mods/kubejs) | `kubejs` | KubeJS (`2101.7.2`) | `latvian.dev` | [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS) | `LGPL-3.0-only` |
| [`mods/jei/`](mods/jei) | `jei` | Just Enough Items (`19.76.1`) | `mezz` | [mezz/JustEnoughItems](https://github.com/mezz/JustEnoughItems) | `MIT` |
| [`mods/curios/`](mods/curios) | `curios` | Curios API (`9.6.1`) | `C4` | [TheIllusiveC4/Curios](https://github.com/TheIllusiveC4/Curios) | `LGPL-3.0-or-later` |
| [`mods/kubejs_curios/`](mods/kubejs_curios) | `kubejs-curios` | KubeJSCurios (`1.0.4`) | `zhaiji` | [zhaijineet/KubeJS-Curios](https://github.com/zhaijineet/KubeJS-Curios) | `MIT` |
| [`mods/renderjs/`](mods/renderjs) | `renderjs` | RenderJS (`2101.2.4`) | `chen_1335` | [ch1335/RenderJS](https://github.com/ch1335/RenderJS) | `MIT` |
| [`mods/bookshelf/`](mods/bookshelf) | `bookshelf` | Bookshelf (`21.1.81`) | `Darkhax` | [Darkhax-Minecraft/Bookshelf](https://github.com/Darkhax-Minecraft/Bookshelf) | `LGPL-2.1-only` |
| [`mods/attributefix/`](mods/attributefix) | `attributefix` | AttributeFix (`21.1.3`) | `Darkhax` | [Darkhax-Minecraft/AttributeFix](https://github.com/Darkhax-Minecraft/AttributeFix) | `LGPL-2.1-only` |
| [`mods/caelus/`](mods/caelus) | `caelus` | Caelus API (`7.0.1`) | `Illusive Soulworks` | [illusivesoulworks/caelus](https://github.com/illusivesoulworks/caelus) | `LGPL-3.0-or-later` |
| [`mods/morejs/`](mods/morejs) | `morejs` | MoreJS (`0.16.0`) | `AlmostReliable` | [AlmostReliable/morejs](https://github.com/AlmostReliable/morejs) | `LGPL-3.0-only` |
| [`mods/swan-api/data/c/`](mods/swan-api/data/c) | `c:*` common tags | NeoForge (`21.1.268`) | NeoForged Contributors | [neoforged/NeoForge](https://github.com/neoforged/NeoForge) | `LGPL-2.1-only` |

---

## Component Details

### 1. NeoForge Common Tags (`mods/swan-api/data/c/`)

- **Origin**: Compatible convention tag definitions (`c:*`) derived from NeoForge `21.1.268` ([neoforged/NeoForge](https://github.com/neoforged/NeoForge)).
- **License**: GNU Lesser General Public License v2.1 only (`LGPL-2.1-only`).
- **License Text**: [`mods/swan-api/data/c/LICENSE-LGPL-2.1`](mods/swan-api/data/c/LICENSE-LGPL-2.1).

### 2. KubeJS Compatibility Implementation (`mods/kubejs/`)

- **Upstream Inspiration**: [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS) by `latvian.dev` (`LGPL-3.0-only`).
- **Implementation**: Independent Rust parser, recipe/tag compiler, and native Horizon runtime (`mods/kubejs`) with zero copied Java bytecode or copyrighted assets.
- **License**: Distributed under GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`) in [`mods/kubejs/LICENSE`](mods/kubejs/LICENSE) to maintain full license compatibility with upstream KubeJS.
- **Affiliation**: Unofficial independent project; not affiliated with KubeJS-MC or `latvian.dev`.

### 3. JEI Compatibility Implementation (`mods/jei/`)

- **Upstream Inspiration**: [mezz/JustEnoughItems](https://github.com/mezz/JustEnoughItems) by `mezz` (`MIT`).
- **Implementation**: Independent Rust client overlay, search index, bookmark bar, recipe/usage viewer, and plugin registry (`mods/jei`) with zero copied Java code or textures.
- **License**: Distributed under the MIT License (`MIT`) in [`mods/jei/LICENSE`](mods/jei/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with `mezz` or JustEnoughItems.

### 4. Curios API Compatibility Implementation (`mods/curios/`)

- **Upstream Inspiration**: [TheIllusiveC4/Curios](https://github.com/TheIllusiveC4/Curios) by `C4` (`LGPL-3.0-or-later`).
- **Implementation**: Independent Rust accessory/equipment slot manager, data-driven slot loader, entity capability provider, attribute modifier bridge, persistence, and sync (`mods/curios`) with zero binary textures or copied Java bytecode.
- **License**: Distributed under GNU Lesser General Public License v3.0 or later (`LGPL-3.0-or-later`) in [`mods/curios/LICENSE`](mods/curios/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with TheIllusiveC4 / `C4`.

### 5. KubeJSCurios Compatibility Implementation (`mods/kubejs_curios/`)

- **Upstream Inspiration**: [zhaijineet/KubeJS-Curios](https://github.com/zhaijineet/KubeJS-Curios) (`1.0.4`) by `zhaiji` (`MIT`).
- **Implementation**: Independent Rust bridge connecting `mods/kubejs` scripts to `mods/curios` capabilities and server events (`mods/kubejs_curios`).
- **License**: Distributed under the MIT License (`MIT`) in [`mods/kubejs_curios/LICENSE`](mods/kubejs_curios/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with `zhaiji`.

### 6. RenderJS Compatibility Implementation (`mods/renderjs/`)

- **Upstream Inspiration**: [ch1335/RenderJS](https://github.com/ch1335/RenderJS) (`2101.2.4`) by `chen_1335` (`MIT`).
- **Implementation**: Independent Rust client HUD, screen, living-entity, and item-decoration callback runtime (`mods/renderjs`).
- **License**: Distributed under the MIT License (`MIT`) in [`mods/renderjs/LICENSE`](mods/renderjs/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with `chen_1335`.

### 7. Bookshelf Compatibility Implementation (`mods/bookshelf/`)

- **Upstream Inspiration**: [Darkhax-Minecraft/Bookshelf](https://github.com/Darkhax-Minecraft/Bookshelf) by `Darkhax` (`LGPL-2.1-only`).
- **Implementation**: Independent Rust library helpers, creative-tab item tags, `bookshelf:fake_player` damage type, and localization files (`mods/bookshelf`).
- **License**: Distributed under GNU Lesser General Public License v2.1 only (`LGPL-2.1-only`) in [`mods/bookshelf/LICENSE`](mods/bookshelf/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with `Darkhax`.

### 8. Caelus API Compatibility Implementation (`mods/caelus/`)

- **Upstream Inspiration**: [illusivesoulworks/caelus](https://github.com/illusivesoulworks/caelus) (`7.0.1`) by `Illusive Soulworks` (`LGPL-3.0-or-later`).
- **Implementation**: Independent Rust `caelus:fall_flying` entity attribute API, `c:elytra` item tag, and localization files (`mods/caelus`) with zero binary assets or copied Java bytecode.
- **License**: Distributed under GNU Lesser General Public License v3.0 or later (`LGPL-3.0-or-later`) in [`mods/caelus/LICENSE`](mods/caelus/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with Illusive Soulworks.

### 9. MoreJS Compatibility Implementation (`mods/morejs/`)

- **Upstream Inspiration**: [AlmostReliable/morejs](https://github.com/AlmostReliable/morejs) (`0.16.0`) by `AlmostReliable` (`LGPL-3.0-only`).
- **Implementation**: Independent Rust KubeJS extension crate (`mods/morejs`) for villager trades, wandering traders, enchantment tables, brewing recipes, and structure events with zero binary assets or copied Java bytecode.
- **License**: Distributed under GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`) in [`mods/morejs/LICENSE`](mods/morejs/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with AlmostReliable.

### 10. AttributeFix Compatibility Implementation (`mods/attributefix/`)

- **Upstream Inspiration**: [Darkhax-Minecraft/AttributeFix](https://github.com/Darkhax-Minecraft/AttributeFix) (`21.1.3`) by `Darkhax` (`LGPL-2.1-only`).
- **Implementation**: Independent Rust configurable attribute range extension registry (`mods/attributefix`) with zero binary assets or copied Java bytecode.
- **License**: Distributed under GNU Lesser General Public License v2.1 only (`LGPL-2.1-only`) in [`mods/attributefix/LICENSE`](mods/attributefix/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with `Darkhax`.

### 11. Horizon SDK Reference (Build-Time Dependency Only)

- This repository does not vendor Horizon engine source code. Builds and CI link against the official public [`horizon-rust/horizon`](https://github.com/horizon-rust/horizon) repository at the pinned commit specified in each `horizon-mod.toml`.
