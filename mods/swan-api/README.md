# Swan API 0.1.15

This unit targets the official, unmodified game `11cd4438f756aa5ed1fb90802dfde0cf7a9e38be` and mixins `e59da9094f0c2fdda6c627fe9eff22dec6a906f0`.
It owns the exclusive `use_hand` OVERWRITE, transaction support modules
and the named potion hooks. It requires no engine patch or private SDK.

## Dedicated respawn

Register a readiness function with `respawn::register` and supply the destination through `player_respawn_position`. Report ready only when the active world has a destination. Clear world state on server stop. Without an active provider the stock sequence runs.

On the dedicated server the pinned guest respawn overwrite resolves the player's previous spawn before cloning and sending the first respawn. The event can replace the destination without losing the original spawn-copy decision. Bed and anchor checks require resident columns and the world spawn search also waits for lighting. Resolve the anchor once because a successful lookup can consume a charge.

## Assisted placement

An item can offer a destination and its expected and proposed states during
`on_item_use_first`. Return Pass to leave the decision to the host. An explicit
item result takes precedence. Requests expire at the end of that callback.
Event listeners use `assisted::is_assisted(pos)` during the placement event
to distinguish helper placement from ordinary clicks against air.

## Initial load conditions

`load_world_rest` gives `initial_sources` an unregistered `LoadConditions::new(inventory)`,
so mod conditions such as `sophisticatedcore:item_enabled` are unknown to the first
recipe load. A `WRAP_OPERATION` on `content_root_with_conditions` keeps the registered
table for the root it built, only when the root is unique to that build (content plus
registered handlers). A cancellable `initial_sources` HEAD adopts it only for that exact
root and only over the stock bare view with the same mod list and flags.
`preload_sync_data` adds the same table to its vanilla
view. A failed, code-only or handler-less build retires the entry. Answers come from the
registered handlers; nothing is allowed or removed here.

## Recipe sources

Consumers depend on `swan_api = "^0.1.15"` and call `recipe_sources::register`
once per owner during startup. Handlers edit the selected rows in registration
order after conditions and filters, before ingredient resolution. Duplicate
owners return an error. A cache hit reuses the resolved recipes. Reload edits
belong to a private candidate until the game commits it.

The registration lock is released before callbacks. The server keeps its
single-builder cache lock during a shared build. Never wait for another load
from a handler. Same-thread recursive loads return an error.

## Named potions

Feature mods call `potions::register(holder, (effect, ticks, amplifier))`
during registration and refuse conflicting definitions. The server and client
append the sorted holder names to the original potion ID table. The same
feature packages are required on both peers. The initial registration snapshot
predates these calls, so mapping happens when constructing the wire tables.

The API owns the pinned replacements for `cached_sync_data`,
`preload_sync_data`, `prepare_wire_reload`, `villager_client::builtin_registries`
and `Game::finish_drinking`. Drinking preserves the original stack and
puts the holder effect before the stack's custom effects. This path covers
drinking. Rendering, other potion consumers and the feature's mana pool
have separate integration requirements.

## Placement

`placement::register(PlacementProvider { id, item, block, accepts })` is called during the consuming mod's registration. Registration errors must refuse that provider; this crate does not depend on or name any consumer mod.
Identical `(id, item, block, accepts)` registration is idempotent (the predicate is compared with `std::ptr::fn_addr_eq`); different contents using the same ID are refused.
The native entry selects a unique provider by actual held item and predicate. Before the original placement, after cancellation is checked, the journal verifies the preview block and captures block/BE/player before-images. Only then does it call `arm()`.
No matching provider permits ordinary placement. Ambiguous selection, a poisoned registry or a failed stack conversion cancels with `use_failed=true` and `Ok(true)` before entering the original body, opening a journal, invoking feature callbacks or writing items/blocks.
The feature calls `active()` and reports `report(result.is_ok())` after its normal placement notice. Typed feature errors stay in the feature crate. Failure is sticky. Missing reports fail closed.

The copied stock body retains its branches, early returns and original return value. The only body changes are the receiver name and the journal gate/checked notice. A call-scoped native wrapper rolls back on errors or panic, and RAII removes nested call state. The original panic payload is resumed.
OVERWRITE is exclusive: another mod targeting `use_hand` must integrate through this owner rather than installing a second mixin on that function.

## Forge Energy Bridge & TOML Config Helpers

- `fe_bridge`: Generic Forge Energy (`FE`) capability bridge helpers for wiring block-entity energy storage and transfer onto `swan_api::energy`.
- `toml_config`: Shared TOML configuration parsing and validation helpers for native mods.
