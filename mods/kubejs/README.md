# KubeJS for Horizon (Rust Native Port)

> **Disclaimer:** This is an unofficial, clean-room Rust implementation compatible with KubeJS scripts for the [Horizon](https://github.com/horizon-rust/horizon) engine. It is not affiliated with or endorsed by KubeJS-MC or LatvianModder.

## Overview

`mods/kubejs` parses and compiles compatible KubeJS scripts (`startup_scripts/`, `server_scripts/`, `client_scripts/`) directly into Horizon data packs, recipe tables, tag overlays, and native Rust event handlers—with **no JVM and no embedded JavaScript runtime**.

### Supported Capabilities

- Static JavaScript lexer, parser, callback runtime, local/global evaluation, function declarations, array/object iteration, and pure helper evaluation (`src/recipes/`)
- Recipe addition, removal (`event.remove`), replacement, output filters, custom recipe schemas, generic `recipe_providers` & `IngredientProvider` traits, and cooking/crafting builders
- Item, block, fluid, and custom registry tag editing with server reload layering
- Startup block, item, and fluid registrations (`startup_blocks`, `startup_items`, `startup_fluids`) and item property/name language overlays (`item-name-languages`)
- Server/client script bindings, event priority ordering, game stages, persistent data codec, chest menu helpers, and remote stage visibility
- Optional JEI viewer integration (`--features jei`)

## License

Licensed under the **GNU Lesser General Public License v3.0 only (`LGPL-3.0-only`)** in alignment with upstream [KubeJS-MC/KubeJS](https://github.com/KubeJS-MC/KubeJS). See [`LICENSE`](LICENSE).
