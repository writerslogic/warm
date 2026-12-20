# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import tiktoken

from archive import Change, Endpoint, Relation, RevisionArchive
from associations import Exact, Phase, dataset
from compress import EMPTY, POINTS, VOWELS, insert, skeleton, vowel_runs
from corpus import Passage
from direct_route import explicit_pair
from evidence import Router, SourceFrames


class ArchiveChecks(unittest.TestCase):
    def setUp(self):
        self.directory = TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.path = Path(self.directory.name) / "evidence.sqlite"
        self.db = RevisionArchive(self.path)
        self.enc = tiktoken.get_encoding("o200k_base")
        self.assertion = Passage("Dock log", ("Sael might open the eastern café🙂 gate.",))
        self.correction = Passage("Dock log", ("Correction: Sael did not open the gate on 2041-06-17.",))

    def write_pair(self):
        return self.db.write(
            [Change("issued", None, self.assertion, "west"),
             Change("revised", None, self.correction, "west", 10, 20)],
            [Relation(Endpoint("issued", None, 0), Endpoint("revised", None, 0),
                      "corrected-by", "west", 0, 20, True)],
        )

    def test_direction_scope_temporal_bounds_and_exact_provenance(self):
        revisions = self.write_pair()
        for scope, at, count in (("west", 9, 0), ("west", 10, 2), ("west", 19, 2), ("west", 20, 1), ("east", 10, 0)):
            with self.subTest(scope=scope, at=at):
                self.assertEqual(len(self.db.snapshot(self.enc, scope=scope, at=at).identity), count)
        view = self.db.snapshot(self.enc, scope="west", at=10)
        query = ["gate", "opened", "sael"]
        forward = view.select(query, [0], 128, self.enc)
        backward = view.select(query, [1], 128, self.enc)
        self.assertEqual(forward.evidence, {(0, 0), (1, 0)})
        self.assertEqual(backward.evidence, {(1, 0)})
        provenance = view.cite(0, 0)
        self.assertEqual((provenance.occurrence, provenance.revision), ("issued", revisions["issued"]))
        self.assertIn(f'[issued@{revisions["issued"]}]', forward.text)
        self.assertEqual(
            self.assertion.body.encode()[provenance.start_byte:provenance.end_byte],
            self.assertion.sentences[0].encode(),
        )
        self.assertEqual(provenance.text, self.assertion.sentences[0])

    def test_revision_invalidation_stale_links_and_reopen(self):
        ids = self.write_pair()
        old = self.db.snapshot(self.enc, scope="west", at=10)
        new = Passage("Dock log", ("Correction: the western gate remained locked.",))
        changed = self.db.write([Change("revised", ids["revised"], new, "west")])["revised"]
        self.assertGreater(changed, ids["revised"])
        reopened = RevisionArchive(self.path)
        view = reopened.snapshot(self.enc, scope="west", at=12)
        self.assertEqual([occ for _, occ, _ in view.identity], ["revised"])
        self.assertEqual(view.cite(0, 0).text, new.sentences[0])
        self.assertEqual(old.cite(1, 0).text, self.correction.sentences[0])
        with self.assertRaisesRegex(ValueError, "stale"):
            reopened.write(relations=[Relation(Endpoint("issued", ids["issued"], 0),
                                               Endpoint("revised", ids["revised"], 0), "obsolete")])
        reopened.write([Change("revised", changed, None)])
        self.assertEqual(RevisionArchive(self.path).snapshot(self.enc, scope="west", at=12).identity, [])
        restored = reopened.write([Change("revised", None, new, "west")])["revised"]
        self.assertGreater(restored, changed)

    def test_cancellation_after_staging_and_idempotent_relation(self):
        ids = self.write_pair()
        count = 0

        def stop():
            nonlocal count
            count += 1
            return count == 4

        with self.assertRaises(InterruptedError):
            self.db.write([Change("issued", ids["issued"], self.correction, "west")], stop=stop)
        view = RevisionArchive(self.path).snapshot(self.enc, scope="west", at=12)
        self.assertEqual(view.cite(0, 0).text, self.assertion.sentences[0])
        with self.assertRaises(InterruptedError):
            view.select(["gate"], [0], 128, self.enc, stop=lambda: True)
        link = Relation(Endpoint("issued", ids["issued"], 0), Endpoint("revised", ids["revised"], 0),
                        "corrected-by", "west", 0, 20, True)
        self.db.write(relations=[link, link])
        with closing(self.db.connect()) as database:
            self.assertEqual(database.execute("SELECT count(*) FROM links").fetchone()[0], 1)

    def test_concurrent_writers_cannot_apply_a_stale_revision(self):
        start = self.db.write([Change("file", None, self.assertion)])["file"]

        def change(text):
            try:
                self.db.write([Change("file", start, Passage("Dock log", (text,)))])
                return text
            except ValueError as conflict:
                self.assertEqual(str(conflict), "source revision conflict")
                return None

        with ThreadPoolExecutor(2) as pool:
            winners = [result for result in pool.map(change, ("approved", "denied")) if result is not None]
        self.assertEqual(len(winners), 1)
        self.assertEqual(self.db.snapshot(self.enc).cite(0, 0).text, winners[0])

    def test_budget_preserves_required_bundle_at_the_exact_ceiling(self):
        self.write_pair()
        view = self.db.snapshot(self.enc, scope="west", at=10)
        cost = sum(view.frames.header_cost) + sum(view.frames.cost)
        for cap in (cost - 1, cost, cost + 1):
            out = view.select(["gate"], [0], cap, self.enc)
            self.assertLessEqual(len(self.enc.encode_ordinary(out.text)), cap)
            self.assertEqual(len(out.evidence), 0 if cap < cost else 2)

    def test_ambiguous_title_gives_no_untyped_bridge(self):
        passages = [
            Passage("Memo", ("The North Bay account was disputed.",)),
            Passage("North Bay", ("This occurrence relates to a harbor.",)),
            Passage("North-Bay", ("This occurrence relates to a refinery.",)),
        ]
        view = Router(passages, SourceFrames(passages, self.enc))
        self.assertFalse(view.links)
        self.assertEqual(view.select(["disputed"], [0], 128, self.enc).evidence, {(0, 0)})


class EncodingChecks(unittest.TestCase):
    def test_explicit_source_pair_rejects_alias_collisions_and_partial_names(self):
        question = "Which opened first, Éast Dock or North Bay?"
        self.assertEqual(explicit_pair(question, ["North Bay", "Éast Dock", "Dock"]), (1, 0))
        self.assertEqual(explicit_pair(question, ["North Bay", "North-Bay", "Éast Dock"]), ())
        self.assertEqual(explicit_pair("Which opened first, Dock or North Bay?", ["North Bay", "Éast Dock"]), ())

    def test_omitted_run_composition_round_trips(self):
        for word, removed in (("aeIOu", VOWELS), ("Threazion", VOWELS), ("בְּרֵאשִׁית", POINTS), ("xyz", VOWELS)):
            with self.subTest(word=word):
                code = skeleton(word, removed)
                self.assertEqual(insert(code, vowel_runs(word, removed)), word)
        self.assertEqual(skeleton("a", VOWELS), EMPTY)

    def test_equal_memory_phase_size_and_directional_exact_postings(self):
        facts, groups, _ = dataset(128, 99)
        exact = Exact(facts)
        dims = exact.bytes - 21
        code = Phase(sorted(facts), dims, 8, 937, len(facts))
        self.assertLessEqual(code.bytes, exact.bytes)
        self.assertTrue(all(exact.find(row) for row in groups["present"]))
        self.assertFalse(any(exact.find(row) for row in groups["reversed"] + groups["wrong_scope"]))


if __name__ == "__main__":
    unittest.main()
