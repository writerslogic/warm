# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Current-revision source archive for the optional producer contract."""

from contextlib import closing
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import sqlite3

import zstandard as zstd

from corpus import Passage
from evidence import Connection, PACK, Router, SourceFrames, UNPACK, paragraphs

MAX_SOURCE_BYTES = 1 << 20
MAX_SENTENCES = 4096
MAX_SNAPSHOT_SOURCES = 4096
MAX_SNAPSHOT_BYTES = 32 << 20
MAX_MUTATIONS = 4096
MAX_SNAPSHOT_LINKS = 16384
SCHEMA_VERSION = 1

SCHEMA = """
CREATE TABLE IF NOT EXISTS sources (
    revision INTEGER PRIMARY KEY AUTOINCREMENT,
    occurrence TEXT NOT NULL UNIQUE,
    hash BLOB NOT NULL,
    length INTEGER NOT NULL,
    sentences INTEGER NOT NULL,
    payload BLOB NOT NULL,
    scope TEXT NOT NULL,
    valid_from INTEGER,
    valid_until INTEGER,
    blocked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS links (
    origin INTEGER NOT NULL REFERENCES sources(revision) ON DELETE CASCADE,
    origin_ordinal INTEGER NOT NULL,
    destination INTEGER NOT NULL REFERENCES sources(revision) ON DELETE CASCADE,
    destination_ordinal INTEGER NOT NULL,
    role TEXT NOT NULL,
    scope TEXT NOT NULL,
    valid_from INTEGER,
    valid_until INTEGER,
    required INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS links_origin ON links(origin);
CREATE INDEX IF NOT EXISTS links_destination ON links(destination);
CREATE UNIQUE INDEX IF NOT EXISTS link_identity ON links(
    origin, origin_ordinal, destination, destination_ordinal, role, scope,
    valid_from IS NULL, COALESCE(valid_from, 0), valid_until IS NULL, COALESCE(valid_until, 0), required
);
CREATE TRIGGER IF NOT EXISTS invalidate_required_source BEFORE DELETE ON sources
BEGIN
    UPDATE sources SET blocked=1 WHERE revision IN (
        SELECT origin FROM links WHERE destination=OLD.revision AND required=1 AND origin<>OLD.revision
    );
END;
"""


@dataclass(frozen=True)
class Change:
    occurrence: str
    expect: int | None
    passage: Passage | None
    scope: str = ""
    valid_from: int | None = None
    valid_until: int | None = None


@dataclass(frozen=True)
class Endpoint:
    occurrence: str
    revision: int | None
    sentence: int


@dataclass(frozen=True)
class Relation:
    origin: Endpoint
    target: Endpoint
    role: str
    scope: str = ""
    valid_from: int | None = None
    valid_until: int | None = None
    required: bool = False


@dataclass(frozen=True)
class Citation:
    occurrence: str
    revision: int
    ordinal: int
    source_sha256: str
    start_byte: int
    end_byte: int
    text: str


def bounded_string(value, limit, *, allow_empty=False):
    if not isinstance(value, str) or (not allow_empty and not value) or len(value.encode()) > limit:
        raise ValueError("invalid or oversized string")


def integer(value, low, high):
    if type(value) is not int or not low <= value <= high:
        raise ValueError("invalid or oversized integer")


def check_stop(stop):
    if stop():
        raise InterruptedError("archive operation cancelled")


def interval(start, end):
    for t in (start, end):
        if t is not None:
            integer(t, -(1 << 63), (1 << 63) - 1)
    if start is not None and end is not None and start >= end:
        raise ValueError("inverted effective interval")


class Snapshot:
    def __init__(self, sources, links, tokenizer, scope, at):
        self.identity = [(rev, occ, sha256(p.body.encode()).hexdigest()) for rev, occ, p in sources]
        passages = [p for _, _, p in sources]
        self.scope, self.at = scope, at
        self.frames = SourceFrames(passages, tokenizer)
        self.router = Router(passages, self.frames, links) if passages else None
        self.frames.headers = tuple(p.title + f" [{occ}@{rev}]" for rev, occ, p in sources)
        for doc, label in enumerate(self.frames.headers):
            self.frames.header_cost[doc] = len(tokenizer.encode_ordinary(label + "\n"))

    def select(self, query, order, budget, tokenizer, **options):
        integer(budget, 0, 16384)
        if len(query) > 256 or len(set(order)) != len(order):
            raise ValueError("invalid query term or order count")
        for candidate in order:
            integer(candidate, 0, len(self.identity) - 1)
        if self.router is None:
            check_stop(options.get("stop", lambda: False))
            return paragraphs(self.frames, (), budget, tokenizer)
        return self.router.select(query, order, budget, tokenizer, scope=self.scope, at=self.at, **options)

    def cite(self, doc, ordinal):
        if self.router is None:
            raise ValueError("no sources in snapshot")
        i = self.router.index((doc, ordinal))
        revision, occurrence, digest = self.identity[doc]
        lo, hi = self.frames.spans[i]
        return Citation(occurrence, revision, ordinal, digest, lo, hi, self.frames.read(doc)[lo:hi].decode())


class RevisionArchive:
    def __init__(self, path: Path):
        self.path = path
        with closing(self.connect()) as db, db:
            version = db.execute("PRAGMA user_version").fetchone()[0]
            if version == 0:
                db.executescript(SCHEMA)
                db.execute(f"PRAGMA user_version={SCHEMA_VERSION}")
            elif version != SCHEMA_VERSION:
                raise ValueError("unsupported archive version")

    def connect(self):
        db = sqlite3.connect(self.path)
        db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, MAX_SOURCE_BYTES + (16 << 10))
        db.execute("PRAGMA foreign_keys=ON")
        db.execute("PRAGMA secure_delete=ON")
        return db

    def write(self, changes=(), relations=(), *, stop=lambda: False):
        """Replace current occurrences and install their links together.

        A None endpoint revision references a source inserted in this transaction.
        A supplied revision must still be current when the transaction commits.
        """
        if len(changes) + len(relations) > MAX_MUTATIONS:
            raise ValueError("too many mutations")
        staged = {}
        staged_bytes = 0
        for change in changes:
            check_stop(stop)
            bounded_string(change.occurrence, 1024)
            if change.occurrence in staged:
                raise ValueError("duplicate occurrence in transaction")
            if change.expect is not None:
                integer(change.expect, 1, (1 << 63) - 1)
            bounded_string(change.scope, 1024, allow_empty=True)
            interval(change.valid_from, change.valid_until)
            p = change.passage
            if p is None:
                if change.expect is None:
                    raise ValueError("delete requires a revision")
                staged[change.occurrence] = change.expect, None
                continue
            bounded_string(p.title, 4096)
            if not 0 < len(p.sentences) <= MAX_SENTENCES:
                raise ValueError("invalid sentence count")
            size = len(p.title.encode()) + 1
            for sentence in p.sentences:
                bounded_string(sentence, MAX_SOURCE_BYTES, allow_empty=True)
                size += len(sentence.encode()) + 1
                if size > MAX_SOURCE_BYTES:
                    raise ValueError("source exceeds byte ceiling")
            raw = json.dumps([p.title, p.sentences], separators=(",", ":"), ensure_ascii=False).encode()
            if len(raw) > MAX_SOURCE_BYTES:
                raise ValueError("source image exceeds byte ceiling")
            staged_bytes += len(raw)
            if staged_bytes > MAX_SNAPSHOT_BYTES:
                raise ValueError("staged sources exceed byte ceiling")
            staged[change.occurrence] = change.expect, (
                sha256(raw).digest(), len(raw), len(p.sentences), PACK.compress(raw),
                change.scope, change.valid_from, change.valid_until,
            )
        check_stop(stop)
        with closing(self.connect()) as db, db:
            db.execute("BEGIN IMMEDIATE")
            recorded = {}
            for occurrence, (expect, source) in staged.items():
                check_stop(stop)
                live = db.execute("SELECT revision FROM sources WHERE occurrence=?", (occurrence,)).fetchone()
                if expect != (live[0] if live else None):
                    raise ValueError("source revision conflict")
                if live:
                    db.execute("DELETE FROM sources WHERE revision=?", live)
                if source is not None:
                    recorded[occurrence] = db.execute(
                        """INSERT INTO sources(occurrence,hash,length,sentences,payload,scope,valid_from,valid_until)
                           VALUES (?,?,?,?,?,?,?,?)""",
                        (occurrence, *source),
                    ).lastrowid
            for link in relations:
                check_stop(stop)
                bounded_string(link.role, 128)
                bounded_string(link.scope, 1024, allow_empty=True)
                interval(link.valid_from, link.valid_until)
                if type(link.required) is not bool:
                    raise ValueError("required must be boolean")
                origin = self.endpoint(db, link.origin, recorded)
                destination = self.endpoint(db, link.target, recorded)
                db.execute("INSERT OR IGNORE INTO links VALUES (?,?,?,?,?,?,?,?,?)",
                           (*origin, *destination, link.role, link.scope, link.valid_from, link.valid_until, link.required))
            check_stop(stop)
        return recorded

    @staticmethod
    def endpoint(db, address, recorded):
        bounded_string(address.occurrence, 1024)
        expect = recorded.get(address.occurrence) if address.revision is None else address.revision
        integer(expect, 1, (1 << 63) - 1)
        count = db.execute("SELECT sentences FROM sources WHERE revision=? AND occurrence=?",
                           (expect, address.occurrence)).fetchone()
        if count is None:
            raise ValueError("link references a stale or missing revision")
        integer(address.sentence, 0, count[0] - 1)
        return expect, address.sentence

    def snapshot(self, tokenizer, *, scope="", at=None, stop=lambda: False):
        bounded_string(scope, 1024, allow_empty=True)
        if at is not None:
            integer(at, -(1 << 63), (1 << 63) - 1)
        sources = []
        total_size = 0
        recorded = []
        with closing(self.connect()) as db, db:
            db.execute("BEGIN")
            rows = db.execute(
                """SELECT revision, occurrence, hash, length, payload FROM sources
                   WHERE blocked=0 AND (scope='' OR scope=?)
                   AND (valid_from IS NULL OR valid_from<=?)
                   AND (valid_until IS NULL OR ?<valid_until) ORDER BY occurrence""",
                (scope, at, at),
            )
            for revision, occurrence, digest, size, stored in rows:
                check_stop(stop)
                if len(sources) >= MAX_SNAPSHOT_SOURCES or not 0 < size <= MAX_SOURCE_BYTES:
                    raise ValueError("invalid snapshot source size")
                total_size += size
                if total_size > MAX_SNAPSHOT_BYTES:
                    raise ValueError("snapshot exceeds byte ceiling")
                if zstd.frame_content_size(stored) != size:
                    raise ValueError("invalid compressed source size")
                raw = UNPACK.decompress(stored, max_output_size=size)
                if len(raw) != size or sha256(raw).digest() != digest:
                    raise ValueError("source digest mismatch")
                title, sentences = json.loads(raw)
                passage = Passage(title, tuple(sentences))
                sources.append((revision, occurrence, passage))
            for row in db.execute(
                """SELECT * FROM links WHERE (scope='' OR scope=?)
                   AND (valid_from IS NULL OR valid_from<=?) AND (valid_until IS NULL OR ?<valid_until)
                   ORDER BY origin,origin_ordinal,destination,destination_ordinal,role,scope,valid_from,valid_until,required""",
                (scope, at, at),
            ):
                check_stop(stop)
                if len(recorded) >= MAX_SNAPSHOT_LINKS:
                    raise ValueError("snapshot exceeds link ceiling")
                recorded.append(row)
        check_stop(stop)
        active = {rev for rev, _, _ in sources}
        dependents = {}
        for a, _, b, _, _, _, _, _, required in recorded:
            if required:
                dependents.setdefault(b, set()).add(a)
        invalid = list(dependents.keys() - active)
        for rev in invalid:
            for dependent in dependents.get(rev, ()):
                if dependent in active:
                    active.remove(dependent)
                    invalid.append(dependent)
        sources = [source for source in sources if source[0] in active]
        indices = {rev: i for i, (rev, _, _) in enumerate(sources)}
        links = [Connection((indices[a], ai), (indices[b], bi), role, link_scope, start, end, bool(required))
                 for a, ai, b, bi, role, link_scope, start, end, required in recorded
                 if a in indices and b in indices]
        result = Snapshot(sources, links, tokenizer, scope, at)
        check_stop(stop)
        return result
