# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import copy
import datetime as dt
import importlib.util
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import security_gate as gate


class Remediation(unittest.TestCase):
    def setUp(self):
        self.now = dt.datetime(2026, 10, 26, tzinfo=dt.timezone.utc)
        self.report = {"descriptor": {"name": "grype", "timestamp": self.now.isoformat(),
                        "db": {"status": {"valid": True, "built": self.now.isoformat()}, "providers": {"nvd": {}}}},
                       "matches": [{"vulnerability": {"id": "CVE-2026-1234", "severity": "High", "cvss": [{"version": "3.1", "metrics": {"baseScore": 7.5}}]},
                                    "artifact": {"name": "example", "version": "1.0"}}]}
        self.scan = json.dumps(self.report).encode()
        self.sbom = b'{"bomFormat":"CycloneDX"}'

    def ledger(self):
        return gate.ledger_for(self.report, self.scan, self.sbom, [], self.now)

    def test_deadline_minus_one_at_and_after(self):
        for days in (89, 90, 91):
            previous = self.ledger()
            record = next(iter(previous["records"].values()))
            record["first_detected"] = (self.now - dt.timedelta(days=days)).isoformat()
            current = gate.ledger_for(self.report, self.scan, self.sbom, [previous], self.now)
            with self.subTest(days=days):
                if days < 90:
                    self.assertEqual(gate.check(self.report, self.scan, self.sbom, current, [previous], self.now)["overdue"], 0)
                else:
                    with self.assertRaises(gate.Rejected):
                        gate.check(self.report, self.scan, self.sbom, current, [previous], self.now)

    def test_reset_deleted_history_and_changed_inputs_fail(self):
        previous = self.ledger()
        next(iter(previous["records"].values()))["first_detected"] = (self.now - dt.timedelta(days=89)).isoformat()
        reset = self.ledger()
        for ledger in (reset, dict(reset, records={})):
            with self.assertRaises(gate.Rejected):
                gate.check(self.report, self.scan, self.sbom, ledger, [previous], self.now)
        with self.assertRaises(gate.Rejected):
            gate.check(self.report, self.scan + b" ", self.sbom, previous, [], self.now)
        with self.assertRaises(gate.Rejected):
            gate.check(self.report, self.scan, self.sbom + b" ", previous, [], self.now)

    def test_stale_missing_nvd_and_invalid_classification_fail(self):
        variants = []
        stale = copy.deepcopy(self.report)
        stale["descriptor"]["timestamp"] = (self.now - dt.timedelta(days=2)).isoformat()
        variants.append(stale)
        missing = copy.deepcopy(self.report)
        missing["descriptor"]["db"]["providers"] = {}
        variants.append(missing)
        unknown = copy.deepcopy(self.report)
        unknown["matches"][0]["vulnerability"]["severity"] = "Unknown"
        variants.append(unknown)
        for report in variants:
            with self.assertRaises(gate.Rejected):
                gate.findings(report, self.now)

    def test_fixed_finding_retains_its_detection_history(self):
        previous = self.ledger()
        fixed = copy.deepcopy(self.report)
        fixed["matches"] = []
        data = json.dumps(fixed).encode()
        ledger = gate.ledger_for(fixed, data, self.sbom, [previous], self.now)
        self.assertEqual(ledger["records"], previous["records"])
        self.assertEqual(gate.check(fixed, data, self.sbom, ledger, [previous], self.now)["findings"], 0)


if __name__ == "__main__":
    unittest.main()
