# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import copy
import importlib.util
import json
import os
import shutil
import stat
import struct
import subprocess
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("generator", HERE / "generator.py")
generator = importlib.util.module_from_spec(spec)
spec.loader.exec_module(generator)
ROOT = HERE.parents[1]


def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)


def image(width=1, height=1):
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(b"\0\0\0\0")) + chunk(b"IEND", b"")


class Boundaries(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.base = Path(self.directory.name)

    def test_input_size_limits_and_symlink_fifo_rejection(self):
        path = self.base / "input"
        for count in (31, 32, 33):
            path.write_bytes(b"x" * count)
            if count <= 32:
                self.assertEqual(len(generator.read_file(path, 32)), count)
            else:
                with self.assertRaises(generator.Rejected):
                    generator.read_file(path, 32)
        link = self.base / "link"
        link.symlink_to(path)
        with self.assertRaises(OSError):
            generator.read_file(link, 32)
        fifo = self.base / "fifo"
        os.mkfifo(fifo)
        with self.assertRaises(generator.Rejected):
            generator.read_file(fifo, 32)

    def test_mutating_input_fails_before_use(self):
        path = self.base / "input"
        path.write_bytes(b"stable")
        original = os.read
        def mutate(descriptor, size):
            value = original(descriptor, size)
            path.write_bytes(b"mutated")
            return value
        with patch.object(generator.os, "read", side_effect=mutate):
            with self.assertRaises(generator.Rejected):
                generator.read_file(path, 32)

    def test_png_limits_and_malformed_content(self):
        for pixels in (generator.MAX_PIXELS - 1, generator.MAX_PIXELS, generator.MAX_PIXELS + 1):
            if pixels <= generator.MAX_PIXELS:
                generator.png(image(pixels))
            else:
                with self.assertRaises(generator.Rejected):
                    generator.png(image(pixels))
        valid = image()
        for invalid in (b"not a PNG", valid[:-1], valid + b"trailing", image(0), valid[:20] + bytes([valid[20] ^ 1]) + valid[21:]):
            with self.subTest(length=len(invalid)):
                with self.assertRaises(generator.Rejected):
                    generator.png(invalid)

    def test_pin_rejects_changes_and_writable_configuration(self):
        path = self.base / "component"
        path.write_bytes(b"original")
        entry = {"path": str(path), "sha256": generator.digest(b"original")}
        generator.pin_file(entry)
        path.write_bytes(b"changed")
        with self.assertRaises(generator.Rejected):
            generator.pin_file(entry)
        path.write_bytes(b"original")
        path.chmod(0o666)
        with self.assertRaises(generator.Rejected):
            generator.pin_file(entry)

    def test_publication_is_atomic_and_does_not_overwrite(self):
        source = self.base / "staged"
        source.write_bytes(b"validated")
        source.chmod(0o600)
        output = self.base / "result.png"
        location = generator.output_location(output)
        self.addCleanup(os.close, location[1])
        output.write_bytes(b"concurrent writer")
        with self.assertRaises(FileExistsError):
            generator.publish(source, location)
        self.assertEqual(output.read_bytes(), b"concurrent writer")
        output.unlink()
        generator.publish(source, location)
        self.assertEqual(output.read_bytes(), b"validated")
        self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o600)

    def test_parent_directory_replacement_is_rejected(self):
        directory = self.base / "out"
        directory.mkdir()
        location = generator.output_location(directory / "result.png")
        self.addCleanup(os.close, location[1])
        directory.rename(self.base / "old")
        directory.mkdir()
        source = self.base / "staged"
        source.write_bytes(b"validated")
        with self.assertRaises(generator.Rejected):
            generator.publish(source, location)
        self.assertFalse((directory / "result.png").exists())

    def test_other_account_writable_output_directory_is_rejected(self):
        directory = self.base / "shared"
        directory.mkdir(mode=0o777)
        directory.chmod(0o777)
        with self.assertRaises(generator.Rejected):
            generator.output_location(directory / "result.png")

    @unittest.skipUnless(Path("/opt/homebrew/bin/python3").exists(), "Production Python runtime is required")
    def test_production_launcher_ignores_python_environment_injection(self):
        marker = self.base / "injected"
        (self.base / "sitecustomize.py").write_text("from pathlib import Path\nPath(" + repr(str(marker)) + ").write_text('injected')\n")
        environment = dict(os.environ, PYTHONPATH=str(self.base), PYTHONHOME=str(self.base))
        result = subprocess.run(["bash", str(ROOT / "scripts/sign-c2pa-asset.sh"), "--version"],
                                env=environment, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertFalse(marker.exists())

    def test_duplicate_json_and_missing_mode_fail_closed(self):
        with self.assertRaises(generator.Rejected):
            generator.parse_json(b'{"sha256":"a","sha256":"b"}')
        result = subprocess.run(["bash", str(ROOT / "scripts/sign-c2pa-asset.sh")], capture_output=True)
        self.assertNotEqual(result.returncode, 0)

    def test_cleanup_never_follows_a_replaced_root_or_child_symlink(self):
        outside = self.base / "outside"
        outside.mkdir()
        sentinel = outside / "retain"
        sentinel.write_bytes(b"protected")
        before = outside.stat().st_mode
        with generator.private_directory(dir=self.base) as temporary:
            (Path(temporary) / "link").symlink_to(outside, target_is_directory=True)
        self.assertEqual(sentinel.read_bytes(), b"protected")
        renamed = self.base / "original"
        with self.assertRaises(OSError):
            with generator.private_directory(dir=self.base) as temporary:
                path = Path(temporary)
                path.rename(renamed)
                path.symlink_to(outside, target_is_directory=True)
        self.assertEqual(sentinel.read_bytes(), b"protected")
        self.assertEqual(outside.stat().st_mode, before)


@unittest.skipUnless(shutil.which("jq"), "jq is required")
class ReportPolicy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Produced by the engine over assets/logo/warm-logo.png with the published
        # C2PA test certificate and no trust list, so it carries signingCredential.untrusted.
        cls.original = json.loads((HERE / "fixtures/detailed-report.json").read_text())
        cls.memory_digest = generator.digest((ROOT / "docs/reference/fixtures/w3c-sample.json").read_bytes())

    def accepts(self, report, development):
        command = ["jq", "-e", "--arg", "digest", self.memory_digest, "--arg", "product", generator.PRODUCT_NAME,
                   "--arg", "version", generator.PRODUCT_VERSION, "--arg", "spec", generator.SPEC_VERSION,
                   "--arg", "provenance_label", generator.PROVENANCE_LABEL,
                   "--arg", "provenance_profile", generator.PROVENANCE_PROFILE,
                   "--argjson", "allow_untrusted", json.dumps(development), "-f", str(HERE / "validate-active-manifest.jq")]
        result = subprocess.run(command, input=json.dumps(report).encode(), capture_output=True)
        return result.returncode == 0

    def test_development_is_explicit_and_production_rejects_untrusted_roles(self):
        self.assertTrue(self.accepts(self.original, True))
        self.assertFalse(self.accepts(self.original, False))
        trusted = copy.deepcopy(self.original)
        def clear(value):
            if isinstance(value, dict):
                if "failure" in value:
                    value["failure"] = []
                for nested in value.values():
                    clear(nested)
            elif isinstance(value, list):
                for nested in value:
                    clear(nested)
        clear(trusted)
        self.assertTrue(self.accepts(trusted, False))

    def test_reference_digest_and_status_mutations_are_rejected(self):
        for mutate in ("opened_hash", "memory_digest", "signature", "asset_binding", "other_failure",
                       "actions_incomplete", "opened_source_type", "generator_name", "spec_version",
                       "provenance_profile"):
            report = copy.deepcopy(self.original)
            manifest = report["manifests"][report["active_manifest"]]
            if mutate == "opened_hash":
                manifest["assertion_store"]["c2pa.actions.v2"]["actions"][0]["parameters"]["ingredients"][0]["hash"] = "AAAA"
            elif mutate == "memory_digest":
                manifest["assertion_store"][generator.PROVENANCE_LABEL]["memoryDigest"] = "0" * 64
            elif mutate == "provenance_profile":
                manifest["assertion_store"][generator.PROVENANCE_LABEL]["profile"] = "urn:hms:provenance:v1"
            elif mutate in ("signature", "asset_binding"):
                code = "claimSignature.validated" if mutate == "signature" else "assertion.dataHash.match"
                results = report["validation_results"]["activeManifest"]
                results["success"] = [entry for entry in results["success"] if entry["code"] != code]
            elif mutate == "actions_incomplete":
                manifest["assertion_store"]["c2pa.actions.v2"]["allActionsIncluded"] = False
            elif mutate == "opened_source_type":
                manifest["assertion_store"]["c2pa.actions.v2"]["actions"][0]["digitalSourceType"] = (
                    "http://cv.iptc.org/newscodes/digitalsourcetype/digitalCapture")
            elif mutate == "generator_name":
                manifest["claim"]["claim_generator_info"]["name"] = "Holographic Memory asset signing"
            elif mutate == "spec_version":
                manifest["claim"]["claim_generator_info"]["specVersion"] = "2.3"
            else:
                report["validation_results"]["activeManifest"]["failure"].append({"code": "claimSignature.mismatch"})
            with self.subTest(mutation=mutate):
                self.assertFalse(self.accepts(report, True))


class TrustSetTest(unittest.TestCase):
    PEM = b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n"

    def test_ingredients_use_only_the_named_lists_and_the_test_root_only_verifies(self):
        trust = generator.trust_sets(self.PEM, "https://lists.example/claim.pem", self.PEM,
                                     "https://lists.example/tsa.pem", self.PEM, "session-test-certificates")
        self.assertEqual([(entry["kind"], entry["uri"]) for entry in trust["sign"]],
                         [("manifest", "https://lists.example/claim.pem"), ("tsa", "https://lists.example/tsa.pem")])
        self.assertEqual(trust["verify"], [*trust["sign"], {"kind": "manifest", "uri": "session-test-certificates",
                                                             "pem": self.PEM.decode()}])

    def test_unnamed_duplicate_or_malformed_lists_are_rejected(self):
        for claim_uri, tsa_uri, tsa in (("", "t", self.PEM), ("same", "same", self.PEM), ("has space", "t", self.PEM),
                                         ("c", "t", b"not a certificate"), ("c" * 513, "t", self.PEM)):
            with self.subTest(claim_uri=claim_uri[:8], tsa_uri=tsa_uri), self.assertRaises(generator.Rejected):
                generator.trust_sets(self.PEM, claim_uri, tsa, tsa_uri)


if __name__ == "__main__":
    unittest.main()
