"""Sync DataBeam package versions in Cargo.toml, Cargo.lock, and Android versionName to RELEASE_TAG."""

from __future__ import annotations

import os
import pathlib
import re
import sys


TARGETS = (
    (
        "Cargo.toml",
        re.compile(r'(?ms)^(\[package\]\s+name\s*=\s*"databeam"\s+version\s*=\s*")[^"]+(")'),
    ),
    (
        "Cargo.lock",
        re.compile(r'(?ms)(\[\[package\]\]\s+name\s*=\s*"databeam"\s+version\s*=\s*")[^"]+(")'),
    ),
    (
        "android/app/build.gradle.kts",
        re.compile(r'(?ms)(versionCode\s*=\s*\d+\s+versionName\s*=\s*")[^"]+(")'),
    ),
)


def apply_version(root: pathlib.Path, version: str) -> None:
    clean = version.strip().removeprefix("v")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?", clean):
        raise ValueError(f"Invalid release version: {version!r}")

    for filename, pattern in TARGETS:
        path = root / filename
        with path.open("r", encoding="utf-8", newline="") as f:
            text = f.read()
        updated, count = pattern.subn(rf"\g<1>{clean}\g<2>", text, count=1)
        if count != 1:
            raise RuntimeError(f"Expected 1 databeam package version in {filename}, matched {count}")
        with path.open("w", encoding="utf-8", newline="") as f:
            f.write(updated)


def main() -> int:
    tag = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("RELEASE_TAG", "")
    if not tag:
        raise RuntimeError("Missing release version argument or RELEASE_TAG environment variable")
    root = pathlib.Path(__file__).resolve().parent.parent
    apply_version(root, tag)
    print(
        f"Updated Cargo.toml, Cargo.lock, and android/app/build.gradle.kts versionName to {tag.strip().removeprefix('v')}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
