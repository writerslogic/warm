# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Set the release version everywhere it must agree, then verify it.

usage: bump-version.py X.Y.Z[-pre]

Updates Cargo.toml, Cargo.lock (offline), package.json with its optionalDependencies, and
package-lock.json and the OpenAPI version, then runs check-versions.py. The wheel version
comes from Cargo.toml.
"""
import importlib.util
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SEMVER = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$")


def dump(path: pathlib.Path, data: dict) -> None:
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


STANDALONE_CRATES = ("bindings/c", "bindings/uniffi", "examples/quickstart/rust", "benchmarks/competitive/sbg_fuzz")


def main(argv: list[str]) -> int:
    if len(argv) != 1 or not SEMVER.match(argv[0]):
        print(__doc__, file=sys.stderr)
        return 2
    version = argv[0]

    cargo = ROOT / "Cargo.toml"
    text = cargo.read_text()
    previous = re.search(r'(?m)^version = "([^"]+)"$', text)
    text, count = re.subn(r'(?m)^version = "[^"]+"$', f'version = "{version}"', text, count=1)
    if count != 1:
        print("no package version found in Cargo.toml", file=sys.stderr)
        return 1
    cargo.write_text(text)

    package_path = ROOT / "package.json"
    package = json.loads(package_path.read_text())
    package["version"] = version
    for name in package.get("optionalDependencies", {}):
        package["optionalDependencies"][name] = version
    dump(package_path, package)

    lock_path = ROOT / "package-lock.json"
    lock = json.loads(lock_path.read_text())
    lock["version"] = version
    root = lock["packages"][""]
    root["version"] = version
    for name in root.get("optionalDependencies", {}):
        root["optionalDependencies"][name] = version
        lock["packages"][f"node_modules/{name}"]["version"] = version
    dump(lock_path, lock)

    openapi_path = ROOT / "docs/server/openapi.json"
    openapi = json.loads(openapi_path.read_text())
    openapi["info"]["version"] = version
    dump(openapi_path, openapi)

    citation = ROOT / "CITATION.cff"
    citation.write_text(re.sub(r"(?m)^version:.*$", f"version: {version}", citation.read_text(), count=1))
    checker = importlib.util.spec_from_file_location("check_versions", ROOT / "scripts/ci/check-versions.py")
    module = importlib.util.module_from_spec(checker)
    checker.loader.exec_module(module)
    engine = re.compile(
        r"(?<![\w@/.-])(warm-rust|warm-python|warm-memory)(`?(?:@|==|\s+)v?)"
        + re.escape(previous.group(1)) + r"(?![\w.-])"
    )
    for path in module.doc_files():
        path.write_text(engine.sub(lambda m: f"{m.group(1)}{m.group(2)}{version}", path.read_text()))

    subprocess.run(["cargo", "update", "--workspace", "--offline"], cwd=ROOT, check=True)
    # Standalone crates that take warm-rust by path keep their own lockfile; their CI builds use
    # --locked, so refresh the local package's entry here.
    for crate in STANDALONE_CRATES:
        subprocess.run(
            ["cargo", "update", "-p", "warm-rust", "--offline", "--manifest-path", str(ROOT / crate / "Cargo.toml")],
            check=True,
        )
    return subprocess.run([sys.executable, str(ROOT / "scripts/ci/check-versions.py")]).returncode


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
