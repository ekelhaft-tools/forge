"""Print the licences of FORGE and of every crate in its release files.

The licences of the crates ask for their text beside a binary. Prints nothing
and fails if a crate has none. --add names something else in the binaries and
the file with its licence. Reads the crates in Cargo's cache; no network.
"""
import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")


def crates(target):
    """FORGE and the packages that its build for this target links."""
    command = ["cargo", "metadata", "--format-version=1", "--locked", "--offline"]
    result = subprocess.run(
        [*command, "--filter-platform", target], cwd=ROOT, check=True, stdout=subprocess.PIPE
    )
    data = json.loads(result.stdout)
    packages = {package["id"]: package for package in data["packages"]}
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    root = data["resolve"]["root"]
    seen, todo = {root}, [root]
    while todo:
        for dependency in nodes[todo.pop()]["deps"]:
            # Build and test dependencies are not in the binary.
            normal = any(kind["kind"] is None for kind in dependency["dep_kinds"])
            if normal and dependency["pkg"] not in seen:
                seen.add(dependency["pkg"])
                todo.append(dependency["pkg"])
    return packages[root], [packages[package] for package in seen - {root}]


def texts(package):
    """The licence files of a crate, in a fixed order."""
    folder = Path(package["manifest_path"]).parent
    found = sorted(f for f in folder.iterdir() if f.name.upper().startswith(NAMES))
    files = [g for f in found for g in (sorted(f.iterdir()) if f.is_dir() else [f])]
    return [f.read_text(encoding="utf-8").strip() for f in files]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", nargs="+", help="Rust target of a release file")
    parser.add_argument("--add", action="append", default=[], metavar="NAME=FILE")
    args = parser.parse_args()
    found = {}
    for target in args.target:
        forge, others = crates(target)
        found.update({(p["name"], p["version"]): p for p in others})
    parts, users, missing = [], {}, []
    for text in texts(forge):
        users.setdefault(text, []).append("FORGE")
    for (name, version), package in sorted(found.items()):
        parts.append(f"{name} {version}: {package['license']}")
        own = texts(package)
        if not own:
            missing.append(f"{name} {version}")
        for text in own:
            users.setdefault(text, []).append(f"{name} {version}")
    if missing:
        sys.exit(f"No licence file: {', '.join(missing)}")
    for name, file in (item.split("=", 1) for item in args.add):
        parts.append(f"{name}: see below")
        users.setdefault(Path(file).read_text(encoding="utf-8").strip(), []).append(name)
    print(f"FORGE {forge['version']} is licensed under either of the MIT license or the Apache")
    print("License, Version 2.0, at your option. Its binaries are made with what is")
    print("listed below, not all of it on every system, and with Rust's standard")
    print("library, see LICENSES-rust.html.\n")
    print("\n".join(parts))
    for text, names in users.items():
        print(f"\n{'=' * 78}\n{', '.join(names)}\n{'=' * 78}\n\n{text}")


if __name__ == "__main__":
    main()
