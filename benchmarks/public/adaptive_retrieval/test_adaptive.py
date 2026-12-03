# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import tempfile
import unittest

import tiktoken
import writerslogic_warm as warm

from api import search_evidence
from routes import Titles


def document(key, title, *sentences, version="one"):
    return {
        "id": key, "text": title + "\n" + " ".join(sentences), "version": version,
        "sourceUri": "urn:evidence:" + key, "metadata": {"title": title,
        "lengths": [len(s.encode()) for s in sentences]}, "embeddings": [[1, 0, 0]],
    }


class AdaptiveEvidenceTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        options = {"embedding_dimensions": 3, "experience_form_state": False}
        self.writer = warm.Warm(256, self.directory.name, **options)
        self.addCleanup(self.writer.close)
        self.open_reader = lambda: warm.Warm.open_read_only(256, self.directory.name, **options)

    @staticmethod
    def embed(_text):
        return [1.0, 0.0, 0.0]

    def test_exact_title_route_respects_budgets_and_cites_the_retained_revision(self):
        a = document("a", "North Harbor", "The café 🙂 near North Harbor opens on Tuesday.")
        b = document("b", "South Harbor", "South Harbor opens on Wednesday.")
        self.writer.memorize_documents([a, b])
        titles = Titles({"north harbor": ["a"], "south harbor": ["b"]})
        question = "Do North Harbor and South Harbor open on the same day?"
        with self.open_reader() as reader:
            result = search_evidence(reader, titles, question, self.embed, max_source_reads=2)
            self.assertEqual(result.operations, ("exact_pair",))
            self.assertEqual((result.source_reads, result.embeddings), (2, 0))
            self.assertEqual({s.document_id for s in result.spans}, {"a", "b"})
            for span in result.spans:
                item = reader.get_document(span.document_id)
                self.assertEqual((span.version, span.source_uri), (item["version"], item["sourceUri"]))
                raw = item["text"].encode()
                self.assertEqual(raw[span.start_byte:span.end_byte].decode(), span.text)
                self.assertIn(span.text, result.context)
            encode = tiktoken.get_encoding("o200k_base").encode_ordinary
            for budget in (result.tokens - 1, result.tokens, result.tokens + 1):
                bounded = search_evidence(reader, titles, question, self.embed, max_context_tokens=budget)
                self.assertLessEqual(len(encode(bounded.context)), budget)
            for budget in (1, 11, 12):
                bounded = search_evidence(reader, titles, question, self.embed, max_source_reads=budget)
                self.assertLessEqual(bounded.source_reads, budget)
            for options in ({"max_source_reads": 13}, {"max_context_tokens": 257}):
                with self.assertRaises(ValueError):
                    search_evidence(reader, titles, question, self.embed, **options)
        self.writer.memorize_document(document("a", "North Harbor", "The café opens on Friday.", version="two"))
        with self.open_reader() as reader:
            updated = search_evidence(reader, titles, question, self.embed)
            self.assertEqual({s.version for s in updated.spans if s.document_id == "a"}, {"two"})
            self.assertIn("Friday.", updated.context)

    def test_same_alias_keeps_competing_entity_bindings_open(self):
        self.writer.memorize_documents([
            document("film", "Summer Crossing", "Summer Crossing was directed by Jordan Lee."),
            document("lee1", "Jordan Lee (director)", "Jordan Lee was born in Lagos."),
            document("lee2", "Jordan Lee (editor)", "Jordan Lee was born in Accra."),
        ])
        aliases = Titles({"summer crossing": ["film"], "jordan lee": ["lee1", "lee2"]})
        with self.open_reader() as reader:
            result = search_evidence(reader, aliases,
                                     "Where was the director of Summer Crossing born?", self.embed)
        self.assertIn("reopened_binding", result.operations)
        self.assertGreater(result.embeddings, 0)
        self.assertEqual({s.document_id for s in result.spans}, {"film", "lee1", "lee2"})

    def test_revision_probe_keeps_distinct_observations(self):
        self.writer.memorize_documents([
            document("notice", "Harbor Board", "Harbor Board scheduled the crossing with Mina Vale."),
            document("schedule", "Mina Vale", "Mina Vale stated the departure was Tuesday."),
            document("revision", "Revised minutes", "Harbor Board corrected the departure to Wednesday."),
        ])
        aliases = Titles({"harbor board": ["notice"], "mina vale": ["schedule"], "revised minutes": ["revision"]})
        with self.open_reader() as reader:
            result = search_evidence(reader, aliases, "What was the revised Harbor Board departure?", self.embed)
        self.assertIn("revision_probe", result.operations)
        self.assertIn("Tuesday.", result.context)
        self.assertIn("Wednesday.", result.context)


if __name__ == "__main__":
    unittest.main()
