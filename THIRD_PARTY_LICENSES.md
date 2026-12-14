# Third-Party Licenses and Attributions

This repository contains original Rust implementations and tooling written for the official Horizon engine. Where compatibility data or upstream project alignment applies, the relevant licenses and attributions are documented below.

## 1. NeoForge Common Tags (`mods/swan-api/data/c/`)

- **Origin**: Compatible convention tag definitions (`c:*`) derived from NeoForge `21.1.268` ([neoforged/NeoForge](https://github.com/neoforged/NeoForge)).
- **License**: GNU Lesser General Public License v2.1 only (`LGPL-2.1-only`).
- **License Text**: [`mods/swan-api/data/c/LICENSE-LGPL-2.1`](mods/swan-api/data/c/LICENSE-LGPL-2.1).

## 2. KubeJS Compatibility Implementation (`mods/kubejs/`)

- **Upstream Inspiration**: [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS) (licensed under `LGPL-3.0-only`).
- **Implementation**: Independent Rust parser, recipe/tag compiler, and native Horizon runtime (`mods/kubejs`) with zero copied Java bytecode or copyrighted assets.
- **License**: Distributed under GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`) in [`mods/kubejs/LICENSE`](mods/kubejs/LICENSE) to maintain full license compatibility with upstream KubeJS.
- **Affiliation**: Unofficial independent project; not affiliated with KubeJS-MC or LatvianModder.

## 3. JEI Compatibility Implementation (`mods/jei/`)

- **Upstream Inspiration**: [mezz/JustEnoughItems](https://github.com/mezz/JustEnoughItems) (licensed under `MIT`).
- **Implementation**: Independent Rust client overlay, search index, and plugin registry (`mods/jei`) with zero copied Java code or textures.
- **License**: Distributed under the MIT License in [`mods/jei/LICENSE`](mods/jei/LICENSE).
- **Affiliation**: Unofficial independent project; not affiliated with mezz or JustEnoughItems.

## 4. Horizon SDK Reference (Build-Time Dependency Only)

- This repository does not vendor Horizon engine source code. Builds and CI link against the official public [`horizon-rust/horizon`](https://github.com/horizon-rust/horizon) repository at the pinned commit specified in each `horizon-mod.toml`.
