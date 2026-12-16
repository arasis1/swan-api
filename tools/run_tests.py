"""Run unit tests for all infrastructure crates in a unified Cargo workspace.

Each mod's Cargo.toml keeps the official Horizon Launcher relative SDK path
(`.horizon/sdk/api/crates/horizon-mod-api`). Staging a temporary unified workspace
avoids duplicate path-dependency collisions when testing cross-crate features such
as `kubejs --features jei`, `kubejs_curios`, `renderjs`, and `bookshelf`.
"""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--horizon-sdk",
        type=Path,
        required=True,
        help="Path to an official horizon-rust/horizon checkout at the pinned commit",
    )
    parser.add_argument(
        "--target-dir",
        type=Path,
        default=None,
        help="Optional Cargo target directory to reuse across runs",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    sdk_api = (args.horizon_sdk.resolve() / "crates" / "horizon-mod-api")
    if not (sdk_api / "Cargo.toml").is_file():
        print(f"error: horizon-mod-api Cargo.toml not found under {sdk_api}", file=sys.stderr)
        return 2

    sdk_posix = sdk_api.as_posix()
    mods = (
        "swan-api",
        "jei",
        "kubejs",
        "curios",
        "kubejs_curios",
        "renderjs",
        "bookshelf",
        "caelus",
        "morejs",
        "attributefix",
    )
    with tempfile.TemporaryDirectory(prefix="swan-api-test-") as tmp:
        stage = Path(tmp)
        (stage / "mods").mkdir()
        for mod in mods:
            dst = stage / "mods" / mod
            shutil.copytree(
                repo_root / "mods" / mod,
                dst,
                ignore=shutil.ignore_patterns(".horizon", "target", "Cargo.lock"),
            )
            cargo_toml = dst / "Cargo.toml"
            text = cargo_toml.read_text(encoding="utf-8")
            cargo_toml.write_text(
                text.replace(".horizon/sdk/api/crates/horizon-mod-api", sdk_posix),
                encoding="utf-8",
            )
        members = ", ".join(f'"mods/{m}"' for m in mods)
        (stage / "Cargo.toml").write_text(
            f'[workspace]\nresolver = "3"\nmembers = [{members}]\n',
            encoding="utf-8",
        )
        sdk_lock = args.horizon_sdk.resolve() / "Cargo.lock"
        if sdk_lock.is_file():
            shutil.copy2(sdk_lock, stage / "Cargo.lock")

        base_cmd = ["cargo", "test", "--manifest-path", str(stage / "Cargo.toml")]
        if args.target_dir:
            base_cmd += ["--target-dir", str(args.target_dir.resolve())]

        for extra in (
            [
                "-p", "swan-api",
                "-p", "jei",
                "-p", "kubejs",
                "-p", "curios",
                "-p", "kubejs-curios",
                "-p", "renderjs",
                "-p", "bookshelf",
                "-p", "caelus",
                "-p", "morejs",
                "-p", "attributefix",
            ],
            ["-p", "kubejs", "--features", "kubejs/jei"],
        ):
            cmd = base_cmd + extra
            print("+", " ".join(cmd), flush=True)
            rc = subprocess.call(cmd)
            if rc != 0:
                return rc
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
