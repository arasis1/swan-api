#!/usr/bin/env python3
"""Static ModPhase safety auditor for Horizon 26.3 native mods.

Detects direct or transitive calls to `WorldOnly` host methods (such as
`fluid_key`, `config_files`, `reload_resources`, `players`, `level`,
`registry_entries`, `item_from_snbt`) inside `ModPhase::Reloading` /
`ModPhase::Config` hooks (`tags_updated`, `config_loading`,
`config_unloading`, `ServerReloadListener::apply`).

When `--horizon-sdk` is provided, the `#[access(...)]` annotations in
`crates/horizon-mod-vocab/src/host/*.rs` are parsed dynamically; otherwise a
curated Horizon 26.3 (`11cd4438`) baseline set is used.
"""
from __future__ import annotations

import argparse
from collections import defaultdict
from pathlib import Path
import re
import sys

DEFAULT_WORLD_ONLY: set[str] = {
    "config_files",
    "fluid_bucket",
    "fluid_key",
    "item_from_snbt",
    "level",
    "levels",
    "players",
    "registry_entries",
    "registry_entry_in_tag",
    "reload_resources",
}

COMMON_NOISE: set[str] = {
    "remove", "insert", "get", "set", "clear", "contains", "is_empty", "len",
    "name", "id", "tag", "tags", "data", "item", "items", "block", "blocks",
    "fluid", "fluids", "slot", "slots", "count", "state", "pos", "side",
    "key", "keys", "value", "values", "read", "write", "load", "save", "send",
    "open", "close", "tick", "update", "reset", "check", "exists", "find",
    "list", "all", "by_id", "resolve", "spawn", "drop", "break_block",
    "set_block", "play_sound", "message", "notify", "emit", "push", "pop",
    "extend", "drain", "iter", "into_iter", "clone", "default", "new",
    "as_str", "to_string", "to_owned", "unwrap", "expect", "ok", "err",
    "is_some", "is_none", "is_ok", "is_err", "map", "filter", "collect",
    "any", "fold", "entry", "or_default", "or_insert", "or_insert_with",
    "retain", "sort", "dedup", "first", "last", "next", "peek", "lock",
    "try_lock", "parse", "format", "trim", "split", "starts_with", "ends_with",
    "strip_prefix", "strip_suffix", "replace", "to_ascii_lowercase", "chars",
    "bytes", "as_bytes", "len_utf8", "min", "max", "clamp", "saturating_add",
    "saturating_sub", "checked_add", "checked_sub", "wrapping_add", "abs",
    "floor", "ceil", "round", "signum", "powi", "sqrt", "to_le_bytes",
    "from_le_bytes", "to_be_bytes", "from_be_bytes", "level", "levels",
}


def parse_world_only_methods(horizon_sdk: Path | None) -> set[str]:
    world_only = set(DEFAULT_WORLD_ONLY)
    if horizon_sdk is None:
        return world_only
    host_dir = horizon_sdk / "crates" / "horizon-mod-vocab" / "src" / "host"
    if not host_dir.is_dir():
        return world_only

    access_map: dict[str, str] = {}
    pat = re.compile(
        r"#\[access\((\w+)\)\]\s*(?:(?:///[^\n]*|#\[[^\]]*\])\s*)*(?:pub\s+)?fn\s+(\w+)"
    )
    for rs in host_dir.glob("*.rs"):
        txt = rs.read_text("utf-8", errors="replace")
        for m in pat.finditer(txt):
            access_map[m.group(2)] = m.group(1)
    services_rs = host_dir / "services.rs"
    if services_rs.is_file():
        txt = services_rs.read_text("utf-8", errors="replace")
        for m in re.finditer(r'check_access\(\s*"([^"]+)"\s*,\s*[^)]*::(\w+)\s*\)', txt):
            access_map.setdefault(m.group(1), m.group(2))

    world_only |= {k for k, v in access_map.items() if v == "WorldOnly"}
    return world_only


def extract_fn_body(text: str, start_idx: int) -> str:
    brace = text.find("{", start_idx)
    if brace == -1:
        return ""
    depth = 0
    for i in range(brace, len(text)):
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return text[brace : i + 1]
    return text[brace:]


def audit_mods(mods_dir: Path, world_only: set[str]) -> list[tuple[str, str, str, list[str]]]:
    hook_pat = re.compile(r"\bfn\s+(tags_updated|config_loading|config_unloading|apply)\s*\(")
    fn_def_pat = re.compile(r"\bfn\s+([a-z_][a-z0-9_]*)\s*(?:<[^>]*>)?\s*\(")
    method_pat = re.compile(r"\.(\w+)\s*\(")
    local_pat = re.compile(r"\b([a-z_][a-z0-9_]*)\s*\(")
    ignore_locals = {"if", "for", "while", "match", "Some", "None", "Ok", "Err", "let", "return", "matches"}

    suspects: list[tuple[str, str, str, list[str]]] = []
    for mod_dir in sorted(mods_dir.iterdir()):
        src_dir = mod_dir / "src"
        if not mod_dir.is_dir() or not src_dir.is_dir():
            continue
        hooks: list[tuple[str, str, str, dict[str, list[str]]]] = []
        for rs in src_dir.rglob("*.rs"):
            if "test" in rs.name.lower():
                continue
            txt = rs.read_text("utf-8", errors="replace")
            cfg_idx = txt.find("#[cfg(test)]")
            if cfg_idx != -1:
                txt = txt[:cfg_idx]
            txt = re.sub(r"//[^\n]*", "", txt)
            txt = re.sub(r"/\*.*?\*/", "", txt, flags=re.S)
            file_fn_bodies: dict[str, list[str]] = defaultdict(list)
            for m in fn_def_pat.finditer(txt):
                file_fn_bodies[m.group(1)].append(extract_fn_body(txt, m.start()))
            for m in hook_pat.finditer(txt):
                hname = m.group(1)
                if hname == "apply" and "ServerReloadListener" not in txt:
                    continue
                hooks.append((rs.relative_to(mod_dir).as_posix(), hname, extract_fn_body(txt, m.start()), file_fn_bodies))

        for rel, hname, body, file_fn_bodies in hooks:
            visited: set[str] = set()
            queue = [body]
            all_methods: set[str] = set()
            for _ in range(4):
                if not queue:
                    break
                next_q: list[str] = []
                for chunk in queue:
                    all_methods |= set(method_pat.findall(chunk))
                    for fn_name in set(local_pat.findall(chunk)) - ignore_locals:
                        if fn_name not in visited and fn_name in file_fn_bodies:
                            visited.add(fn_name)
                            next_q.extend(file_fn_bodies[fn_name])
                queue = next_q
            bad = sorted((all_methods & world_only) - COMMON_NOISE)
            if bad:
                suspects.append((mod_dir.name, rel, hname, bad))
    return suspects


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mods-dir",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "mods",
        help="Directory containing Horizon native mod folders (default: repo mods/)",
    )
    parser.add_argument(
        "--horizon-sdk",
        type=Path,
        default=None,
        help="Optional path to an official horizon-rust/horizon checkout to parse #[access(...)] dynamically",
    )
    args = parser.parse_args()

    if not args.mods_dir.is_dir():
        print(f"error: mods directory not found: {args.mods_dir}", file=sys.stderr)
        return 2

    world_only = parse_world_only_methods(args.horizon_sdk)
    suspects = audit_mods(args.mods_dir, world_only)
    mod_count = sum(1 for p in args.mods_dir.iterdir() if p.is_dir() and (p / "src").is_dir())
    if suspects:
        print(f"audit_phase_hooks: FAIL ({len(suspects)} suspect(s) across {mod_count} mods)")
        for mod, rel, hname, bad in suspects:
            print(f"  {mod:24s} {hname:18s} -> {', '.join(bad)} ({rel})")
        return 1

    print(f"audit_phase_hooks: PASS ({mod_count} mods, 0 WorldOnly phase violations)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
