# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import unittest

from writerslogic_warm.evidence import _Selector, _source

from budgeted_fill import select as unrestricted
from source_preserving_fill import select


class SourcePreservingFillTests(unittest.TestCase):
    def test_span_reservation_keeps_the_original_sources_at_the_budget_boundary(self):
        question = "When does Harbor crossing reopen on weekends?"
        records = (
            ("crossing", "Harbor crossing", "Harbor crossing reopens at dawn. Weekend sailings end at dusk."
             " Service stops following severe storms."),
            ("catalog", "Harbor catalog", "Public weekend harbor information lists the crossing and supplies a directory."),
            ("workshop", "Workshop", "Engine repairs are scheduled every year."),
        )
        sources = tuple(_source({"documentId": document, "version": "v2", "sourceUri": f"urn:{document}",
                                 "text": text, "startByte": 0, "endByte": len(text.encode()),
                                 "metadata": {"title": title}}, question=question)
                        for document, title, text in records)

        def selector(budget):
            return _Selector(question, sources, lambda text: len(text.split()), budget)

        self.assertIn("workshop", {span.document_id for span in unrestricted(selector(20)).spans})
        for budget in (19, 20, 21):
            with self.subTest(budget=budget):
                result = select(selector(budget))
                self.assertEqual({span.document_id for span in result.spans}, {"crossing"})
                self.assertIn("Weekend sailings end at dusk.", result.context)
                self.assertLessEqual(result.tokens, budget)


if __name__ == "__main__":
    unittest.main()
