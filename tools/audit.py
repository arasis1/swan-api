"""Compare installed pack folders, a Horizon instance import, and an offline catalog."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path


def read(path):
    return json.loads(path.read_bytes())


def fingerprint(path):
    # Both the Horizon instance import and FTB server installer record SHA-1.
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha1").hexdigest()


def mod_files(root):
    entries = sorted((root / "mods").iterdir())
    jars = {p.name: fingerprint(p) for p in entries if p.is_file() and p.suffix.lower() == ".jar"}
    if not jars:
        raise ValueError(f"No active top-level JARs in {root / 'mods'}")
    return jars


def compare(left, right):
    common = left.keys() & right.keys()
    changed = sorted(name for name in common if left[name] != right[name])
    return {
        "equal": len(common) - len(changed),
        "different_hash": changed,
        "left_only": sorted(left.keys() - right.keys()),
        "right_only": sorted(right.keys() - left.keys()),
    }


def check_import(client, pack, inventory, coverage):
    imported = {
        item["path"].removeprefix("mods/"): item["sha1"]
        for item in pack["files"]
        if item["path"].startswith("mods/") and item["path"].lower().endswith(".jar")
    }
    drift = compare(client, imported)
    if drift["equal"] != len(client) or drift["right_only"]:
        raise ValueError(
            f"Stale Horizon import. Re-import the current instance. Matched {drift['equal']}, "
            f"changed {len(drift['different_hash'])}, added {len(drift['left_only'])}, "
            f"removed {len(drift['right_only'])}."
        )
    paths = {row["path"] for row in inventory.values()}
    if set(inventory) - set(coverage) or paths != {f"mods/{name}" for name in client}:
        raise ValueError("Inventory and coverage do not describe the same instance as pack.json")
    return drift["equal"]


def by_id(entries, field):
    result = {}
    for item in entries:
        key = item[field]
        if key in result:
            raise ValueError(f"Ambiguous {field}: {key}")
        result[key] = item
    return result


def sdk_check(sdk, target):
    assets = sdk["assets"]
    routes = {}
    for name in ("api", "engine"):
        kinds = sdk["inputs"]["routes"][name]["sdk"]
        required = [f"{kind}-{target}-server.tar.xz" for kind in kinds]
        routes[name] = [file for file in required if file not in assets]
    return {
        "build": sdk["build"],
        "target": target,
        "missing_server_assets": routes,
        "server_targets": sorted({a["target"] for a in assets.values() if a.get("side") == "server"}),
    }


def candidate(project, commit):
    # The first listing is a lead. A successful fit/build requires the actual package.
    versions = project["versions"]
    info = versions[0] if versions else {}
    api = info.get("api", "")
    parts = api.split("/")
    pin = parts[1] if api.startswith("native-") and len(parts) > 1 else None
    return {
        "kind": project["kind"],
        "version": info.get("version"),
        "game": info.get("game"),
        "api": api,
        "same_source_pin": pin == commit if pin and commit else None,
        "sha256": info.get("file", {}).get("sha256"),
    }


def audit(args):
    pack = read(args.port / "pack.json")
    inventory = by_id(read(args.port / "inventory.json"), "key")
    coverage = by_id(read(args.port / "coverage.json"), "key")
    index = read(args.index)
    projects = by_id(index["projects"], "id")
    client = mod_files(args.client)
    server = mod_files(args.server)
    summary = {
        "minecraft": pack["minecraft"],
        "loader": pack["loader"],
        "loader_version": pack["loader_version"],
        "client_jars": len(client),
        "server_jars": len(server),
        "matched_import_jars": check_import(client, pack, inventory, coverage),
        "coverage_all": Counter(item["status"] for item in coverage.values()),
        "coverage_mods": Counter(coverage[key]["status"] for key in inventory),
        "index_date": index.get("generated"),
        "catalog": Counter(item["kind"] for item in projects.values()),
    }
    result = {"summary": summary, "client_vs_server": compare(client, server)}
    manifest = args.client / "manifest.json"
    if manifest.is_file():
        summary["client_pack"] = read(manifest).get("version")
    manifest = args.server / ".manifest.json"
    if manifest.is_file():
        ftb = read(manifest)
        summary["server_pack"] = ftb.get("versionName")
        summary["server_targets"] = ftb.get("modPackTargets")
        expected = {
            item["name"]: item["hash"]
            for item in ftb.get("files", [])
            if item.get("path") in {"./mods", "mods"} and item["name"].lower().endswith(".jar")
            and item.get("hash_type") == "sha1"
        }
        if expected:
            result["server_vs_manifest"] = compare(server, expected)
    commit = None
    if args.sdk:
        sdk = read(args.sdk)
        result["sdk"] = sdk_check(sdk, args.target)
        commit = sdk["build"]["commit"]

    rows = {}
    for key, item in sorted(inventory.items()):
        file = item["path"].removeprefix("mods/")
        rows[key] = {
            "file": file,
            "client_sha1": client[file],
            "server_sha1": server.get(file),
            "status": coverage[key]["status"],
            "class": item["class"],
            "tier": item["tier"],
            "depends": item.get("depends", []),
            "missing": item.get("missing", []),
            "candidate": candidate(projects[key], commit) if key in projects else None,
        }
    matches = [r["candidate"] for r in rows.values() if r["candidate"]]
    summary["same_id"] = Counter(m["kind"] for m in matches)
    summary["same_source_pin"] = sum(m["same_source_pin"] is True for m in matches)
    summary["other_source_pin"] = sum(m["same_source_pin"] is False for m in matches)
    result["mods"] = rows
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("client", "server", "port", "index", "out"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--sdk", type=Path)
    parser.add_argument("--target", default="x86_64-pc-windows-gnu")
    args = parser.parse_args()
    try:
        if args.out.exists():
            parser.error("Choose a new --out path to preserve the previous review")
        result = audit(args)
        encoded = json.dumps(result, ensure_ascii=False, indent=2, sort_keys=True)
        args.out.parent.mkdir(parents=True, exist_ok=True)
        with args.out.open("x", encoding="utf-8") as report:
            report.write(encoded + "\n")
    except (OSError, ValueError, KeyError, TypeError) as exc:
        parser.error(str(exc))
    print(json.dumps(result["summary"], ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
