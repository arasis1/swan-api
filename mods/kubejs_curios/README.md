# KubeJSCurios for Horizon (Rust Native Port)

> **Disclaimer:** This is an unofficial, clean-room Rust implementation for the [Horizon](https://github.com/horizon-rust/horizon) engine inspired by KubeJSCurios (author: zhaiji). It is not affiliated with or endorsed by the upstream author.

## Overview

`mods/kubejs_curios` bridges `mods/kubejs` and `mods/curios`, enabling KubeJS scripts to attach Curios capabilities to items (`attachCuriosCapability`), inspect equipped curios, and register server-side `canEquip`, `canUnequip`, `drops`, and `dropRules` callbacks without a JVM or JavaScript runtime.

## License

Licensed under the **MIT License** in alignment with upstream KubeJSCurios. See [`LICENSE`](LICENSE).
