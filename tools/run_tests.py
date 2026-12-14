"""Run unit tests for swan-api, jei, and kubejs in a unified Cargo workspace.

Each mod's Cargo.toml keeps the official Horizon Launcher relative SDK path
(`.horizon/sdk/api/crates/horizon-mod-api`). Staging a temporary unified workspace
avoids duplicate path-dependency collisions when testing cross-crate features such
as `kubejs --features jei`.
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
    with tempfile.TemporaryDirectory(prefix="swan-api-test-") as tmp:
        stage = Path(tmp)
        (stage / "mods").mkdir()
        for mod in ("swan-api", "jei", "kubejs"):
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
        (stage / "Cargo.toml").write_text(
            '[workspace]\nresolver = "3"\nmembers = ["mods/swan-api", "mods/jei", "mods/kubejs"]\n',
            encoding="utf-8",
        )

        base_cmd = ["cargo", "test", "--manifest-path", str(stage / "Cargo.toml")]
        if args.target_dir:
            base_cmd += ["--target-dir", str(args.target_dir.resolve())]

        for extra in (
            ["-p", "swan-api", "-p", "jei", "-p", "kubejs"],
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
