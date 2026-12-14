#!/usr/bin/env python3
"""Print bounded SDK provenance for one locked Cargo service build (Python 3.11+)."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import tomllib

SDK_URL = "https://github.com/erp4us-org/erp4us-sdk"
SDK_SOURCES = {SDK_URL, f"{SDK_URL}.git"}
SDK_NAME = r"erp4us-[a-z0-9-]{1,56}"
TREE_ENTRY = re.compile(rf"({SDK_NAME}) v(\S+)(?: \((.*)\))?")
FULL_SHA = re.compile(r"[0-9a-f]{40}")


def cargo(*args):
    # Cargo can print configured paths and remotes. Keep this tool's output
    # limited to the approved values and redacted failure categories.
    return subprocess.run(
        ["cargo", *args], check=True, capture_output=True, text=True, timeout=120
    ).stdout


def git_revision(name, version, source, packages):
    reference, separator, abbreviation = source.rpartition("#")
    if not separator or not re.fullmatch(r"[0-9a-f]{7,40}", abbreviation):
        raise ValueError("unrecognized SDK Git source in Cargo tree")
    revisions = set()
    for package in packages:
        if (package["name"], package["version"]) != (name, version):
            continue
        prefix, _, revision = package.get("source", "").rpartition("#")
        if prefix == f"git+{reference}" and FULL_SHA.fullmatch(revision):
            if revision.startswith(abbreviation):
                revisions.add(revision)
    if len(revisions) != 1:
        raise ValueError("SDK Git dependency could not be matched to the lock")
    return revisions.pop()


def sdk_crates(tree, packages, sdk_checkout):
    # `--package` selects a single root; it is the service, not a dependency.
    _, *dependencies = tree.splitlines()
    entries = set()
    for line in dependencies:
        if not line.startswith("erp4us-"):
            continue
        match = TREE_ENTRY.fullmatch(line.removesuffix(" (*)"))
        if not match:
            raise ValueError("unrecognized SDK entry in Cargo tree")
        name, version, source = match.groups()
        if source and source.partition("?")[0].partition("#")[0] in SDK_SOURCES:
            revision = git_revision(name, version, source, packages)
        elif sdk_checkout and source and Path(source).is_absolute() and (
            Path(source).resolve() == sdk_checkout / "crates" / name
        ):
            # A local tree can be dirty or lack Git entirely. Never label it
            # with a repository HEAD as though Cargo resolved that revision.
            revision = None
        else:
            continue
        if len(version) > 64 or not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
            raise ValueError("invalid SDK package version")
        entries.add((name, version, revision or ""))
    if len(entries) > 64:
        raise ValueError("too many resolved SDK crates")
    return [
        {"name": name, "version": version, "git_revision": revision or None}
        for name, version, revision in sorted(entries)
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest-path", type=Path, default=Path("Cargo.toml"))
    parser.add_argument("--package", required=True, help="Name of the single service package")
    parser.add_argument("--target", required=True, help="Same target as the service build")
    parser.add_argument("--features", help="Same comma-separated features as the service build")
    parser.add_argument("--no-default-features", action="store_true")
    parser.add_argument("--all-features", action="store_true")
    parser.add_argument("--sdk-checkout", type=Path, help="Trusted SDK checkout for path dependencies")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", args.package) or args.target == "all":
        parser.error("select an exact service package name and one build target")
    manifest = str(args.manifest_path.resolve())
    try:
        workspace = Path(cargo(
            "locate-project", "--workspace", "--message-format", "plain", "--manifest-path", manifest
        ).strip())
        lock = workspace.with_name("Cargo.lock")
        lock_bytes = lock.read_bytes()
        flags = []
        if args.features:
            flags.extend(("--features", args.features))
        if args.no_default_features:
            flags.append("--no-default-features")
        if args.all_features:
            flags.append("--all-features")
        tree = cargo(
            "tree", "--locked", "--manifest-path", manifest, "--package", args.package,
            "--target", args.target, "--edges", "normal,no-proc-macro", "--prefix", "none",
            "--format", "{p}", "--color", "never", *flags,
        )
        if lock.read_bytes() != lock_bytes:
            raise ValueError("Cargo.lock changed while collecting SDK provenance")
        packages = tomllib.loads(lock_bytes.decode())["package"]
        rows = sdk_crates(tree, packages, args.sdk_checkout.resolve() if args.sdk_checkout else None)
        payload = json.dumps(rows, separators=(",", ":"))
        if len(payload) > 16 * 1024:
            raise ValueError("SDK provenance exceeds the byte limit")
    except (OSError, KeyError, ValueError, subprocess.SubprocessError):
        parser.exit(1, "Could not collect SDK provenance from the locked service dependency graph.\n")
    print(payload)


if __name__ == "__main__":
    main()
