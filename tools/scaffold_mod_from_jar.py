#!/usr/bin/env python3
"""Reusable, pack-agnostic NeoForge 1.21.1 JAR -> Horizon 26.3 mod scaffolder & summarizer.

Generates a ready-to-implement Horizon 26.3 (11cd4438) mod crate skeleton from an upstream
NeoForge 1.21.1 JAR plus a compact `summary.json` (<= 8 KB typical) so Rust workers can
implement behavior without burning tokens on repetitive JAR/JSON extraction.
"""

from __future__ import annotations

import argparse
import json
import os
import posixpath
import re
import sys
import tomllib
import zipfile
from collections.abc import Callable, Iterable
from collections import defaultdict
from pathlib import Path
from typing import Any

HORIZON_GAME_VERSION = "26.3"
HORIZON_API_VERSION = "0.2"
HORIZON_COMMIT = "11cd4438f756aa5ed1fb90802dfde0cf7a9e38be"
HORIZON_MIXINS_COMMIT = "e59da9094f0c2fdda6c627fe9eff22dec6a906f0"

STANDARD_DATA_DIRS = {
    "recipe",
    "recipes",
    "loot_table",
    "loot_tables",
    "tags",
    "advancement",
    "advancements",
    "horizon",
}

TAG_DIR_NORMALIZATION = {
    "blocks": "block",
    "items": "item",
    "fluids": "fluid",
    "entity_types": "entity_type",
    "game_events": "game_event",
    "worldgen/biomes": "worldgen/biome",
}

ALLOWED_ASSET_ROOTS = {
    "blockstates",
    "models",
    "textures",
    "lang",
    "sounds",
    "items",
}


# ---------------------------------------------------------------------------
# Metadata parsing
# ---------------------------------------------------------------------------


def _parse_manifest_version(zf: zipfile.ZipFile) -> str | None:
    try:
        raw = zf.read("META-INF/MANIFEST.MF").decode("utf-8", errors="replace")
    except KeyError:
        return None
    # Unfold RFC-style continuation lines
    unfolded = re.sub(r"\r?\n ", "", raw)
    for key in ("Implementation-Version", "Specification-Version", "Bundle-Version"):
        m = re.search(rf"^{key}\s*:\s*(.+)$", unfolded, re.MULTILINE)
        if m:
            val = m.group(1).strip()
            if val and not val.startswith("${"):
                return val
    return None


def _version_from_jar_name(jar_path: Path) -> str:
    stem = jar_path.stem
    m = re.search(r"(\d+\.\d+(?:\.\d+)*(?:[+-][A-Za-z0-9._-]+)?)", stem)
    return m.group(1) if m else "0.1.0"


def _to_semver(version: str) -> str:
    m = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", version or "")
    if not m:
        return "0.1.0"
    major, minor, patch = m.group(1), m.group(2), m.group(3) or "0"
    return f"{int(major)}.{int(minor)}.{int(patch)}"


def _fallback_parse_mods_toml(text: str) -> dict[str, Any]:
    """Minimal fallback parser if upstream mods.toml has non-strict TOML syntax."""
    data: dict[str, Any] = {}
    for key in ("license",):
        m = re.search(rf'^{key}\s*=\s*"([^"]*)"', text, re.MULTILINE)
        if m:
            data[key] = m.group(1)
    mod: dict[str, Any] = {}
    for key in ("modId", "version", "displayName", "authors"):
        m = re.search(rf'^{key}\s*=\s*"([^"]*)"', text, re.MULTILINE)
        if m:
            mod[key] = m.group(1)
    if mod:
        data["mods"] = [mod]
    return data


def parse_jar_metadata(zf: zipfile.ZipFile, jar_path: Path, requested_modid: str | None) -> dict[str, Any]:
    toml_text = None
    for candidate in ("META-INF/neoforge.mods.toml", "META-INF/mods.toml"):
        if candidate in zf.namelist():
            toml_text = zf.read(candidate).decode("utf-8", errors="replace")
            break

    parsed: dict[str, Any] = {}
    if toml_text:
        try:
            parsed = tomllib.loads(toml_text)
        except tomllib.TOMLDecodeError:
            parsed = _fallback_parse_mods_toml(toml_text)

    mods_list = parsed.get("mods") or []
    chosen: dict[str, Any] = {}
    if requested_modid:
        for entry in mods_list:
            if entry.get("modId") == requested_modid:
                chosen = entry
                break
    if not chosen and mods_list:
        chosen = mods_list[0]

    modid = requested_modid or chosen.get("modId") or re.sub(r"[^a-z0-9_]", "_", jar_path.stem.lower())
    raw_version = str(chosen.get("version") or "").strip()
    if not raw_version or "${" in raw_version:
        raw_version = _parse_manifest_version(zf) or _version_from_jar_name(jar_path)

    license_str = str(parsed.get("license") or chosen.get("license") or "All Rights Reserved").strip()
    display_name = str(chosen.get("displayName") or modid).strip()
    raw_authors = chosen.get("authors") or ""
    if isinstance(raw_authors, list):
        authors = [str(a).strip() for a in raw_authors if str(a).strip()]
    else:
        authors = [a.strip() for a in re.split(r"[,&]", str(raw_authors)) if a.strip()]
    description = re.sub(r"\s+", " ", str(chosen.get("description") or "").strip())

    dependencies = parsed.get("dependencies", {})
    if isinstance(dependencies, dict):
        if not all(isinstance(rows, list) for rows in dependencies.values()):
            raise ValueError("expected [[dependencies.<modId>]] arrays of tables")
        deps_raw = dependencies.get(modid, [])
    elif isinstance(dependencies, list):
        # Flat entries name the dependency, not the mod that declares it.
        if dependencies and (
            len(mods_list) > 1 or (mods_list and chosen.get("modId") != modid)
            or (not mods_list and not requested_modid)
        ):
            raise ValueError(f"cannot assign flat [[dependencies]] unambiguously to {modid}")
        deps_raw = dependencies
    else:
        raise ValueError("expected [[dependencies.<modId>]] or [[dependencies]]")
    deps: list[dict[str, Any]] = []
    for index, d in enumerate(deps_raw):
        if not isinstance(d, dict):
            raise ValueError(f"dependencies for {modid}[{index}]: expected a table")
        dep_id = d.get("modId")
        if not isinstance(dep_id, str) or not dep_id.strip():
            raise ValueError(f"dependencies for {modid}[{index}]: expected a nonempty modId")
        if dep_id in ("neoforge", "minecraft", "forge"):
            continue
        for field, kind in (("type", str), ("mandatory", bool), ("versionRange", str), ("side", str)):
            if field in d and not isinstance(d[field], kind):
                raise ValueError(f"dependencies for {modid}[{index}]: invalid {field}")
        dep_type = d.get("type")
        if dep_type is None:
            dep_type = "required" if d.get("mandatory", False) else "optional"
        deps.append(
            {
                "modId": dep_id,
                "type": str(dep_type).lower(),
                "versionRange": str(d.get("versionRange") or "*"),
                "side": str(d.get("side") or "BOTH"),
            }
        )

    return {
        "modid": modid,
        "name": display_name,
        "version": _to_semver(raw_version),
        "upstream_version": raw_version,
        "license": license_str,
        "authors": authors,
        "description": description,
        "jar": jar_path.name,
        "deps": deps,
    }


# ---------------------------------------------------------------------------
# Horizon 26.3 Loot Table Converter & Validator
# Matches reference/horizon/crates/horizon-client/src/game/administration/
# functions/registry_graph/fields.rs and horizon-items/src/items.rs:2289-2363.
# ---------------------------------------------------------------------------


def _convert_predicate_263(pred: Any) -> Any:
    if isinstance(pred, str):
        return pred
    if not isinstance(pred, dict):
        return pred

    out = dict(pred)
    if "condition" in out and "type" not in out:
        out["type"] = out.pop("condition")
    elif "condition" in out and "type" in out:
        out.pop("condition")

    kind = out.get("type", "")
    short = kind.removeprefix("minecraft:")

    if short == "reference":
        # 26.3 represents named predicate references as bare strings
        name = out.get("name")
        if isinstance(name, str):
            return name

    if short == "alternative":
        out["type"] = "minecraft:any_of"
        short = "any_of"

    if short in ("all_of", "any_of") and isinstance(out.get("terms"), list):
        out["terms"] = [_convert_predicate_263(t) for t in out["terms"]]
    elif short == "inverted" and "term" in out:
        out["term"] = _convert_predicate_263(out["term"])

    return out


def _collapse_conditions_263(conds: Any) -> Any | None:
    if conds is None:
        return None
    if isinstance(conds, str):
        return conds
    if isinstance(conds, dict):
        return _convert_predicate_263(conds)
    if isinstance(conds, list):
        converted = [_convert_predicate_263(c) for c in conds if c is not None]
        if not converted:
            return None
        if len(converted) == 1:
            return converted[0]
        return {"type": "minecraft:all_of", "terms": converted}
    return conds


def _convert_modifier_263(mod: Any) -> Any:
    if isinstance(mod, str):
        return mod
    if isinstance(mod, list):
        return [_convert_modifier_263(m) for m in mod]
    if not isinstance(mod, dict):
        return mod

    out = dict(mod)
    if "function" in out and "type" not in out:
        out["type"] = out.pop("function")
    elif "function" in out and "type" in out:
        out.pop("function")

    if "conditions" in out:
        cond = _collapse_conditions_263(out.pop("conditions"))
        if cond is not None:
            out["condition"] = cond
    elif "condition" in out:
        cond = _collapse_conditions_263(out["condition"])
        if cond is not None:
            out["condition"] = cond
        else:
            out.pop("condition", None)

    short = str(out.get("type", "")).removeprefix("minecraft:")
    if short == "sequence" and isinstance(out.get("functions"), list):
        out["functions"] = [_convert_modifier_263(f) for f in out["functions"]]
    elif short == "filtered":
        if "modifier" in out and "on_pass" not in out:
            out["on_pass"] = _convert_modifier_263(out.pop("modifier"))
        if "on_pass" in out:
            out["on_pass"] = _convert_modifier_263(out["on_pass"])
        if "on_fail" in out:
            out["on_fail"] = _convert_modifier_263(out["on_fail"])
    elif short == "modify_contents" and "modifier" in out:
        out["modifier"] = _convert_modifier_263(out["modifier"])
    elif short == "set_contents" and isinstance(out.get("entries"), list):
        out["entries"] = [_convert_entry_263(e) for e in out["entries"]]
    elif short == "set_loot_table":
        if "name" in out and "loot_table_id" not in out:
            out["loot_table_id"] = out.pop("name")

    return out


def _convert_modifiers_field_263(funcs: Any) -> Any | None:
    if funcs is None:
        return None
    if isinstance(funcs, list):
        converted = [_convert_modifier_263(f) for f in funcs if f is not None]
        if not converted:
            return None
        if len(converted) == 1:
            return converted[0]
        return converted
    return _convert_modifier_263(funcs)


def _convert_entry_263(entry: Any) -> Any:
    if not isinstance(entry, dict):
        return entry
    out = dict(entry)
    if "conditions" in out:
        cond = _collapse_conditions_263(out.pop("conditions"))
        if cond is not None:
            out["condition"] = cond
    elif "condition" in out:
        cond = _collapse_conditions_263(out["condition"])
        if cond is not None:
            out["condition"] = cond
        else:
            out.pop("condition", None)

    if "functions" in out:
        mod = _convert_modifiers_field_263(out.pop("functions"))
        if mod is not None:
            out["modifier"] = mod
    elif "modifier" in out:
        mod = _convert_modifiers_field_263(out["modifier"])
        if mod is not None:
            out["modifier"] = mod
        else:
            out.pop("modifier", None)

    if isinstance(out.get("children"), list):
        out["children"] = [_convert_entry_263(c) for c in out["children"]]

    return out


def convert_loot_table_121_to_263(table: dict[str, Any]) -> dict[str, Any]:
    """Convert any MC 1.21.1 loot table JSON dict into Horizon 26.3 codec schema."""
    out = dict(table)
    if "functions" in out:
        mod = _convert_modifiers_field_263(out.pop("functions"))
        if mod is not None:
            out["modifier"] = mod
    elif "modifier" in out:
        mod = _convert_modifiers_field_263(out["modifier"])
        if mod is not None:
            out["modifier"] = mod
        else:
            out.pop("modifier", None)

    if isinstance(out.get("pools"), list):
        new_pools = []
        for pool in out["pools"]:
            if not isinstance(pool, dict):
                new_pools.append(pool)
                continue
            p = dict(pool)
            if "conditions" in p:
                cond = _collapse_conditions_263(p.pop("conditions"))
                if cond is not None:
                    p["condition"] = cond
            elif "condition" in p:
                cond = _collapse_conditions_263(p["condition"])
                if cond is not None:
                    p["condition"] = cond
                else:
                    p.pop("condition", None)

            if "functions" in p:
                mod = _convert_modifiers_field_263(p.pop("functions"))
                if mod is not None:
                    p["modifier"] = mod
            elif "modifier" in p:
                mod = _convert_modifiers_field_263(p["modifier"])
                if mod is not None:
                    p["modifier"] = mod
                else:
                    p.pop("modifier", None)

            if isinstance(p.get("entries"), list):
                p["entries"] = [_convert_entry_263(e) for e in p["entries"]]
            new_pools.append(p)
        out["pools"] = new_pools

    return out


def validate_loot_table_263(table: Any, path: str = "$") -> list[str]:
    """Validate a loot table JSON against Horizon 26.3 fields.rs rules."""
    errors: list[str] = []

    def check_predicate(val: Any, loc: str) -> None:
        if isinstance(val, str):
            return
        if isinstance(val, list):
            errors.append(f"{loc}: condition must be a predicate object or all_of, never a bare array")
            return
        if not isinstance(val, dict):
            errors.append(f"{loc}: predicate must be string or object, got {type(val).__name__}")
            return
        if "condition" in val:
            errors.append(f"{loc}: legacy key 'condition' present in predicate")
        kind = val.get("type")
        if not isinstance(kind, str) or not kind:
            errors.append(f"{loc}: missing string 'type' in predicate")
            return
        short = kind.removeprefix("minecraft:")
        if short == "reference":
            errors.append(f"{loc}: unknown predicate type minecraft:reference (must be string id)")
            return
        if short in ("all_of", "any_of"):
            terms = val.get("terms")
            if isinstance(terms, list):
                for idx, t in enumerate(terms):
                    check_predicate(t, f"{loc}.terms[{idx}]")
            else:
                errors.append(f"{loc}: {short} requires 'terms' array")
        elif short == "inverted":
            if "term" in val:
                check_predicate(val["term"], f"{loc}.term")
            else:
                errors.append(f"{loc}: inverted requires 'term'")

    def check_modifier(val: Any, loc: str) -> None:
        if isinstance(val, str):
            return
        if isinstance(val, list):
            for idx, m in enumerate(val):
                check_modifier(m, f"{loc}[{idx}]")
            return
        if not isinstance(val, dict):
            errors.append(f"{loc}: modifier must be string, object, or array")
            return
        if "function" in val:
            errors.append(f"{loc}: legacy key 'function' present in modifier")
        if "conditions" in val:
            errors.append(f"{loc}: legacy key 'conditions' present in modifier")
        kind = val.get("type")
        if not isinstance(kind, str) or not kind:
            errors.append(f"{loc}: missing string 'type' in modifier")
            return
        if "condition" in val:
            check_predicate(val["condition"], f"{loc}.condition")
        short = kind.removeprefix("minecraft:")
        if short == "sequence" and isinstance(val.get("functions"), list):
            for idx, f in enumerate(val["functions"]):
                check_modifier(f, f"{loc}.functions[{idx}]")
        elif short == "filtered":
            if "on_pass" in val:
                check_modifier(val["on_pass"], f"{loc}.on_pass")
            if "on_fail" in val:
                check_modifier(val["on_fail"], f"{loc}.on_fail")
        elif short == "modify_contents" and "modifier" in val:
            check_modifier(val["modifier"], f"{loc}.modifier")
        elif short == "set_contents" and isinstance(val.get("entries"), list):
            check_entries(val["entries"], f"{loc}.entries")

    def check_entries(entries: Any, loc: str) -> None:
        if not isinstance(entries, list):
            return
        for idx, entry in enumerate(entries):
            eloc = f"{loc}[{idx}]"
            if not isinstance(entry, dict):
                continue
            if "conditions" in entry:
                errors.append(f"{eloc}: legacy key 'conditions' present on entry")
            if "functions" in entry:
                errors.append(f"{eloc}: legacy key 'functions' present on entry")
            if "condition" in entry:
                check_predicate(entry["condition"], f"{eloc}.condition")
            if "modifier" in entry:
                check_modifier(entry["modifier"], f"{eloc}.modifier")
            if isinstance(entry.get("children"), list):
                check_entries(entry["children"], f"{eloc}.children")

    if not isinstance(table, dict):
        return [f"{path}: loot table root must be JSON object"]
    if "functions" in table:
        errors.append(f"{path}: legacy key 'functions' present on table")
    if "modifier" in table:
        check_modifier(table["modifier"], f"{path}.modifier")
    if isinstance(table.get("pools"), list):
        for idx, pool in enumerate(table["pools"]):
            ploc = f"{path}.pools[{idx}]"
            if not isinstance(pool, dict):
                continue
            if "conditions" in pool:
                errors.append(f"{ploc}: legacy key 'conditions' present on pool")
            if "functions" in pool:
                errors.append(f"{ploc}: legacy key 'functions' present on pool")
            if "condition" in pool:
                check_predicate(pool["condition"], f"{ploc}.condition")
            if "modifier" in pool:
                check_modifier(pool["modifier"], f"{ploc}.modifier")
            if "entries" in pool:
                check_entries(pool["entries"], f"{ploc}.entries")
    return errors


# ---------------------------------------------------------------------------
# Blockstate -> Horizon block definition helper
# ---------------------------------------------------------------------------


def _infer_state_properties(blockstate_json: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    """Infer state_properties & default_state from a vanilla 1.21.1 blockstate JSON."""
    prop_values: dict[str, set[str]] = defaultdict(set)

    variants = blockstate_json.get("variants")
    if isinstance(variants, dict):
        for key in variants.keys():
            if not key:
                continue
            for part in key.split(","):
                if "=" in part:
                    k, v = part.split("=", 1)
                    prop_values[k.strip()].add(v.strip())

    multipart = blockstate_json.get("multipart")
    if isinstance(multipart, list):
        def collect_when(when: Any) -> None:
            if not isinstance(when, dict):
                return
            for k, v in when.items():
                if k in ("OR", "AND") and isinstance(v, list):
                    for sub in v:
                        collect_when(sub)
                elif isinstance(v, (str, bool, int)):
                    for val in str(v).lower().split("|"):
                        prop_values[k].add(val.strip())

        for part in multipart:
            if isinstance(part, dict) and "when" in part:
                collect_when(part["when"])

    state_properties: dict[str, Any] = {}
    default_state: dict[str, Any] = {}
    for prop, vals in sorted(prop_values.items()):
        if not vals:
            continue
        if vals <= {"true", "false"}:
            state_properties[prop] = {"type": "bool"}
            default_state[prop] = False
        elif all(re.fullmatch(r"\d+", v) for v in vals):
            ints = sorted(int(v) for v in vals)
            state_properties[prop] = {"type": "int", "min": ints[0], "max": ints[-1]}
            default_state[prop] = ints[0]
        else:
            ordered = sorted(vals)
            # Prefer "north" as default for facing
            default_val = "north" if (prop == "facing" and "north" in ordered) else ordered[0]
            state_properties[prop] = {"type": "enum", "values": ordered}
            default_state[prop] = default_val

    return default_state, state_properties


# ---------------------------------------------------------------------------
# Modpack cross-reference cache
# ---------------------------------------------------------------------------


class PackIndex:
    """Caches text content of <pack_dir>/{kubejs,datapacks,config/ftbquests} for fast cross-ref."""

    def __init__(self, pack_dir: Path | None) -> None:
        self.pack_dir = pack_dir
        self._buckets: dict[str, list[tuple[str, str]]] = {
            "kubejs": [],
            "datapacks": [],
            "ftbquests": [],
        }
        self._loaded = False

    def _load(self) -> None:
        if self._loaded or not self.pack_dir or not self.pack_dir.exists():
            self._loaded = True
            return

        targets = [
            ("kubejs", self.pack_dir / "kubejs", {".js", ".json"}),
            ("datapacks", self.pack_dir / "datapacks", {".json", ".mcfunction"}),
            ("ftbquests", self.pack_dir / "config" / "ftbquests", {".snbt", ".json"}),
        ]
        for bucket, root, exts in targets:
            if not root.exists():
                continue
            for p in root.rglob("*"):
                if not p.is_file():
                    continue
                if p.suffix.lower() not in exts:
                    continue
                try:
                    text = p.read_text(encoding="utf-8", errors="ignore")
                except OSError:
                    continue
                self._buckets[bucket].append((str(p.relative_to(self.pack_dir)).replace("\\", "/"), text))
        self._loaded = True

    def query_modid(self, modid: str, known_ids: set[str]) -> dict[str, Any]:
        self._load()
        pat = re.compile(rf"(?<![a-z0-9_.-]){re.escape(modid)}:([a-z0-9_./-]+)")
        result: dict[str, Any] = {}
        all_ref_ids: set[str] = set()

        for bucket in ("kubejs", "datapacks", "ftbquests"):
            matched_files = 0
            found_ids: set[str] = set()
            for _rel, text in self._buckets[bucket]:
                if f"{modid}:" not in text:
                    continue
                matches = pat.findall(text)
                if matches:
                    matched_files += 1
                    for m in matches:
                        # Strip trailing punctuation if any
                        cleaned = m.rstrip(".")
                        if cleaned:
                            found_ids.add(cleaned)
            all_ref_ids.update(found_ids)
            result[bucket] = {
                "files": matched_files,
                "ids": sorted(found_ids),
            }

        missing = sorted(i for i in all_ref_ids if i not in known_ids and "/" not in i)
        result["missing_from_jar_assets"] = missing
        return result


# ---------------------------------------------------------------------------
# JAR Inspection & Scaffolding
# ---------------------------------------------------------------------------


def _normalize_data_relpath(rel_under_ns: str) -> tuple[str, str]:
    """Normalize legacy plural MC 1.21/1.20 data paths to 26.3 singular.

    Returns (normalized_relpath, top_category).
    """
    parts = rel_under_ns.split("/")
    if not parts:
        return rel_under_ns, ""
    top = parts[0]
    if top == "recipes":
        parts[0] = "recipe"
        top = "recipe"
    elif top == "loot_tables":
        parts[0] = "loot_table"
        top = "loot_table"
    elif top == "advancements":
        parts[0] = "advancement"
        top = "advancement"
    elif top == "tags" and len(parts) >= 2:
        if len(parts) >= 3 and f"{parts[1]}/{parts[2]}" in TAG_DIR_NORMALIZATION:
            mapped = TAG_DIR_NORMALIZATION[f"{parts[1]}/{parts[2]}"].split("/")
            parts[1:3] = mapped
        elif parts[1] in TAG_DIR_NORMALIZATION:
            parts[1] = TAG_DIR_NORMALIZATION[parts[1]]
    return "/".join(parts), top


def _collect_load_conditions(obj: Any, out: set[str]) -> None:
    if isinstance(obj, dict):
        conds = obj.get("neoforge:conditions")
        if isinstance(conds, list):
            for c in conds:
                if isinstance(c, dict) and isinstance(c.get("type"), str):
                    out.add(c["type"])
        for v in obj.values():
            if isinstance(v, (dict, list)):
                _collect_load_conditions(v, out)
    elif isinstance(obj, list):
        for item in obj:
            if isinstance(item, (dict, list)):
                _collect_load_conditions(item, out)


def _group_key_classes(class_paths: list[str]) -> dict[str, list[str]]:
    outer = [c[:-6] for c in class_paths if c.endswith(".class") and "$" not in c and not c.startswith("META-INF/")]
    if not outer:
        return {}
    # Find common package prefix (e.g. com/example/mod/)
    split_paths = [c.split("/") for c in outer]
    common: list[str] = []
    min_len = min(len(p) - 1 for p in split_paths)
    for idx in range(min_len):
        seg = split_paths[0][idx]
        if all(p[idx] == seg for p in split_paths):
            common.append(seg)
        else:
            break
    prefix_len = len(common)

    grouped: dict[str, list[str]] = defaultdict(list)
    for parts in split_paths:
        pkg = ".".join(parts[prefix_len:-1]) or "."
        grouped[pkg].append(parts[-1])

    return {k: sorted(v) for k, v in sorted(grouped.items())}


def _compact_summary(summary: dict[str, Any], budget_bytes: int = 8192) -> dict[str, Any]:
    """Keep summary.json compact (<= 8 KB target on disk) by trimming verbose lists only when needed."""
    def size_of(obj: dict[str, Any]) -> int:
        return len(json.dumps(obj, ensure_ascii=False, indent=2).encode("utf-8"))

    if size_of(summary) <= budget_bytes:
        return summary

    # Step 1: Compact key_classes to package -> count + top 5 classes
    kc = summary.get("key_classes")
    if isinstance(kc, dict) and size_of(summary) > budget_bytes:
        trimmed_kc: dict[str, Any] = {}
        for pkg, classes in kc.items():
            if isinstance(classes, list) and len(classes) > 5:
                trimmed_kc[pkg] = classes[:5] + [f"...(+{len(classes) - 5})"]
            else:
                trimmed_kc[pkg] = classes
        summary["key_classes"] = trimmed_kc

    # Step 2: If still over budget, summarize key_classes to package -> count
    if isinstance(summary.get("key_classes"), dict) and size_of(summary) > budget_bytes:
        summary["key_classes"] = {
            pkg: (len(cls) if isinstance(cls, list) else cls)
            for pkg, cls in kc.items()
        }

    # Step 3: Trim pack_refs per-bucket id lists if huge
    sp = summary.get("pack_refs")
    if isinstance(sp, dict) and size_of(summary) > budget_bytes:
        for bucket in ("kubejs", "datapacks", "ftbquests"):
            if isinstance(sp.get(bucket), dict) and isinstance(sp[bucket].get("ids"), list):
                ids = sp[bucket]["ids"]
                if len(ids) > 25:
                    sp[bucket]["ids"] = ids[:25] + [f"...(+{len(ids) - 25})"]
        if isinstance(sp.get("missing_from_jar_assets"), list) and len(sp["missing_from_jar_assets"]) > 25:
            miss = sp["missing_from_jar_assets"]
            sp["missing_from_jar_assets"] = miss[:25] + [f"...(+{len(miss) - 25})"]

    # Step 4: Trim tags lists if still over budget
    tags = summary.get("tags")
    if isinstance(tags, dict) and size_of(summary) > budget_bytes:
        for k, v in list(tags.items()):
            if isinstance(v, list) and len(v) > 20:
                tags[k] = v[:20] + [f"...(+{len(v) - 20})"]

    # Step 5: Trim blocks / items lists as last resort (preserve exact counts in summary["counts"])
    for key in ("items", "blocks"):
        lst = summary.get(key)
        if isinstance(lst, list) and len(lst) > 40 and size_of(summary) > budget_bytes:
            summary[key] = lst[:40] + [f"...(+{len(lst) - 40})"]

    return summary


def _toml_escape(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def _render_horizon_mod_toml(meta: dict[str, Any]) -> str:
    authors_toml = ", ".join(_toml_escape(a) for a in (meta["authors"] or ["Upstream Authors"]))
    desc = meta["description"] or f"Horizon 26.3 port of {meta['name']} ({meta['upstream_version']})."
    return (
        f'id = {_toml_escape(meta["modid"])}\n'
        f'name = {_toml_escape(meta["name"])}\n'
        f'version = {_toml_escape(meta["version"])}\n'
        f'license = {_toml_escape(meta["license"])}\n'
        f'description = {_toml_escape(desc)}\n'
        f"authors = [{authors_toml}]\n"
        f'api = "{HORIZON_API_VERSION}"\n'
        f'side = "both"\n'
        f'capabilities = ["registries"]\n'
        f"\n"
        f"[native]\n"
        f'game = "{HORIZON_GAME_VERSION}"\n'
        f'horizon = "{HORIZON_COMMIT}"\n'
        f'mixins = "{HORIZON_MIXINS_COMMIT}"\n'
    )


def _render_cargo_toml(meta: dict[str, Any]) -> str:
    crate_name = meta["modid"].replace("_", "-")
    desc = meta["description"] or f"{meta['name']} for Horizon {HORIZON_GAME_VERSION}"
    return (
        f"[package]\n"
        f'# Upstream: {meta["jar"]} ({meta["upstream_version"]}), license: {meta["license"]}\n'
        f'name = {_toml_escape(crate_name)}\n'
        f'version = {_toml_escape(meta["version"])}\n'
        f'edition = "2024"\n'
        f'license = {_toml_escape(meta["license"])}\n'
        f'description = {_toml_escape(desc)}\n'
        f"publish = false\n"
        f"\n"
        f"[lib]\n"
        f"\n"
        f"[dependencies]\n"
        f'horizon-mod-api = {{ path = ".horizon/sdk/api/crates/horizon-mod-api" }}\n'
    )


def _render_lib_rs(meta: dict[str, Any], include_ids_mod: bool = True) -> str:
    ids_line = "pub mod ids;\n\n" if include_ids_mod else ""
    return (
        f'//! Horizon {HORIZON_GAME_VERSION} scaffold for `{meta["modid"]}` ({meta["upstream_version"]}).\n'
        f"\n"
        f"{ids_line}"
        f"use mod_api::{{Hooks, Registrar, RegistrationContext}};\n"
        f"\n"
        f"#[derive(Default)]\n"
        f"struct Mod;\n"
        f"\n"
        f"#[mod_api::horizon_mod]\n"
        f"impl Hooks for Mod {{\n"
        f"    fn register(&self, _r: &mut dyn Registrar, _cx: &RegistrationContext) {{}}\n"
        f"}}\n"
    )


def _sanitize_const_ident(prefix: str, raw: str, used: set[str]) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9]+", "_", raw).strip("_").upper()
    if not cleaned:
        cleaned = "UNNAMED"
    base = f"{prefix}_{cleaned}"
    cand = base
    n = 2
    while cand in used:
        cand = f"{base}_{n}"
        n += 1
    used.add(cand)
    return cand


def _render_ids_rs(
    modid: str,
    blocks: list[str],
    items: list[str],
    tags_by_cat: dict[str, list[str]],
) -> str:
    block_ids = [f"{modid}:{b}" for b in blocks]
    item_ids = [f"{modid}:{i}" for i in items]
    tag_set: set[str] = set()
    for cat_key, tag_names in tags_by_cat.items():
        ns = cat_key.split(":", 1)[0]
        for t in tag_names:
            tag_set.add(f"{ns}:{t}")
    tag_ids = sorted(tag_set)

    lines: list[str] = [
        f"//! Generated registry ID constants for `{modid}`.",
        "// @generated by tools/scaffold_mod_from_jar.py --gen-rust; do not hand-edit.",
        "#![allow(dead_code)]",
        "",
        f"pub const MOD_ID: &str = {_toml_escape(modid)};",
        "",
    ]

    def _emit_slice(name: str, vals: list[str]) -> None:
        if not vals:
            lines.append(f"pub const {name}: &[&str] = &[];")
        else:
            lines.append(f"pub const {name}: &[&str] = &[")
            for v in vals:
                lines.append(f"    {_toml_escape(v)},")
            lines.append("];")
        lines.append("")

    _emit_slice("BLOCKS", block_ids)
    _emit_slice("ITEMS", item_ids)
    _emit_slice("TAGS", tag_ids)

    used_idents: set[str] = {"MOD_ID", "BLOCKS", "ITEMS", "TAGS"}
    if blocks:
        for b in blocks:
            ident = _sanitize_const_ident("BLOCK", b, used_idents)
            lines.append(f"pub const {ident}: &str = {_toml_escape(f'{modid}:{b}')};")
        lines.append("")
    if items:
        for i in items:
            ident = _sanitize_const_ident("ITEM", i, used_idents)
            lines.append(f"pub const {ident}: &str = {_toml_escape(f'{modid}:{i}')};")
        lines.append("")

    return "\n".join(lines).rstrip() + "\n"


def _is_stub_lib_rs(text: str) -> bool:
    lines = text.splitlines()
    return (
        len(lines) <= 16
        and "fn register(&self, _r: &mut dyn Registrar, _cx: &RegistrationContext) {}" in text
        and "struct Mod;" in text
    )


def _wire_ids_mod_in_stub(lib_path: Path, dry_run: bool) -> bool:
    if not lib_path.is_file():
        return False
    text = lib_path.read_text(encoding="utf-8")
    if "mod ids;" in text or not _is_stub_lib_rs(text):
        return False
    updated = text.replace(
        "use mod_api::{Hooks, Registrar, RegistrationContext};",
        "pub mod ids;\n\nuse mod_api::{Hooks, Registrar, RegistrationContext};",
        1,
    )
    if updated == text:
        return False
    _write_bytes(lib_path, updated.encode("utf-8"), dry_run)
    return True


def _write_bytes(path: Path, data: bytes, dry_run: bool) -> None:
    if dry_run:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def _write_json(path: Path, obj: Any, dry_run: bool, compact: bool = False) -> None:
    if compact:
        text = json.dumps(obj, ensure_ascii=False, separators=(",", ":")) + "\n"
    else:
        text = json.dumps(obj, ensure_ascii=False, indent=2) + "\n"
    _write_bytes(path, text.encode("utf-8"), dry_run)


def classify_item_models(
    ns: str, paths: Iterable[str], read: Callable[[str], bytes],
) -> tuple[set[str], set[str], set[str]]:
    """Return supported, render-only and unresolved model paths, relative to models/item.

    Keep generated items/, Horizon registrations and tabs out of the evidence:
    lint must be able to check those outputs even when they all agree.
    """
    models, referenced, evidence = set(), set(), set()
    asset, data = f"assets/{ns}/", f"data/{ns}/"
    model_prefix = f"{ns}:item/"
    lang_prefix = f"item.{ns}."

    def reference(value: Any, owner: str) -> None:
        if isinstance(value, str) and value.startswith(model_prefix):
            target = value[len(model_prefix):]
            if target != owner:
                referenced.add(target)

    def visit(node: Any, owner: str, rendering: bool) -> None:
        if isinstance(node, list):
            for child in node:
                visit(child, owner, rendering)
        elif isinstance(node, dict):
            for key, value in node.items():
                if rendering and key == "model":
                    reference(value, owner)
                elif not rendering and key in ("item", "result"):
                    stack = value.get("id") if isinstance(value, dict) else value
                    if isinstance(stack, str) and stack.startswith(ns + ":"):
                        evidence.add(stack[len(ns) + 1:])
                visit(value, owner, rendering)

    for path in paths:
        if not path.endswith(".json"):
            continue
        if path.startswith(asset):
            rel = path[len(asset):-5]
            if rel.startswith("blockstates/"):
                evidence.add(rel[len("blockstates/"):])
                continue
            if not rel.startswith(("models/item/", "items/", "lang/")):
                continue
        elif path.startswith((data + "recipe/", data + "recipes/",
                              data + "tags/item/", data + "tags/items/")):
            rel = path[len(data):-5]
        else:
            continue
        if rel.startswith("models/item/"):
            models.add(rel[len("models/item/"):])
        try:
            obj = json.loads(read(path))
        except (ValueError, OSError):
            continue
        if not isinstance(obj, dict):
            continue
        if rel.startswith("lang/"):
            evidence.update(k[len(lang_prefix):] for k in obj if k.startswith(lang_prefix))
        elif rel.startswith("models/item/"):
            owner = rel[len("models/item/"):]
            reference(obj.get("parent"), owner)
            visit(obj.get("overrides"), owner, True)
        elif rel.startswith("items/"):
            visit(obj.get("model"), rel[len("items/"):], True)
        elif rel.startswith("tags/"):
            values = obj.get("values")
            if isinstance(values, list):
                for value in values:
                    if isinstance(value, str) and value.startswith(ns + ":"):
                        evidence.add(value[len(ns) + 1:])
        else:
            visit(obj, "", False)

    return models & evidence, (models & referenced) - evidence, models - evidence - referenced


def process_jar(
    jar_path: Path,
    modid: str | None,
    out_dir: Path | None,
    summary_out: Path | None,
    pack_index: PackIndex,
    *,
    dry_run: bool = False,
    summary_only: bool = False,
    force: bool = False,
    gen_rust: bool | None = None,
) -> dict[str, Any]:
    if not jar_path.exists():
        raise FileNotFoundError(f"JAR not found: {jar_path}")

    with zipfile.ZipFile(jar_path, "r") as zf:
        meta = parse_jar_metadata(zf, jar_path, modid)
        modid = meta["modid"]
        names = [n for n in zf.namelist() if not n.endswith("/")]

        # Scan classes
        class_files = [n for n in names if n.endswith(".class")]
        outer_classes = [n[:-6] for n in class_files if "$" not in n and not n.startswith("META-INF/")]
        block_entities = sorted(
            c.split("/")[-1]
            for c in outer_classes
            if re.search(r"(BlockEntity|TileEntity|BE)$", c.split("/")[-1])
        )
        config_classes = sorted(
            c.split("/")[-1]
            for c in outer_classes
            if "Config" in c.split("/")[-1]
        )

        # Scan assets/<modid>/
        asset_prefix = f"assets/{modid}/"
        blockstate_files: dict[str, str] = {}
        existing_263_items: set[str] = set()
        asset_entries_to_extract: list[tuple[str, str]] = []

        for entry in names:
            if not entry.startswith(asset_prefix):
                continue
            rel = entry[len(asset_prefix):]
            if rel.endswith(".class") or rel.endswith(".mixins.json"):
                continue
            top = rel.split("/", 1)[0]
            if top == "sounds.json" or top in ALLOWED_ASSET_ROOTS:
                asset_entries_to_extract.append((entry, rel))
            if rel.startswith("blockstates/") and rel.endswith(".json"):
                bname = rel[len("blockstates/"):-5]
                blockstate_files[bname] = entry
            elif rel.startswith("items/") and rel.endswith(".json"):
                iname = rel[len("items/"):-5]
                existing_263_items.add(iname)

        blocks = sorted(blockstate_files.keys())
        block_set = set(blocks)
        supported, internal, unresolved = classify_item_models(modid, names, zf.read)
        # Upstream 26.3 definitions may select a differently named model.
        item_set = supported | existing_263_items
        items = sorted(item_set)
        block_items = sorted(item_set & block_set)
        standalone_items = sorted(item_set - block_set)
        internal -= existing_263_items
        unresolved -= existing_263_items

        # Scan data/
        allowed_data_ns = {modid, "c", "minecraft"}
        data_entries: list[tuple[str, str, str, str]] = []  # (zip_entry, ns, norm_rel, top_cat)
        custom_recipe_types: dict[str, int] = defaultdict(int)
        load_conditions: set[str] = set()
        tags_by_cat: dict[str, list[str]] = defaultdict(list)
        custom_data_dirs: set[str] = set()
        recipe_count = 0
        loot_table_count = 0
        loot_validation_errors: list[str] = []

        for entry in names:
            if not entry.startswith("data/"):
                continue
            parts = entry.split("/", 2)
            if len(parts) < 3:
                continue
            _, ns, rel_under_ns = parts
            if ns not in allowed_data_ns:
                continue
            norm_rel, top_cat = _normalize_data_relpath(rel_under_ns)
            if ns in ("c", "minecraft") and top_cat != "tags":
                # Keep c/ and minecraft/ tags (and recipes if minecraft overrides? only tags per spec)
                continue
            data_entries.append((entry, ns, norm_rel, top_cat))

            if ns == modid and top_cat and top_cat not in STANDARD_DATA_DIRS:
                custom_data_dirs.add(top_cat)

            if top_cat == "tags" and norm_rel.endswith(".json"):
                tag_parts = norm_rel.split("/")
                if len(tag_parts) >= 3:
                    tag_cat = f"{ns}:{tag_parts[1]}"
                    tag_name = "/".join(tag_parts[2:])[:-5]
                    tags_by_cat[tag_cat].append(tag_name)
            elif top_cat == "recipe" and norm_rel.endswith(".json"):
                recipe_count += 1
                try:
                    rec_obj = json.loads(zf.read(entry).decode("utf-8"))
                    rtype = rec_obj.get("type")
                    if isinstance(rtype, str) and not rtype.startswith("minecraft:"):
                        custom_recipe_types[rtype] += 1
                    _collect_load_conditions(rec_obj, load_conditions)
                except Exception:
                    pass
            elif top_cat == "loot_table" and norm_rel.endswith(".json"):
                loot_table_count += 1
            elif norm_rel.endswith(".json"):
                try:
                    obj = json.loads(zf.read(entry).decode("utf-8"))
                    _collect_load_conditions(obj, load_conditions)
                except Exception:
                    pass

        # Scaffold writing
        scaffold_skipped_reason: str | None = None
        written_files = 0
        generated_263_items = 0
        converted_loot_tables = 0
        generated_ids_rs = False
        wired_ids_mod = False

        if not summary_only and out_dir is not None:
            if (out_dir / "src").exists() and not force:
                if gen_rust is True:
                    ids_src = _render_ids_rs(modid, blocks, items, tags_by_cat)
                    _write_bytes(out_dir / "src" / "ids.rs", ids_src.encode("utf-8"), dry_run)
                    written_files += 1
                    generated_ids_rs = True
                    wired_ids_mod = _wire_ids_mod_in_stub(out_dir / "src" / "lib.rs", dry_run)
                    if wired_ids_mod:
                        written_files += 1
                else:
                    scaffold_skipped_reason = f"{out_dir / 'src'} already exists (pass --force to overwrite or --gen-rust for src/ids.rs only)"
            else:
                emit_rust_ids = gen_rust is not False
                # 1. Manifests & Rust stub
                _write_bytes(out_dir / "horizon-mod.toml", _render_horizon_mod_toml(meta).encode("utf-8"), dry_run)
                _write_bytes(out_dir / "Cargo.toml", _render_cargo_toml(meta).encode("utf-8"), dry_run)
                _write_bytes(
                    out_dir / "src" / "lib.rs",
                    _render_lib_rs(meta, include_ids_mod=emit_rust_ids).encode("utf-8"),
                    dry_run,
                )
                written_files += 3
                if emit_rust_ids:
                    ids_src = _render_ids_rs(modid, blocks, items, tags_by_cat)
                    _write_bytes(out_dir / "src" / "ids.rs", ids_src.encode("utf-8"), dry_run)
                    written_files += 1
                    generated_ids_rs = True
                    wired_ids_mod = True

                # 2. Extract assets/<modid>/
                for entry, rel in asset_entries_to_extract:
                    _write_bytes(out_dir / "assets" / modid / rel, zf.read(entry), dry_run)
                    written_files += 1

                # 3. Auto-generate assets/<modid>/items/<name>.json for 26.3
                for iname in items:
                    if iname in existing_263_items:
                        continue
                    item_def = {
                        "model": {
                            "type": "minecraft:model",
                            "model": f"{modid}:item/{iname}",
                        }
                    }
                    _write_json(out_dir / "assets" / modid / "items" / f"{iname}.json", item_def, dry_run)
                    generated_263_items += 1
                    written_files += 1

                # 4. Extract & normalize data/
                for entry, ns, norm_rel, top_cat in data_entries:
                    raw = zf.read(entry)
                    dest = out_dir / "data" / ns / norm_rel
                    if top_cat == "loot_table" and norm_rel.endswith(".json"):
                        try:
                            parsed_lt = json.loads(raw.decode("utf-8"))
                            converted = convert_loot_table_121_to_263(parsed_lt)
                            errs = validate_loot_table_263(converted, f"data/{ns}/{norm_rel}")
                            loot_validation_errors.extend(errs)
                            _write_json(dest, converted, dry_run)
                            converted_loot_tables += 1
                            written_files += 1
                            continue
                        except Exception as exc:
                            loot_validation_errors.append(f"data/{ns}/{norm_rel}: parse/convert error: {exc}")
                    _write_bytes(dest, raw, dry_run)
                    written_files += 1

                # 5. Auto-generate starter data/<modid>/horizon/{block,item,creative_tab}/*.json
                for bname in blocks:
                    bs_entry = blockstate_files[bname]
                    default_state: dict[str, Any] = {}
                    state_props: dict[str, Any] = {}
                    try:
                        bs_json = json.loads(zf.read(bs_entry).decode("utf-8"))
                        default_state, state_props = _infer_state_properties(bs_json)
                    except Exception:
                        pass
                    block_def: dict[str, Any] = {
                        "template": "minecraft:stone",
                        "item": bname in item_set,
                    }
                    if default_state:
                        block_def["default_state"] = default_state
                    if state_props:
                        block_def["state_properties"] = state_props
                    block_def["properties"] = {
                        "hardness": 1.5,
                        "explosion_resistance": 6.0,
                        "requires_tool": False,
                    }
                    _write_json(out_dir / "data" / modid / "horizon" / "block" / f"{bname}.json", block_def, dry_run)
                    written_files += 1

                for iname in standalone_items:
                    item_def = {
                        "template": "minecraft:paper",
                        "max_stack_size": 64,
                        "components": {},
                    }
                    _write_json(out_dir / "data" / modid / "horizon" / "item" / f"{iname}.json", item_def, dry_run)
                    written_files += 1

                tab_items = [f"{modid}:{b}" for b in block_items] + [
                    f"{modid}:{i}" for i in standalone_items
                ]
                if tab_items:
                    tab_def = {
                        "title": f"itemGroup.{modid}",
                        "icon": tab_items[0],
                        "items": tab_items,
                    }
                    _write_json(
                        out_dir / "data" / modid / "horizon" / "creative_tab" / f"{modid}.json",
                        tab_def,
                        dry_run,
                    )
                    written_files += 1

        # Build compact summary.json
        known_ids = block_set | item_set
        pack_refs = pack_index.query_modid(modid, known_ids)
        summary: dict[str, Any] = {
            "metadata": {
                "modid": meta["modid"],
                "name": meta["name"],
                "version": meta["upstream_version"],
                "semver": meta["version"],
                "license": meta["license"],
                "jar": meta["jar"],
                "deps": meta["deps"],
            },
            "counts": {
                "blocks": len(blocks),
                "items": len(items),
                "internal_item_models": len(internal),
                "ambiguous_item_models": len(unresolved),
                "block_items": len(block_items),
                "standalone_items": len(standalone_items),
                "recipes": recipe_count,
                "loot_tables": loot_table_count,
                "tags": sum(len(v) for v in tags_by_cat.values()),
                "classes": len(outer_classes),
                "block_entities": len(block_entities),
                "config_classes": len(config_classes),
            },
            "blocks": blocks,
            "items": standalone_items,
            # Keep every unresolved path even if the summary exceeds its soft budget.
            "ambiguous_item_models": sorted(unresolved),
            "item_evidence_note": "Language keys, item tags and recipes indicate candidates pending upstream code verification.",
            "block_entities": block_entities,
            "custom_recipe_types": dict(sorted(custom_recipe_types.items())),
            "load_conditions": sorted(load_conditions),
            "tags": {k: sorted(v) for k, v in sorted(tags_by_cat.items())},
            "custom_data_dirs": sorted(custom_data_dirs),
            "config_classes": config_classes,
            "key_classes": _group_key_classes(class_files),
            "pack_refs": pack_refs,
        }
        summary = _compact_summary(summary, budget_bytes=8192)

        if summary_out is not None:
            _write_json(summary_out, summary, dry_run, compact=False)

        summary_bytes = len(json.dumps(summary, ensure_ascii=False, indent=2).encode("utf-8"))
        return {
            "modid": modid,
            "jar": jar_path.name,
            "written_files": written_files,
            "generated_263_items": generated_263_items,
            "converted_loot_tables": converted_loot_tables,
            "generated_ids_rs": generated_ids_rs,
            "wired_ids_mod": wired_ids_mod,
            "loot_validation_errors": loot_validation_errors,
            "scaffold_skipped": scaffold_skipped_reason,
            "summary_out": str(summary_out) if summary_out else None,
            "summary_bytes": summary_bytes,
            "counts": summary["counts"],
        }


# ---------------------------------------------------------------------------
# CLI Entry
# ---------------------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Scaffold a Horizon 26.3 mod crate and compact summary.json from a NeoForge 1.21.1 JAR."
    )
    p.add_argument("--jar", required=True, help="Path to upstream NeoForge 1.21.1 .jar file")
    p.add_argument("--modid", help="Mod ID (auto-detected from neoforge.mods.toml if omitted)")
    p.add_argument("--out", help="Output mod crate directory")
    p.add_argument("--summary-out", help="Output path for summary.json")
    p.add_argument("--pack-dir", default=None, help="Optional modpack root directory for kubejs/datapacks/quests cross-ref")
    p.add_argument("--dry-run", action="store_true", help="Analyze and validate without writing files")
    p.add_argument("--summary-only", action="store_true", help="Only write summary.json (no mod scaffold)")
    p.add_argument("--force", action="store_true", help="Allow overwriting an existing <out>/src/ directory")
    p.add_argument(
        "--gen-rust",
        dest="gen_rust",
        action="store_true",
        default=None,
        help="Generate src/ids.rs (default for new crates; on existing crates writes src/ids.rs only and wires pub mod ids only if src/lib.rs is still a stub)",
    )
    p.add_argument(
        "--no-gen-rust",
        dest="gen_rust",
        action="store_false",
        help="Disable generating src/ids.rs for new crates",
    )
    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    jar_path = Path(args.jar)
    out_dir = Path(args.out) if args.out else None
    summary_out = Path(args.summary_out) if args.summary_out else None
    pack_index = PackIndex(Path(args.pack_dir) if args.pack_dir else None)

    res = process_jar(
        jar_path=jar_path,
        modid=args.modid,
        out_dir=out_dir,
        summary_out=summary_out,
        pack_index=pack_index,
        dry_run=args.dry_run,
        summary_only=args.summary_only,
        force=args.force,
        gen_rust=args.gen_rust,
    )
    print(json.dumps(res, ensure_ascii=False, indent=2))
    if res["loot_validation_errors"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
