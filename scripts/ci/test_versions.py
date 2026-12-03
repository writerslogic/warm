# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""Exercise independent engine and portable SDK releases in an isolated tree."""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class VersionTests(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.tree = pathlib.Path(temporary.name)
        for relative in (
            "scripts/ci/bump-version.py",
            "scripts/ci/check-versions.py",
            "scripts/ci/check-sdk-versions.py",
            "package.json",
            "package-lock.json",
            "pyproject.toml",
            "bindings/embed-models/python/pyproject.toml",
            "bindings/python/warm-sdk/pyproject.toml",
            "bindings/js/warm-sdk/package.json",
            "bindings/js/warm-sdk/package-lock.json",
            "docs/server/openapi.json",
            "integrations/mcp/npm/package.json",
            "integrations/mcp/pypi/pyproject.toml",
            "CITATION.cff",
            "README.md",
            "CONTRIBUTING.md",
            "bindings/js/warm-sdk/README.md",
            "bindings/python/README.md",
        ):
            destination = self.tree / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / relative, destination)
        package = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
        version, msrv = package["version"], package["rust-version"]
        (self.tree / "Cargo.toml").write_text(
            f'[package]\nname = "warm-rust"\nversion = "{version}"\nedition = "2021"\nrust-version = "{msrv}"\n'
        )
        (self.tree / "src").mkdir()
        (self.tree / "src/lib.rs").write_text("")
        # The standalone crates that take warm-rust by path, each with its own lockfile.
        for crate in ("bindings/c", "bindings/uniffi", "examples/quickstart/rust", "benchmarks/competitive/sbg_fuzz"):
            directory = self.tree / crate
            (directory / "src").mkdir(parents=True)
            (directory / "src/lib.rs").write_text("")
            up = "/".join([".."] * len(pathlib.Path(crate).parts))
            (directory / "Cargo.toml").write_text(
                f'[package]\nname = "standalone"\nversion = "0.0.0"\nedition = "2021"\n\n'
                f'[dependencies]\nwarm-rust = {{ path = "{up}" }}\n\n[workspace]\n'
            )
            subprocess.run(
                ["cargo", "generate-lockfile", "--offline", "--manifest-path", str(directory / "Cargo.toml")],
                check=True,
                capture_output=True,
            )

    def run_script(self, name: str, *args: str) -> subprocess.CompletedProcess:
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(self.tree / "target")
        return subprocess.run(
            [sys.executable, str(self.tree / "scripts/ci" / name), *args],
            cwd=self.tree,
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )

    def test_a_stale_standalone_lockfile_is_reported_and_the_bump_refreshes_it(self) -> None:
        lock = self.tree / "bindings/c/Cargo.lock"
        current = tomllib.loads((self.tree / "Cargo.toml").read_text())["package"]["version"]
        lock.write_text(lock.read_text().replace(f'version = "{current}"', 'version = "0.0.1"'))
        result = self.run_script("check-versions.py")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("bindings/c/Cargo.lock records local warm-rust ['0.0.1']", result.stdout + result.stderr)
        result = self.run_script("bump-version.py", "1.2.3")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('name = "warm-rust"\nversion = "1.2.3"', lock.read_text())

    def test_bump_keeps_the_contract_and_package_versions_consistent(self) -> None:
        path = self.tree / "docs/server/openapi.json"
        routes = json.loads(path.read_text())["paths"]
        for version in ("1.2.3", "1.2.4-rc.1"):
            with self.subTest(version=version):
                result = self.run_script("bump-version.py", version)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                contract = json.loads(path.read_text())
                self.assertEqual(contract["info"]["version"], version)
                self.assertEqual(contract["paths"], routes)
                lock = tomllib.loads((self.tree / "Cargo.lock").read_text())
                self.assertEqual(lock["package"][0]["version"], version)
                for tag in (f"v{version}", f"py-v{version}"):
                    checked = self.run_script("check-versions.py", "--tag", tag)
                    self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)
                sdk = self.run_script("check-sdk-versions.py")
                self.assertEqual(sdk.returncode, 0, sdk.stdout + sdk.stderr)

    def test_stale_documented_versions_are_rejected(self) -> None:
        for relative, old, new in (
            ("CITATION.cff", "version: 0.", "version: 9."),
            ("bindings/js/warm-sdk/README.md", "warm-memory@0.", "warm-memory@9."),
            ("bindings/python/README.md", "uv add warm-python\n", "uv add warm-python==9.9.9\n"),
        ):
            with self.subTest(file=relative):
                path = self.tree / relative
                original = path.read_text()
                path.write_text(original.replace(old, new, 1))
                result = self.run_script("check-versions.py")
                path.write_text(original)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(relative, result.stderr)

    def test_stale_contract_is_rejected_before_building(self) -> None:
        path = self.tree / "docs/server/openapi.json"
        contract = json.loads(path.read_text())
        contract["info"]["version"] = "0.0.0"
        path.write_text(json.dumps(contract))
        result = self.run_script("check-versions.py")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("docs/server/openapi.json is 0.0.0", result.stderr)

    def test_stale_or_missing_npm_lock_versions_are_rejected(self) -> None:
        path = self.tree / "package-lock.json"
        original = path.read_text()
        package = json.loads((self.tree / "package.json").read_text())
        cases = (
            ((), "version", "0.0.0"),
            (("packages", ""), "version", "0.0.0"),
            (("packages", ""), "version", None),
            (("packages", ""), "optionalDependencies", {"warm-memory-darwin-arm64": package["version"]}),
            (("packages",), "", None),
        )
        for parents, key, value in cases:
            with self.subTest(parents=parents, key=key, value=value):
                lock = json.loads(original)
                target = lock
                for parent in parents:
                    target = target[parent]
                if value is None:
                    del target[key]
                else:
                    target[key] = value
                path.write_text(json.dumps(lock))
                result = self.run_script("check-versions.py")
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("package-lock.json", result.stderr)

    def test_native_package_and_binary_names_cannot_drift(self) -> None:
        for relative, parents, key in (
            ("package.json", (), "name"),
            ("package.json", ("napi",), "binaryName"),
            ("package-lock.json", (), "name"),
            ("package-lock.json", ("packages", ""), "name"),
        ):
            with self.subTest(relative=relative, parents=parents, key=key):
                path = self.tree / relative
                original = path.read_text()
                manifest = json.loads(original)
                target = manifest
                for parent in parents:
                    target = target[parent]
                target[key] = "warm-sdk"
                path.write_text(json.dumps(manifest))
                result = self.run_script("check-versions.py")
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("binaryName" if key == "binaryName" else "warm-memory", result.stderr)
                path.write_text(original)

    def test_native_platform_package_pins_cannot_drift(self) -> None:
        package_path = self.tree / "package.json"
        package = json.loads(package_path.read_text())
        package["optionalDependencies"] = {"warm-memory-darwin-arm64": package["version"]}
        package_path.write_text(json.dumps(package))
        result = self.run_script("check-versions.py")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("optionalDependencies must pin every", result.stderr)

    def test_native_platform_lock_metadata_must_match(self) -> None:
        path = self.tree / "package-lock.json"
        lock = json.loads(path.read_text())
        name = "warm-memory-linux-arm64-gnu"
        lock["packages"][f"node_modules/{name}"]["libc"] = ["musl"]
        path.write_text(json.dumps(lock))
        result = self.run_script("check-versions.py")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(f"package-lock.json pins the wrong version or platform for {name}", result.stderr)

    def test_sdk_versions_and_shared_tag_match_independently_of_engine(self) -> None:
        version = json.loads((self.tree / "bindings/js/warm-sdk/package.json").read_text())["version"]
        (self.tree / "Cargo.toml").write_text('[package]\nversion = "99.98.97"\n')
        for arguments in ((), ("--tag", f"sdk-v{version}"), ("--tag", f"refs/tags/sdk-v{version}")):
            with self.subTest(arguments=arguments):
                result = self.run_script("check-sdk-versions.py", *arguments)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(json.loads(result.stdout), {"version": version, "problems": 0})

    def test_sdk_tag_requires_exact_version_and_sdk_prefix(self) -> None:
        version = json.loads((self.tree / "bindings/js/warm-sdk/package.json").read_text())["version"]
        for tag in ("sdk-v99.98.97", f"v{version}", f"py-v{version}", f"sdk-v{version}-extra", ""):
            with self.subTest(tag=tag):
                result = self.run_script("check-sdk-versions.py", "--tag", tag)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertEqual(json.loads(result.stdout)["problems"], 1)
                self.assertIn("sdk-v prefix", result.stderr)

    def test_sdk_manifest_names_and_versions_cannot_drift(self) -> None:
        for relative, parents in (
            ("bindings/js/warm-sdk/package.json", ()),
            ("bindings/js/warm-sdk/package-lock.json", ()),
            ("bindings/js/warm-sdk/package-lock.json", ("packages", "")),
            ("bindings/python/warm-sdk/pyproject.toml", ("project",)),
        ):
            path = self.tree / relative
            original = path.read_text()
            for key, replacement in (("name", "writerslogic-warm"), ("version", "99.98.97")):
                with self.subTest(relative=relative, parents=parents, key=key):
                    if relative.endswith(".toml"):
                        manifest = tomllib.loads(original)
                        path.write_text(original.replace(f'{key} = "{manifest["project"][key]}"', f'{key} = "{replacement}"', 1))
                    else:
                        manifest = json.loads(original)
                        target = manifest
                        for parent in parents:
                            target = target[parent]
                        target[key] = replacement
                        path.write_text(json.dumps(manifest))
                    result = self.run_script("check-sdk-versions.py")
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertGreater(json.loads(result.stdout)["problems"], 0)
                    path.write_text(original)

    def test_sdk_runtime_dependencies_are_rejected_in_manifest_and_lock(self) -> None:
        for relative, parents in (
            ("bindings/js/warm-sdk/package.json", ()),
            ("bindings/js/warm-sdk/package-lock.json", ("packages", "")),
        ):
            path = self.tree / relative
            original = path.read_text()
            for field in ("dependencies", "optionalDependencies", "peerDependencies"):
                with self.subTest(relative=relative, field=field):
                    manifest = json.loads(original)
                    target = manifest
                    for parent in parents:
                        target = target[parent]
                    target[field] = {"warm-memory": "0.6.7"}
                    path.write_text(json.dumps(manifest))
                    result = self.run_script("check-sdk-versions.py")
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn(f"must not declare {field}", result.stderr)
            path.write_text(original)

    def test_sdk_install_hooks_and_unreadable_lock_fail_closed(self) -> None:
        path = self.tree / "bindings/js/warm-sdk/package.json"
        original = path.read_text()
        for hook in ("preinstall", "install", "postinstall"):
            with self.subTest(hook=hook):
                manifest = json.loads(original)
                manifest.setdefault("scripts", {})[hook] = "node install.cjs"
                path.write_text(json.dumps(manifest))
                result = self.run_script("check-sdk-versions.py")
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("install lifecycle hooks", result.stderr)
        path.write_text(original)
        lock = self.tree / "bindings/js/warm-sdk/package-lock.json"
        for invalid in ("[", "[]", None):
            with self.subTest(invalid=invalid):
                if invalid is None:
                    lock.unlink()
                else:
                    lock.write_text(invalid)
                result = self.run_script("check-sdk-versions.py")
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertGreater(json.loads(result.stdout)["problems"], 0)
                self.assertIn("must be a readable manifest object", result.stderr)

    def test_sdk_bundled_dependencies_and_locked_install_script_are_rejected(self) -> None:
        for relative, parents, field, value in (
            ("bindings/js/warm-sdk/package.json", (), "bundleDependencies", True),
            ("bindings/js/warm-sdk/package.json", (), "bundledDependencies", ["native-engine"]),
            ("bindings/js/warm-sdk/package-lock.json", ("packages", ""), "hasInstallScript", True),
        ):
            with self.subTest(relative=relative, field=field):
                path = self.tree / relative
                original = path.read_text()
                manifest = json.loads(original)
                target = manifest
                for parent in parents:
                    target = target[parent]
                target[field] = value
                path.write_text(json.dumps(manifest))
                result = self.run_script("check-sdk-versions.py")
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertGreater(json.loads(result.stdout)["problems"], 0)
                path.write_text(original)


if __name__ == "__main__":
    unittest.main()
