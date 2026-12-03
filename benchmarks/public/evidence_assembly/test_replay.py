# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

from replay import ReplayCase, keyed_rows, selected_budget_headroom
from writerslogic_warm.evidence import EvidenceSpan


class ReplayTests(unittest.TestCase):
    def test_rejects_duplicate_case_ids(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "cases.jsonl"
            path.write_text('{"id":"a"}\n{"id":"a"}\n', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unique case IDs"):
                keyed_rows(path)

    def test_oracle_uses_exactly_the_offered_ranges(self):
        hit = {
            "documentId": "d", "version": "v", "sourceUri": "d",
            "text": "D\n Alpha Beta", "startByte": 0,
        }
        passage = SimpleNamespace(title="D", sentences=["", "Alpha", "Beta"])
        query = SimpleNamespace(hits={"d": hit}, sources={"d": SimpleNamespace(passage=passage)})
        evidence = SimpleNamespace(spans=[EvidenceSpan("d", "v", "d", 3, 8, "Alpha")])
        case = ReplayCase("case", query, [hit], [[(3, 8)]], "", 0, [[("d", 2)]], False)
        self.assertEqual(
            selected_budget_headroom(case, evidence, len), {"gold_sentence_not_offered": 1},
        )
        contexts = []
        case.ranges[0].append((9, 13))
        self.assertEqual(
            selected_budget_headroom(case, evidence, lambda text: contexts.append(text) or len(text)),
            {"incomplete_with_all_sources": 1, "fits_after_inserting_gold_into_incumbent": 1},
        )
        self.assertEqual(contexts, ["D: Alpha Beta\n"])


if __name__ == "__main__":
    unittest.main()
