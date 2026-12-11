#!/usr/bin/env python3
"""Verify the registry checksums recorded in Cargo.lock.

Cargo only compares a lockfile checksum against reality while unpacking the
crate, so a truncated or mistyped `checksum` line stays hidden until the next
cold build, where it fails with:

    unable to verify that `httparse v1.10.1` is the same as when the lockfile
    was generated

This script checks the lockfile on its own, without building:

1. every registry checksum is 64 lowercase hex digits;
2. it matches the checksum the local crates.io index lists for that version;
3. if the .crate is already downloaded, the archive hashes to the same value.

Usage: python3 scripts/check_lockfile.py [Cargo.lock]
Exits 1 when anything does not match.
"""

from __future__ import annotations

import glob
import hashlib
import json
import os
import re
import sys

HEX64 = re.compile(r"^[0-9a-f]{64}$")


def cargo_home() -> str:
    return os.environ.get("CARGO_HOME") or os.path.expanduser("~/.cargo")


def packages(lock_text: str) -> list[dict[str, str]]:
    """Split Cargo.lock into [[package]] blocks of string fields."""
    found = []
    for block in re.split(r"^\[\[package\]\]$", lock_text, flags=re.MULTILINE)[1:]:
        fields = dict(re.findall(r'^(\w+) = "(.*)"$', block, flags=re.MULTILINE))
        if fields:
            found.append(fields)
    return found


def index_path(name: str) -> str | None:
    """Locate the crates.io index cache entry for a crate name."""
    name = name.lower()
    if len(name) == 1:
        prefix = f"1/{name}"
    elif len(name) == 2:
        prefix = f"2/{name}"
    elif len(name) == 3:
        prefix = f"3/{name[0]}/{name}"
    else:
        prefix = f"{name[0:2]}/{name[2:4]}/{name}"

    for root in glob.glob(os.path.join(cargo_home(), "registry", "index", "*", ".cache")):
        candidate = os.path.join(root, prefix)
        if os.path.isfile(candidate):
            return candidate
    return None


def index_checksums(path: str) -> dict[str, str]:
    """Map version -> checksum from a newline/NUL delimited index cache file."""
    with open(path, "rb") as handle:
        raw = handle.read().decode("utf-8", errors="replace")

    versions: dict[str, str] = {}
    for record in raw.split("\x00"):
        record = record.strip()
        if not record.startswith("{"):
            continue
        try:
            entry = json.loads(record)
        except json.JSONDecodeError:
            continue
        if "vers" in entry and "cksum" in entry:
            versions[entry["vers"]] = entry["cksum"]
    return versions


def cached_crate(name: str, version: str) -> str | None:
    pattern = os.path.join(cargo_home(), "registry", "cache", "*", f"{name}-{version}.crate")
    matches = glob.glob(pattern)
    return matches[0] if matches else None


def main() -> int:
    lock_path = sys.argv[1] if len(sys.argv) > 1 else "Cargo.lock"
    with open(lock_path, encoding="utf-8") as handle:
        lock_text = handle.read()

    problems: list[str] = []
    verified_index = 0
    verified_crate = 0

    for package in packages(lock_text):
        name = package.get("name", "?")
        version = package.get("version", "?")
        checksum = package.get("checksum")

        if not str(package.get("source", "")).startswith("registry+"):
            continue  # path and git dependencies carry no checksum.

        label = f"{name} v{version}"

        if checksum is None:
            problems.append(f"{label}: registry package has no checksum")
            continue

        if not HEX64.match(checksum):
            problems.append(
                f"{label}: checksum is not 64 lowercase hex digits ({len(checksum)} chars): {checksum}"
            )
            continue

        path = index_path(name)
        if path is not None:
            indexed = index_checksums(path)
            if version in indexed:
                verified_index += 1
                if indexed[version] != checksum:
                    problems.append(
                        f"{label}: lockfile has {checksum}, crates.io index has {indexed[version]}"
                    )
                    continue

        archive = cached_crate(name, version)
        if archive is not None:
            verified_crate += 1
            with open(archive, "rb") as handle:
                digest = hashlib.sha256(handle.read()).hexdigest()
            if digest != checksum:
                problems.append(f"{label}: lockfile has {checksum}, {archive} is {digest}")

    if problems:
        print(f"{lock_path}: checksum problems found\n", file=sys.stderr)
        for problem in problems:
            print(f"  - {problem}", file=sys.stderr)
        print(
            "\nFix the checksum with the value crates.io publishes for the version,"
            "\nor delete the entry and run `cargo update -p <crate> --precise <version>`.",
            file=sys.stderr,
        )
        return 1

    print(
        f"{lock_path}: {verified_index} checksums match the index, "
        f"{verified_crate} cached crate(s) verified"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
