# Security Policy

## Scope

Swan API, KubeJS, and JEI run as native Rust modules inside Horizon clients and dedicated servers. Security-relevant issues include:

- Path traversal or arbitrary file read/write when loading `kubejs/` scripts, config files, or data packs
- Denial-of-service (unbounded recursion, panics, or memory exhaustion) when parsing untrusted script or network inputs
- Permission/authority bypasses in multiplayer server commands, placement/respawn hooks, or join-time payload synchronization
- Unsafe memory or FFI/mixin invariant violations across native hook boundaries

## Supported Versions

| Crate | Supported Version | Horizon Pin |
|---|---|---|
| `swan-api` | `0.1.x` | `11cd4438` (Game `26.3`, API `0.2`) |
| `kubejs` | `0.1.x` | `11cd4438` (Game `26.3`, API `0.2`) |
| `jei` | `0.1.x` | `11cd4438` (Game `26.3`, API `0.2`) |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for unpatched security vulnerabilities.

Instead, use **GitHub Private Vulnerability Reporting** (under the repository's **Security → Advisories → Report a vulnerability** tab) and include:

1. Affected crate and version
2. Minimal reproduction steps or test fixture
3. Impact assessment (client, dedicated server, or multiplayer privilege boundary)

We aim to acknowledge reports within 72 hours and coordinate a fix and advisory before public disclosure.
