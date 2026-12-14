"""Collect vanilla-format block and item assets from a Java mod JAR in memory."""

import json
from zipfile import ZipFile


def files(z: ZipFile, namespace: str, blocks: list[str]) -> dict[str, bytes]:
    """Read the original block and inventory graphs, adding only item display links."""
    root = f"assets/{namespace}"
    result = {}
    members = set(z.namelist())

    def read(path):
        if path not in result:
            result[path] = z.read(path)
        return result[path]

    def model(key):
        if key.startswith("minecraft:"):
            return
        if not key.startswith(namespace + ":"):
            raise ValueError(f"Unexpected external model {key}")
        path = f"{root}/models/{key.split(':', 1)[1]}.json"
        if path in result:
            return
        data = json.loads(read(path))
        if any(k in data for k in ("loader", "overrides", "render_type")):
            raise ValueError(f"Review non-static model {key} before importing")
        if "parent" in data:
            model(data["parent"])
        for texture in data.get("textures", {}).values():
            if texture.startswith(("#", "minecraft:")):
                continue
            if not texture.startswith(namespace + ":"):
                raise ValueError(f"Unexpected external texture {texture}")
            png = f"{root}/textures/{texture.split(':', 1)[1]}.png"
            read(png)
            if png + ".mcmeta" in members:
                read(png + ".mcmeta")

    def apply(value):
        for entry in value if isinstance(value, list) else [value]:
            model(entry["model"])

    for name in blocks:
        state = json.loads(read(f"{root}/blockstates/{name}.json"))
        if not (state.get("variants") or state.get("multipart")):
            raise ValueError(f"Unsupported blockstate {name}")
        for variant in state.get("variants", {}).values():
            apply(variant)
        for part in state.get("multipart", []):
            apply(part["apply"])

        item = f"{namespace}:item/{name}"
        model(item)
        display = {"model": {"type": "minecraft:model", "model": item}}
        result[f"{root}/items/{name}.json"] = (json.dumps(display, indent=2) + "\n").encode()

    return result
