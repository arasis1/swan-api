#!/usr/bin/env python3
"""Static pre-build / pre-commit cross-linter for Horizon 26.3 Rust mods.

Usage:
    python3 -B tools/lint_mod.py [mods/<id> ...] [--all] [--check-pack] [--forbid-token <token> ...]
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import sys
import tomllib
from collections import defaultdict
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
MODS_DIR = REPO_ROOT / "mods"

EXPECTED_API = "0.2"
EXPECTED_GAME = "26.3"
EXPECTED_HORIZON = "11cd4438f756aa5ed1fb90802dfde0cf7a9e38be"
EXPECTED_SDK_PATH = ".horizon/sdk/api/crates/horizon-mod-api"

VANILLA_RECIPE_TYPES = {
    "minecraft:crafting_shaped",
    "minecraft:crafting_shapeless",
    "minecraft:smelting",
    "minecraft:blasting",
    "minecraft:smoking",
    "minecraft:campfire_cooking",
    "minecraft:stonecutting",
    "minecraft:smithing_transform",
    "minecraft:smithing_trim",
    "minecraft:crafting_decorated_pot",
    "minecraft:crafting_transmute",
    "minecraft:crafting_special_armordye",
    "minecraft:crafting_special_bannerduplicate",
    "minecraft:crafting_special_bookcloning",
    "minecraft:crafting_special_firework_rocket",
    "minecraft:crafting_special_firework_star",
    "minecraft:crafting_special_firework_star_fade",
    "minecraft:crafting_special_mapcloning",
    "minecraft:crafting_special_mapextending",
    "minecraft:crafting_special_repairitem",
    "minecraft:crafting_special_shielddecoration",
    "minecraft:crafting_special_tippedarrow",
    "minecraft:crafting_special_suspiciousstew",
    "minecraft:crafting_special_shulkerboxcoloring",
}

BUILTIN_NEOFORGE_CONDITIONS = {
    "neoforge:mod_loaded",
    "neoforge:and",
    "neoforge:or",
    "neoforge:not",
    "neoforge:true",
    "neoforge:false",
    "neoforge:never",
    "neoforge:always",
    "neoforge:tag_empty",
    "neoforge:item_exists",
    "neoforge:fluid_exists",
}

GAME_LIFETIME_RE = re.compile(r"Game<'_>")
BARE_GAME_TY_RE = re.compile(r"(?:^|[^A-Za-z0-9_])Game(?![A-Za-z0-9_<])")
NS_ID_RE = re.compile(r'"([a-z0-9_.-]+:[a-z0-9_./-]+)"')


def rel(path: Path) -> str:
    try:
        return path.resolve().relative_to(REPO_ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def find_line(text: str, needle: str) -> int:
    for idx, line in enumerate(text.splitlines(), 1):
        if needle in line:
            return idx
    return 1


class LintReport:
    def __init__(self) -> None:
        self.errors: dict[str, list[str]] = defaultdict(list)
        self.warnings: dict[str, list[str]] = defaultdict(list)
        self.consumer_lines: list[str] = []

    def error(self, rule: str, loc: str, msg: str) -> None:
        self.errors[rule].append(f"{loc}: {msg}")

    def warn(self, rule: str, loc: str, msg: str) -> None:
        self.warnings[rule].append(f"{loc}: {msg}")

    @property
    def error_count(self) -> int:
        return sum(len(v) for v in self.errors.values())

    @property
    def warning_count(self) -> int:
        return sum(len(v) for v in self.warnings.values())


def resolve_mod_dirs(args: argparse.Namespace) -> list[Path]:
    dirs: list[Path] = []
    seen: set[Path] = set()
    if args.all:
        if MODS_DIR.is_dir():
            for child in sorted(MODS_DIR.iterdir()):
                if child.is_dir() and ((child / "horizon-mod.toml").is_file() or (child / "Cargo.toml").is_file()):
                    rp = child.resolve()
                    if rp not in seen:
                        seen.add(rp)
                        dirs.append(rp)
    for raw in args.mods:
        p = Path(raw)
        if not p.is_absolute():
            cand = (REPO_ROOT / p).resolve()
            if not cand.is_dir() and (MODS_DIR / p).is_dir():
                cand = (MODS_DIR / p).resolve()
        else:
            cand = p.resolve()
        if cand not in seen:
            seen.add(cand)
            dirs.append(cand)
    return dirs


def check_loot_node(node: Any, file_rel: str, path: str, report: LintReport) -> None:
    if isinstance(node, dict):
        if "conditions" in node:
            report.error(
                "loot-schema",
                f"{file_rel}:1",
                f"legacy 'conditions' array at {path or '$'} (use Horizon 26.3 single 'condition')",
            )
        if "condition" in node:
            val = node["condition"]
            if isinstance(val, list):
                report.error(
                    "loot-schema",
                    f"{file_rel}:1",
                    f"'condition' must be object or string, not list at {path or '$'}",
                )
            elif not isinstance(val, (dict, str)):
                report.error(
                    "loot-schema",
                    f"{file_rel}:1",
                    f"'condition' has invalid type {type(val).__name__} at {path or '$'}",
                )
        for k, v in node.items():
            check_loot_node(v, file_rel, f"{path}.{k}" if path else k, report)
    elif isinstance(node, list):
        for i, item in enumerate(node):
            check_loot_node(item, file_rel, f"{path}[{i}]", report)


_RUST_NOISE = re.compile(
    r'//[^\n]*|/\*.*?\*/|\br(#*)".*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'', re.S
)


def rust_consumers(path: str, text: str, found: dict[str, str],
                   swan_sources: dict[str, str] | None = None) -> None:
    """Local static candidates only. Keep one location per kind for queue summaries."""
    if re.search(r"/(?:tests?|[^/]+_tests?)(?:/|\.rs$)", path):
        found.setdefault("tests", path)
        return
    code = _RUST_NOISE.sub(lambda m: " " * len(m[0]), text)
    stack: list[int] = []
    ends: dict[int, int] = {}
    for brace in re.finditer(r"[{}]", code):
        if brace[0] == "{":
            stack.append(brace.start())
        elif stack:
            ends[stack.pop()] = brace.start()

    def location(pos: int) -> str:
        return f"{path}:{text.count(chr(10), 0, pos) + 1}"

    # Mask whole test items, including nested impls, without shifting offsets.
    tests = re.compile(r"#\s*\[\s*(?:cfg\s*\(\s*test\s*\)|test)\s*\][^;{]*[;{]")
    parts = []
    cursor = 0
    for test in tests.finditer(code):
        if test.start() < cursor:
            continue
        if "tests" not in found:
            found["tests"] = location(test.start())
        end = ends.get(test.end() - 1, test.end() - 1) + 1
        parts.extend((code[cursor:test.start()], " " * (end - test.start())))
        cursor = end
    code = "".join(parts) + code[cursor:]

    if swan_sources is not None and not re.search(r"#!\s*\[\s*cfg", code):
        # Keep the existing consumer signals independent of this stricter check.
        guarded = re.compile(r"#\s*\[\s*(?:cfg|cfg_attr|path)\b[^;{]*[;{]|\bmacro_rules!\s*\w+\s*\{")
        parts = []
        cursor = 0
        for item in guarded.finditer(code):
            if item.start() >= cursor:
                end = ends.get(item.end() - 1, item.end() - 1) + 1
                parts.extend((code[cursor:item.start()], " " * (end - item.start())))
                cursor = end
        swan_sources[path] = "".join(parts) + code[cursor:]

    methods = re.compile(r"\bfn\s+(\w+)\s*\([^{;]*\{")
    for impl in re.finditer(r"\bimpl\s+(?:\w+::)*Hooks\s+for\b[^{;]*\{", code):
        start = impl.end()
        stop = ends.get(start - 1, start)
        while method := methods.search(code, start, stop):
            end = ends.get(method.end() - 1, stop)
            body = code[method.end():end]
            start = end + 1
            name = method[1]
            site = f"Hooks::{name}@{location(method.start())}"
            if not body.strip(" \t\r\n;{}"):
                if name == "register":
                    found.setdefault("empty", site)
                continue
            kind = "register" if name == "register" else "hook"
            if "config" in name or "settings" in name:
                kind = "config"
            found.setdefault(kind, site)
            config = re.search(r"\b(register_toml_config|register_config|load_toml|parse_config_event)\s*\(", body)
            if config:
                found.setdefault("config", f"{site}->{config[1]}")
            call = re.search(r"\b((?:\w+::)+\w+)\s*\(", body)
            if call and not (config and call[1].endswith("::" + config[1])):
                found.setdefault("call", f"{site}->{call[1]}")
    api = re.search(r"\bpub\s+(?:fn|mod|trait|struct|enum|use)\s+(?!Mod\b)(\w+)", code)
    if api:
        found.setdefault("api", f"{api[1]}@{location(api.start())}")
    support = re.search(r"\bmod\s+(\w*support\w*)\s*[;{]", code)
    if support:
        found.setdefault("support", f"{support[1]}@{location(support.start())}")


def direct_swan_use(sources: dict[str, str]) -> str | None:
    """Follow ordinary mod declarations only. A loose source file may be test-only."""
    pending = [("src/lib.rs", "src")]
    while pending:
        path, base = pending.pop()
        code = sources.get(path, "")
        if re.search(r"\bmod\s+swan_api\b|\bas\s+swan_api\b|\buse\s+(?:\w+::)+swan_api\s*;", code):
            continue
        if re.search(r"(?<![\w:])(?:::)?swan_api\s*::\s*[\w{*]|"
                     r"\b(?:use|extern\s+crate)\s+swan_api(?:\s+as\b|\s*;)", code):
            return path
        for name in re.findall(r"\bmod\s+(\w+)\s*;", code):
            child = f"{base}/{name}"
            for candidate in (child + ".rs", child + "/mod.rs"):
                if candidate in sources:
                    pending.append((candidate, child))
    return None


def consumer_line(mod_id: str, found: dict[str, str]) -> str:
    primary = ("register", "config", "hook", "mixin", "data")
    tag = "consumer-evidence" if any(k in found for k in primary) else "consumer-review"
    fields = [f"[{tag}]", mod_id, "static-only", "external=unknown"]
    for key in (*primary, "call", "support", "api", "empty", "tests"):
        if key in found:
            fields.append(f"{key}={found[key]}")
    return " ".join(" ".join(fields).split())


def check_mod(
    mod_dir: Path,
    report: LintReport,
    mixin_records: list[dict[str, Any]],
    registered_ids: set[str],
    pack_recipes: list[tuple[str, Path, dict[str, Any]]],
    check_pack: bool,
    forbid_patterns: list[tuple[str, re.Pattern[str]]] = (),
) -> None:
    mod_rel = rel(mod_dir)
    if not mod_dir.is_dir():
        report.error("missing-dir", mod_rel, "mod directory does not exist")
        return

    # 1. Dirty directories
    for forbidden in ("target", ".horizon"):
        fdir = mod_dir / forbidden
        if fdir.exists():
            report.error("dirty-dir", rel(fdir), f"forbidden build/SDK directory inside mod: {forbidden}/")

    # 1b. horizon-mod.toml
    manifest_path = mod_dir / "horizon-mod.toml"
    manifest_data: dict[str, Any] = {}
    mod_id = mod_dir.name
    consumers: dict[str, str] = {}
    if not manifest_path.is_file():
        report.error("manifest-missing", rel(manifest_path), "missing horizon-mod.toml")
    else:
        raw_manifest = manifest_path.read_text(encoding="utf-8", errors="replace")
        try:
            manifest_data = tomllib.loads(raw_manifest)
        except tomllib.TOMLDecodeError as exc:
            report.error("manifest-parse", f"{rel(manifest_path)}:1", f"TOML parse error: {exc}")
        else:
            mod_id = str(manifest_data.get("id", mod_dir.name))
            api_val = manifest_data.get("api")
            if api_val != EXPECTED_API:
                ln = find_line(raw_manifest, "api")
                report.error("manifest-pin", f"{rel(manifest_path)}:{ln}", f"api={api_val!r} (expected {EXPECTED_API!r})")

            native = manifest_data.get("native")
            has_cargo = (mod_dir / "Cargo.toml").is_file()
            if native is None:
                if has_cargo:
                    report.error("manifest-pin", f"{rel(manifest_path)}:1", "missing [native] section")
            elif isinstance(native, dict):
                game_val = native.get("game")
                if game_val != EXPECTED_GAME:
                    ln = find_line(raw_manifest, "game")
                    report.error("manifest-pin", f"{rel(manifest_path)}:{ln}", f"native.game={game_val!r} (expected {EXPECTED_GAME!r})")
                horizon_val = native.get("horizon")
                if horizon_val != EXPECTED_HORIZON:
                    ln = find_line(raw_manifest, "horizon")
                    report.error(
                        "manifest-pin",
                        f"{rel(manifest_path)}:{ln}",
                        f"native.horizon={horizon_val!r} (expected {EXPECTED_HORIZON!r})",
                    )

                # Collect mixins
                for mx in native.get("mixin", []) or []:
                    if not isinstance(mx, dict):
                        continue
                    target = str(mx.get("target", ""))
                    kind = str(mx.get("kind", ""))
                    mx_id = str(mx.get("id", ""))
                    ln = find_line(raw_manifest, target) if target else 1
                    if target:
                        consumers.setdefault("mixin", f"{mx_id or kind}->{target}@horizon-mod.toml:{ln}")
                    mixin_records.append(
                        {
                            "mod_id": mod_id,
                            "file": rel(manifest_path),
                            "line": ln,
                            "id": mx_id,
                            "target": target,
                            "norm_target": GAME_LIFETIME_RE.sub("Game", target),
                            "kind": kind,
                            "bindings": mx.get("bindings", []) or [],
                        }
                    )

    # 1c. Cargo.toml SDK path
    cargo_path = mod_dir / "Cargo.toml"
    swan_sources: dict[str, str] | None = None
    if cargo_path.is_file():
        raw_cargo = cargo_path.read_text(encoding="utf-8", errors="replace")
        try:
            cargo_data = tomllib.loads(raw_cargo)
        except tomllib.TOMLDecodeError as exc:
            report.error("cargo-parse", f"{rel(cargo_path)}:1", f"TOML parse error: {exc}")
        else:
            deps = cargo_data.get("dependencies", {})
            # stock_dependencies.clean_dependencies removes this local edge.
            # Horizon regenerates it from the provider ID in horizon-mod.toml.
            declared = manifest_data.get("dependencies", {})
            lib = cargo_data.get("lib", {})
            if (isinstance(deps, dict) and isinstance(declared, dict) and "swan_api" not in declared
                    and isinstance(manifest_data.get("native"), dict)
                    and isinstance(lib, dict) and lib.get("path", "src/lib.rs") == "src/lib.rs"):
                for key in ("swan_api", "swan-api"):
                    dep = deps.get(key)
                    if (isinstance(dep, dict) and dep.get("package", key) == "swan-api"
                            and dep.get("path") == "../swan-api" and dep.get("optional", False) is False):
                        swan_sources = {}
            if isinstance(deps, dict) and "horizon-mod-api" in deps:
                spec = deps["horizon-mod-api"]
                sdk_path = spec.get("path") if isinstance(spec, dict) else None
                if sdk_path != EXPECTED_SDK_PATH:
                    ln = find_line(raw_cargo, "horizon-mod-api")
                    report.error(
                        "cargo-sdk",
                        f"{rel(cargo_path)}:{ln}",
                        f"horizon-mod-api path={sdk_path!r} (expected {EXPECTED_SDK_PATH!r})",
                    )

    # 2. Loot tables: data/*/loot_table/**/*.json
    data_dir = mod_dir / "data"
    if data_dir.is_dir():
        for ns_dir in sorted(data_dir.iterdir()):
            if not ns_dir.is_dir():
                continue
            lt_dir = ns_dir / "loot_table"
            if "data" not in consumers:
                registration = next((p for p in (ns_dir / "horizon").glob("*/**/*.json") if p.is_file()), None)
                if registration:
                    consumers["data"] = registration.relative_to(mod_dir).as_posix()
            if lt_dir.is_dir():
                for jf in sorted(lt_dir.rglob("*.json")):
                    try:
                        obj = json.loads(jf.read_text(encoding="utf-8"))
                    except (OSError, json.JSONDecodeError) as exc:
                        report.error("loot-schema", f"{rel(jf)}:1", f"invalid JSON: {exc}")
                        continue
                    check_loot_node(obj, rel(jf), "", report)

            # Collect recipes for --check-pack
            if check_pack:
                for rsub in ("recipe", "recipes"):
                    rdir = ns_dir / rsub
                    if rdir.is_dir():
                        for jf in sorted(rdir.rglob("*.json")):
                            try:
                                obj = json.loads(jf.read_text(encoding="utf-8"))
                            except (OSError, json.JSONDecodeError) as exc:
                                report.error("pack-recipe-json", f"{rel(jf)}:1", f"invalid JSON: {exc}")
                                continue
                            if isinstance(obj, dict):
                                pack_recipes.append((mod_id, jf, obj))

    # 3. Optional forbidden-token check in src/ (+ collect registered IDs if --check-pack)
    src_dir = mod_dir / "src"
    if src_dir.is_dir():
        for rs_file in sorted(src_dir.rglob("*.rs")):
            text = rs_file.read_text(encoding="utf-8", errors="replace")
            rs_rel = rel(rs_file)
            rust_consumers(rs_file.relative_to(mod_dir).as_posix(), text, consumers, swan_sources)
            if forbid_patterns:
                for idx, line in enumerate(text.splitlines(), 1):
                    for label, pat in forbid_patterns:
                        if pat.search(line):
                            report.error("pack-leak", f"{rs_rel}:{idx}", f"forbidden token '{label}'")
            if check_pack:
                for m in NS_ID_RE.finditer(text):
                    registered_ids.add(m.group(1))

    if swan_sources and (site := direct_swan_use(swan_sources)):
        report.error("swan-dependency", rel(manifest_path),
                     f"{site} uses local ../swan-api but [dependencies] is missing swan_api "
                     "with a helper-compatible version")

    # 5. Check registrations independently of generated item definitions.
    assets_dir = mod_dir / "assets"
    if assets_dir.is_dir():
        for ns_dir in sorted(assets_dir.iterdir()):
            if not ns_dir.is_dir():
                continue
            if (ns_dir / "models" / "item").is_dir():
                check_item_models(mod_dir, ns_dir.name, report)
    report.consumer_lines.append(consumer_line(mod_id, consumers))


# Load the sibling even for spec_from_file_location users without tools on sys.path.
_spec = importlib.util.spec_from_file_location(
    "scaffold_mod_from_jar", Path(__file__).with_name("scaffold_mod_from_jar.py")
)
assert _spec and _spec.loader
_scaffold = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_scaffold)


def check_item_models(mod_dir: Path, ns: str, report: LintReport) -> None:
    assets = mod_dir / "assets" / ns
    data = mod_dir / "data" / ns
    paths = (
        f.relative_to(mod_dir).as_posix()
        for root in (assets / "models/item", assets / "blockstates", assets / "lang",
                     assets / "items", data / "recipe", data / "recipes",
                     data / "tags/item", data / "tags/items")
        for f in root.rglob("*.json")
    )
    supported, internal, unresolved = _scaffold.classify_item_models(
        ns, paths, lambda path: (mod_dir / path).read_bytes()
    )
    for name in sorted(supported | internal | unresolved):
        model = assets / "models/item" / f"{name}.json"
        definition = assets / "items" / f"{name}.json"
        registration = data / "horizon/item" / f"{name}.json"
        if name in internal:
            # A shared model can also be a real item. Flag for review, never delete it.
            if registration.is_file() or definition.is_file():
                report.warn("internal-item-registration",
                            rel(registration if registration.is_file() else definition),
                            f"{ns}:{name} referenced as a render model without independent item evidence")
        elif (name in supported or registration.is_file()) and not definition.is_file():
            report.warn("missing-item-def", rel(model), f"missing corresponding {rel(definition)}")


def check_mixins(mixin_records: list[dict[str, Any]], report: LintReport) -> None:
    by_norm: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for rec in mixin_records:
        if rec["target"]:
            by_norm[rec["norm_target"]].append(rec)

    for norm_target, recs in sorted(by_norm.items()):
        # Duplicate OVERWRITE targets
        overwrites = [r for r in recs if r["kind"].upper() == "OVERWRITE"]
        if len(overwrites) > 1:
            first = overwrites[0]
            for dup in overwrites[1:]:
                report.error(
                    "mixin-overwrite-dup",
                    f"{dup['file']}:{dup['line']}",
                    f"duplicate OVERWRITE on {norm_target} (also in {first['file']}:{first['line']})",
                )

        # Game<'_> vs Game mismatch across shared targets
        raw_targets = {r["target"] for r in recs}
        if len(raw_targets) > 1:
            sigs = ", ".join(sorted(raw_targets))
            for r in recs:
                report.error(
                    "mixin-sig-mismatch",
                    f"{r['file']}:{r['line']}",
                    f"Game<'_> vs Game target mismatch across shared target: {sigs}",
                )

        # Check binding receiver type mismatch against target Game<'_>
        for r in recs:
            target_has_lt = "Game<'_>" in r["target"]
            for b in r["bindings"]:
                if not isinstance(b, dict):
                    continue
                ty = str(b.get("ty", ""))
                val = str(b.get("value", ""))
                if val in ("self", "&mut *self", "&*self", "$receiver"):
                    if target_has_lt and BARE_GAME_TY_RE.search(ty) and "Game<'_>" not in ty:
                        report.error(
                            "mixin-sig-mismatch",
                            f"{r['file']}:{r['line']}",
                            f"mixin '{r['id']}' target uses Game<'_> but binding '{b.get('name')}' has bare Game ({ty})",
                        )


def extract_condition_types(node: Any, out: list[str]) -> None:
    if isinstance(node, dict):
        ctype = node.get("type")
        if isinstance(ctype, str):
            out.append(ctype)
        for k in ("values", "value", "conditions", "condition"):
            if k in node:
                extract_condition_types(node[k], out)
    elif isinstance(node, list):
        for item in node:
            extract_condition_types(item, out)


def check_pack_cross(
    pack_recipes: list[tuple[str, Path, dict[str, Any]]],
    registered_ids: set[str],
    report: LintReport,
) -> None:
    for _mod_id, jf, obj in pack_recipes:
        jf_rel = rel(jf)
        rtype = obj.get("type")
        if isinstance(rtype, str):
            norm_rt = rtype if ":" in rtype else f"minecraft:{rtype}"
            if norm_rt not in VANILLA_RECIPE_TYPES and norm_rt not in registered_ids:
                report.error(
                    "pack-recipe-type",
                    f"{jf_rel}:1",
                    f"unregistered recipe type '{norm_rt}'",
                )
        for cond_key in ("neoforge:conditions", "conditions"):
            if cond_key in obj:
                ctypes: list[str] = []
                extract_condition_types(obj[cond_key], ctypes)
                for ct in ctypes:
                    if ct not in BUILTIN_NEOFORGE_CONDITIONS and ct not in registered_ids:
                        report.error(
                            "pack-condition-type",
                            f"{jf_rel}:1",
                            f"unregistered condition type '{ct}'",
                        )


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Static pre-build / pre-commit cross-linter for Horizon 26.3 mods."
    )
    parser.add_argument("mods", nargs="*", help="Mod directories (e.g. mods/swan-api)")
    parser.add_argument("--all", action="store_true", help="Scan all mods under mods/")
    parser.add_argument(
        "--check-pack",
        action="store_true",
        help="Cross-check recipe 'type' serializers and 'neoforge:conditions' across scanned mods",
    )
    parser.add_argument(
        "--forbid-token",
        action="append",
        default=[],
        help="Optional case-insensitive token to forbid in src/**/*.rs (repeatable)",
    )
    args = parser.parse_args(argv)
    forbid_patterns = [(tok, re.compile(re.escape(tok), re.IGNORECASE)) for tok in args.forbid_token]

    mod_dirs = resolve_mod_dirs(args)
    if not mod_dirs:
        parser.print_usage(sys.stderr)
        print("lint_mod: specify one or more mod paths or --all", file=sys.stderr)
        return 2

    report = LintReport()
    mixin_records: list[dict[str, Any]] = []
    registered_ids: set[str] = set()
    pack_recipes: list[tuple[str, Path, dict[str, Any]]] = []

    for mod_dir in mod_dirs:
        check_mod(mod_dir, report, mixin_records, registered_ids, pack_recipes, args.check_pack, forbid_patterns)

    check_mixins(mixin_records, report)
    if args.check_pack:
        check_pack_cross(pack_recipes, registered_ids, report)

    # Compact grouped output
    for line in report.consumer_lines:
        print(line)
    for rule in sorted(report.errors):
        items = report.errors[rule]
        print(f"[ERROR:{rule}] ({len(items)})")
        for line in items:
            print(f"  {line}")

    for rule in sorted(report.warnings):
        items = report.warnings[rule]
        print(f"[WARN:{rule}] ({len(items)})")
        for line in items:
            print(f"  {line}")

    status = "PASS" if report.error_count == 0 else "FAIL"
    print(
        f"lint_mod: {status} ({len(mod_dirs)} mods, {report.error_count} errors, {report.warning_count} warnings)"
    )
    return 0 if report.error_count == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
