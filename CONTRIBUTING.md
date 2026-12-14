# Contributing to Swan API & Horizon Modpack Runtime Suite

Thank you for helping improve Horizon's open-source native modding ecosystem!

## Core Principles

1. **Official Horizon Compatibility Only**: Changes must target official, unmodified Horizon releases (`horizon-mod-api` and official native mixins). Do not require engine patches or private SDK forks.
2. **Clean-Room & Asset Policy**: Never commit copyrighted third-party textures, sounds, models, JAR archives, or proprietary modpack files (such as CurseForge/FTB pack scripts or worlds). Tests must use minimal synthetic fixtures.
3. **Explicit License Boundaries**:
   - Contributions to `mods/swan-api` (Rust source) and `tools/` are dual-licensed under `MIT OR Apache-2.0`.
   - Contributions to `mods/kubejs` are licensed under `LGPL-3.0-only`.
   - Contributions to `mods/jei` are licensed under `MIT`.
4. **Minimal, Verified Changes**: Every bug fix or new KubeJS syntax feature should include a focused unit test verifying both the expected behavior and failure/rejection boundaries.

## Local Development & Testing

```bash
# Clone the pinned official Horizon checkout once
git clone --filter=blob:none --no-checkout https://github.com/horizon-rust/horizon.git .horizon-sdk
git -C .horizon-sdk checkout 11cd4438f756aa5ed1fb90802dfde0cf7a9e38be

# Run all tests (swan-api, jei, kubejs default + --features jei)
python tools/run_tests.py --horizon-sdk .horizon-sdk
```

## Pull Request Checklist

- [ ] `cargo test` passes for all modified crates (including `--features jei` for `kubejs`).
- [ ] No hardcoded local paths, credentials, personal UUIDs, or copyrighted third-party assets.
- [ ] Native mixin targets/fingerprints match the pinned Horizon commit in `horizon-mod.toml`.
- [ ] Documentation or inline comments updated for any public API or behavior change.
