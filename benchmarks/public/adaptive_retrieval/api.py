# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Run the confirmed plan on a native WARM snapshot and return exact evidence spans."""

import argparse
from collections.abc import Callable
from dataclasses import asdict, dataclass
import json
from pathlib import Path

import tiktoken
import writerslogic_warm as warm

from native import CONTEXT_LIMIT, SOURCE_LIMIT, Query, deliver, open_store
from routes import Titles, read_index
from run import acquire


@dataclass(frozen=True)
class EvidenceSpan:
    document_id: str
    version: str
    source_uri: str | None
    sentence: int
    start_byte: int
    end_byte: int
    text: str


@dataclass(frozen=True)
class Evidence:
    context: str
    spans: tuple[EvidenceSpan, ...]
    tokens: int
    source_reads: int
    source_bytes: int
    searches: int
    embeddings: int
    operations: tuple[str, ...]


class _CitedQuery(Query):
    def __init__(self, snapshot, question, embed, max_reads):
        super().__init__(snapshot, question, embed, max_reads)
        self.revisions = {}

    def record(self, result, key):
        document = super().record(result, key)
        if document is None:
            return None
        if key == "id" and result["chunkCount"] != 1:
            raise ValueError("adaptive evidence expects one retained chunk per source")
        identity = result["version"], result["sourceUri"], result.get("startByte", 0)
        if self.revisions.setdefault(document, identity) != identity:
            raise ValueError("source revision or chunk changed during evidence retrieval")
        return document

    def citations(self, order, selected):
        out = []
        for document in order:
            version, uri, offset = self.revisions[document]
            passage = self.sources[document].passage
            offset += len(passage.title.encode()) + 1
            for ordinal, text in enumerate(passage.sentences):
                end = offset + len(text.encode())
                if (document, ordinal) in selected:
                    out.append(EvidenceSpan(document, version, uri, ordinal, offset, end, text))
                offset = end + 1
        return tuple(out)


def search_evidence(
    snapshot: warm.Warm,
    titles: Titles,
    question: str,
    embed: Callable[[str], list[float]],
    *,
    max_source_reads: int = SOURCE_LIMIT,
    max_context_tokens: int = CONTEXT_LIMIT,
) -> Evidence:
    """Read source-grounded evidence from a dedicated read-only WARM snapshot.

    Do not refresh the snapshot during this call. Title entries and the single retained
    chunk per document come from the same corpus revision. The chunk uses a title line
    and space-joined source sentences with UTF-8 byte lengths in metadata.
    """
    if not snapshot.read_only:
        raise ValueError("evidence retrieval requires a dedicated read-only WARM snapshot")
    if not isinstance(question, str) or not question.strip() or len(question.encode()) > 4096:
        raise ValueError("question must contain 1..=4096 UTF-8 bytes")
    if type(max_source_reads) is not int or not 1 <= max_source_reads <= SOURCE_LIMIT:
        raise ValueError(f"max_source_reads must be 1..={SOURCE_LIMIT}")
    if type(max_context_tokens) is not int or not 1 <= max_context_tokens <= CONTEXT_LIMIT:
        raise ValueError(f"max_context_tokens must be 1..={CONTEXT_LIMIT}")
    query = _CitedQuery(snapshot, question, embed, max_source_reads)
    ordered = acquire("planned_gap_lead", query, titles, None)
    tokenizer = tiktoken.get_encoding("o200k_base")
    delivery, selected = deliver(query, ordered, tokenizer, max_context_tokens, packing="lead")
    return Evidence(delivery.text, query.citations(ordered, selected), delivery.tokens, query.reads,
                    query.source_bytes, query.searches, query.embeddings, tuple(query.trace))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path, help="Directory prepared by dataset.py and run.py")
    parser.add_argument("pack", type=Path)
    parser.add_argument("question")
    parser.add_argument("--max-source-reads", type=int, default=SOURCE_LIMIT)
    parser.add_argument("--max-context-tokens", type=int, default=CONTEXT_LIMIT)
    args = parser.parse_args()
    embedder = warm.Embedder(str(args.pack), max_length=256, threads=2, offline=True)
    aliases = Titles(read_index(args.work / "titles.zst"))
    with open_store(args.work) as reader:
        result = search_evidence(reader, aliases, args.question, embedder.embed_query,
                                 max_source_reads=args.max_source_reads,
                                 max_context_tokens=args.max_context_tokens)
    print(json.dumps(asdict(result), ensure_ascii=True, indent=2))
