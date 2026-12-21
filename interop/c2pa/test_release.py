# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import datetime as dt
import json
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import generator
import release
import security_gate


class ReleaseGate(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name)
        self.now = dt.datetime.now(dt.timezone.utc)
        self.scan = {"descriptor": {"name": "grype", "timestamp": self.now.isoformat(),
                     "db": {"status": {"valid": True, "built": self.now.isoformat()}, "providers": {"nvd": {}}}},
                     "matches": [{"vulnerability": {"id": "CVE-2026-1234", "severity": "High"},
                                  "artifact": {"name": "example", "version": "1.0"}}]}
        binary = self.base / "native"
        binary.write_bytes(b"synthetic binary used only for release-gate testing")
        binary.chmod(0o700)
        chain = self.base / "chain.pem"
        chain.write_bytes(b"-----BEGIN CERTIFICATE-----\nsynthetic gate fixture\n-----END CERTIFICATE-----\n")
        signer_config = self.base / "signer.json"
        signer_config.write_text(json.dumps({"chain_path": str(chain.resolve())}))
        sources = [generator.ROOT / path for path in release.SOURCES]
        self.configuration = {"product_version": generator.PRODUCT_VERSION, "purpose": "assessment",
            "platform": {"system": "Darwin", "version": "27.0", "architecture": "arm64"},
            "profile": release.pin(generator.ROOT / "interop/c2pa/assessment-profile.json"),
            "tools": {name: release.pin(binary) for name in ("jq", "signer", "engine")},
            "files": [release.pin(path) for path in [*sources, chain, signer_config]],
            "claim_signer": [str(binary.resolve()), "--config", str(signer_config.resolve())],
            "c2pa_trust": release.pin(chain), "c2pa_trust_uri": "https://trust.example/claim.pem",
            "tsa_trust": release.pin(chain), "tsa_trust_uri": "https://trust.example/tsa.pem",
            "test_trust": None, "test_trust_uri": None}
        self.configuration["tools"]["python"] = release.pin(sys.executable)

    def configure(self, age):
        scan = json.dumps(self.scan).encode()
        sbom = json.dumps({"bomFormat": "CycloneDX", "metadata": {"properties": [
            {"name": "warm:input-sha256", "value": entry["sha256"]} for entry in self.configuration["tools"].values()]}}).encode()
        previous = security_gate.ledger_for(self.scan, scan, sbom, [], self.now)
        next(iter(previous["records"].values()))["first_detected"] = (self.now - dt.timedelta(days=age)).isoformat()
        ledger = security_gate.ledger_for(self.scan, scan, sbom, [previous], self.now)
        paths = {}
        for name, data in {"scan": scan, "sbom": sbom, "ledger": json.dumps(ledger).encode(), "previous": json.dumps(previous).encode()}.items():
            path = self.base / (name + ".json")
            path.write_bytes(data)
            path.chmod(0o600)
            paths[name] = release.pin(path)
        self.configuration["security"] = {key: value for key, value in paths.items() if key != "previous"}
        self.configuration["security"]["previous"] = [paths["previous"]]
        path = self.base / "release.json"
        path.write_text(json.dumps(self.configuration))
        return path

    @unittest.skipUnless(sys.platform == "darwin", "Pinned release requires macOS")
    def test_actual_release_load_and_packaging_enforce_deadline(self):
        current = self.configure(89)
        output = self.base / "candidate.tar.gz"
        with patch.object(release, "validate_signer"):
            release.package(SimpleNamespace(configuration=current, output=output))
        with tarfile.open(output) as archive:
            self.assertIn("inventory.json", archive.getnames())
        output.unlink()
        overdue = self.configure(90)
        with patch.object(release, "validate_signer", side_effect=AssertionError("Overdue gate must run before signer lookup")):
            with self.assertRaises(generator.Rejected):
                release.package(SimpleNamespace(configuration=overdue, output=output))
        self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
