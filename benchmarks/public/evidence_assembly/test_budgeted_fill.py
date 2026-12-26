# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import writerslogic_warm as warm
from writerslogic_warm.evidence import _group_documents, _Selector, _source

from budgeted_fill import reserve, select


class BudgetedFillTests(unittest.TestCase):
    def test_budget_boundary_with_competing_additions_from_one_source(self):
        options = (
            ((4, 5, ("short",)), (6, 8, ("full",))),
            ((4, 4, ("complement",)),),
        )
        self.assertEqual(reserve(options, 9), ("short", "complement"))
        self.assertEqual(reserve(options, 10), ("full", "complement"))
        self.assertEqual(reserve(options, 11), ("full", "complement"))

    def test_native_scope_revision_and_utf8_cut(self):
        question = "What does Café Marée serve in winter?"
        with TemporaryDirectory() as directory, warm.Warm(256, str(Path(directory) / "store")) as store:
            for document, project, version, text in (
                ("menu", "reef", "v1", "Café Marée serves bread in winter."),
                ("menu", "reef", "v2", "Café Marée serves pâté in winter. Reservations open on Friday."),
                ("outside", "offshore", "v9", "Café Marée serves lobster in winter."),
            ):
                store.memorize_document({"id": document, "version": version, "text": text,
                                         "sourceUri": f"urn:{document}",
                                         "metadata": {"title": "Café Marée", "project": project}})
            acquired = warm.acquire_evidence_candidates(
                store, question, options={"filter": {"project": "reef"}, "documentIds": ["menu", "outside"]},
            )
            sources = tuple(_group_documents(_source(hit, question=question) for hit in acquired.hits))
            budget = 96
            delivery = select(_Selector(question, sources, len, budget))
            self.assertTrue(delivery.spans)
            self.assertIn("pâté", delivery.context)
            self.assertIn("Reservations open", delivery.context)
            self.assertEqual(delivery.tokens, len(delivery.context))
            self.assertLessEqual(delivery.tokens, budget)
            retained = store.get_document("menu")["text"].encode()
            for span in delivery.spans:
                self.assertEqual((span.document_id, span.version, span.source_uri), ("menu", "v2", "urn:menu"))
                self.assertEqual(span.text.encode(), retained[span.start_byte:span.end_byte])


if __name__ == "__main__":
    unittest.main()
