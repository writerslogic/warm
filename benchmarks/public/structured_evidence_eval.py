# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy>=2,<3", "pyarrow>=20,<30", "tiktoken==0.14.0"]
# ///
"""Paired, cache-only context selection with a source-grounded evidence ablation."""

import argparse
from collections import Counter, defaultdict
import hashlib
import json
import math
from pathlib import Path
import re
import time

import numpy as np
import tiktoken

WORD = re.compile(r"[^\W_]+", re.UNICODE)
STOP = frozenset(
    "a an and are as at be been but by did do does for from had has have how i in is it "
    "its me of on or that the their them they this to was were what when where which who "
    "whom whose will with would you your".split()
)
RULES = (
    "lexical", "vector", "text", "text_set", "adjacency", "rare_entity",
    "entity", "proposition", "combined", "phase",
)
BUDGET = 512
PASSAGE_LIMIT = 12
FRESH_ROWS = 240


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def key(query, text):
    return digest(("query" if query else "passage") + "\0" + text)


def words(text):
    return frozenset(WORD.findall(text.casefold())) - STOP


def cases(suite, data):
    if suite == "locomo-dev":
        conversations = json.loads(data.read_text())[:3]
        for conversation in conversations:
            sample_id = conversation["sample_id"]
            turns = conversation["conversation"]
            passages = [
                (turn["dia_id"], session, number, f'{turn["speaker"]}: {turn["text"]}')
                for session, session_turns in sorted(turns.items())
                if re.fullmatch(r"session_\d+", session)
                for number, turn in enumerate(session_turns)
            ]
            passage_ids = {p[0] for p in passages}
            for number, question in enumerate(conversation["qa"]):
                category = str(question["category"])
                if category not in ("1", "2", "3", "4"):
                    continue
                gold = {v.strip() for e in question.get("evidence", []) for v in re.split("[,;]", e)}
                if gold and gold <= passage_ids:
                    yield f"{sample_id}:{number}", sample_id, question["question"], category, passages, gold
    else:
        import pyarrow.parquet as pq

        rows = pq.read_table(data).to_pylist()
        for row in sorted(rows, key=lambda row: digest("warm-evidence-v1:" + row["id"]))[:FRESH_ROWS]:
            context = row["context"]
            passages = [
                (title, title, 0, title + "\n" + " ".join(part.strip() for part in parts))
                for title, parts in zip(context["title"], context["sentences"], strict=True)
            ]
            facts = row["supporting_facts"]
            gold = set(facts["title"])
            assert gold and gold <= {p[0] for p in passages}, row["id"]
            yield row["id"], row["id"], row["question"], row["type"], passages, gold


def prepare(rows, out):
    seen = set()
    for _, _, prompt, _, passages, _ in rows:
        for is_query, text in [(True, prompt), *((False, p[3]) for p in passages)]:
            k = key(is_query, text)
            if k not in seen:
                seen.add(k)
                out.write(json.dumps({"key": k, "query": is_query, "text": text}) + "\n")


def rank(scores):
    indices = np.argsort(-scores, kind="stable")
    ranks = np.empty(len(indices), dtype=int)
    ranks[indices] = np.arange(1, len(indices) + 1)
    return ranks


def phase_angles(role_pairs, cache):
    if not role_pairs:
        return None
    parts = []
    for role, value in sorted(role_pairs):
        seeds = []
        for symbol in ("role:" + role, "entity:" + value):
            if symbol not in cache:
                raw = hashlib.shake_256(symbol.encode()).digest(256)
                cache[symbol] = np.frombuffer(raw, dtype=np.uint8) * (2 * np.pi / 256)
            seeds.append(cache[symbol])
        parts.append(np.exp(1j * (seeds[0] + seeds[1])))
    return np.angle(np.sum(parts, axis=0))


def structured(text, feature):
    source = text.encode()

    def surface(span):
        return " ".join(WORD.findall(source[span[0]:span[1]].decode().casefold()))

    mentions = {surface(m["span"]) for m in feature["mentions"]}
    roles, predicates = set(), set()
    for proposition in feature["propositions"]:
        if proposition["factuality"] not in ("asserted", "reported"):
            continue
        if proposition["polarity"] != "asserted":
            continue
        predicate = surface(proposition["predicate"])
        for arg in proposition["arguments"]:
            value = surface(arg["span"])
            if value and (arg.get("entity") or value in mentions):
                roles.add((arg["role"], value))
                predicates.add(predicate)
    return mentions - {""}, roles, predicates - {""}


def build_passages(passages, features, enc):
    bodies = [text for _, _, _, text in passages]
    cache = {}
    tokens = [Counter(w for w in WORD.findall(body.casefold()) if w not in STOP) for body in bodies]
    structure = [structured(body, features[key(False, body)]) for body in bodies]
    phases = [phase_angles(roles, cache) for _, roles, _ in structure]
    costs = np.array([len(enc.encode_ordinary(body + "\n")) for body in bodies])
    vectors = np.array([features[key(False, body)]["embedding"] for body in bodies], dtype=np.float32)
    df = Counter(word for body in tokens for word in body)
    sizes = np.array([sum(body.values()) for body in tokens])
    return tokens, structure, phases, costs, vectors, df, sizes


def select(rule, order, relevance, query_terms, idf, passages, pool, timings):
    terms, structured_data, phases, costs, _, df, _ = pool
    covered = set()
    chosen = []
    remaining = BUDGET
    start = time.perf_counter_ns()
    frontier = list(order)
    rare = {w for w, n in df.items() if 2 <= n <= max(3, len(terms) // 20)}
    query_mass = sum(idf.values()) or 1
    while frontier and len(chosen) < PASSAGE_LIMIT:
        frontier = [i for i in frontier if costs[i] <= remaining]
        if not frontier:
            break
        if rule in ("lexical", "vector", "text") or not chosen:
            selected = frontier[0]
        else:
            def value(i):
                uncovered = (query_terms & terms[i].keys()) - covered
                gain = sum(idf[w] for w in sorted(uncovered)) / query_mass
                hints = 0.0
                entities, roles, predicates = structured_data[i]
                for j in (() if rule == "text_set" else chosen):
                    # The bridge leads from a selected query-bearing passage to a passage
                    # that can contribute evidence. A repeated/circular bridge has no extra votes.
                    if not (query_terms & terms[j].keys()):
                        continue
                    other_entities, other_roles, other_predicates = structured_data[j]
                    if rule == "adjacency" and passages[i][1] == passages[j][1]:
                        hints = max(hints, float(abs(passages[i][2] - passages[j][2]) == 1))
                    elif rule == "rare_entity" and rare & terms[i].keys() & terms[j].keys():
                        hints = 1.0
                    elif rule in ("entity", "combined") and entities & other_entities:
                        hints = max(hints, 0.5)
                    if rule in ("proposition", "combined", "phase") and predicates - other_predicates:
                        if rule == "phase" and phases[i] is not None and phases[j] is not None:
                            sim = np.cos(phases[i] - phases[j]).mean()
                            hints = max(hints, min(1.0, max(0.0, 2 * sim - 0.25)))
                        elif rule != "phase" and roles & other_roles:
                            hints = 1.0
                return relevance[i] + 0.35 * gain + 0.10 * hints

            selected = max(frontier, key=value)
        frontier.remove(selected)
        chosen.append(selected)
        remaining -= costs[selected]
        covered.update(query_terms & terms[selected].keys())
    timings.append((time.perf_counter_ns() - start) / 1000)
    return {passages[i][0] for i in chosen}, BUDGET - int(remaining)


def evaluate(rows, features, suite):
    enc = tiktoken.get_encoding("o200k_base")
    results, elapsed = defaultdict(list), defaultdict(list)
    corpus_key = None
    for question_id, current, prompt, category, passages, gold in rows:
        if current != corpus_key:
            pool = build_passages(passages, features, enc)
            corpus_key = current
        terms, _, _, _, vectors, df, sizes = pool
        query = words(prompt)
        idf = {w: math.log1p((len(terms) - df[w] + 0.5) / (df[w] + 0.5)) for w in sorted(query)}
        normalizer = 1.2 * (0.25 + 0.75 * sizes / max(1.0, sizes.mean()))
        lexical = np.array([
            sum(2.2 * idf[w] * body[w] / (body[w] + normalizer[i]) for w in sorted(query & body.keys()))
            for i, body in enumerate(terms)
        ])
        dense = vectors @ np.asarray(features[key(True, prompt)]["embedding"], dtype=np.float32)
        relevance = 30 / (60 + rank(lexical)) + 30 / (60 + rank(dense))
        order = np.argsort(-relevance, kind="stable")[:50].tolist()
        control_orders = {
            "lexical": np.argsort(-lexical, kind="stable")[:50].tolist(),
            "vector": np.argsort(-dense, kind="stable")[:50].tolist(),
        }
        for name in RULES:
            retrieved, tokens = select(
                name, control_orders.get(name, order), relevance, query, idf, passages, pool, elapsed[name]
            )
            results[name].append((question_id, category, gold <= retrieved, len(gold & retrieved) / len(gold), tokens))
    report = {"suite": suite, "token_budget": BUDGET, "max_passages": PASSAGE_LIMIT, "questions": len(results["text"])}
    report["variants"] = {}
    for name, rows in results.items():
        groups = {}
        pairs = list(zip(rows, results["text"], results["text_set"], results["proposition"], strict=True))
        for group in ["all", *sorted({r[1] for r in rows})]:
            chosen = [pair for pair in pairs if group == "all" or pair[0][1] == group]
            groups[group] = {
                "n": len(chosen),
                "complete": sum(pair[0][2] for pair in chosen),
                "mean_evidence_recall": float(np.mean([pair[0][3] for pair in chosen])),
                "mean_context_tokens": float(np.mean([pair[0][4] for pair in chosen])),
            }
            for idx, control in enumerate(("text", "text_set", "proposition"), start=1):
                gained = sum(pair[0][2] and not pair[idx][2] for pair in chosen)
                lost = sum(pair[idx][2] and not pair[0][2] for pair in chosen)
                changed = gained + lost
                prob = 2 * sum(math.comb(changed, i) for i in range(min(gained, lost) + 1)) / (2 ** changed)
                groups[group][f"paired_vs_{control}"] = {
                    "gained": gained, "lost": lost, "exact_p": min(1.0, prob),
                }
        report["variants"][name] = {
            "groups": groups,
            "selector_p50_us": float(np.percentile(elapsed[name], 50)),
            "selector_p95_us": float(np.percentile(elapsed[name], 95)),
        }
    report["cache"] = {
        "records": len(features),
        "mean_embedding_us": float(np.mean([value["embedding_us"] for value in features.values()])),
        "mean_extraction_us": float(np.mean([value["analysis_us"] for value in features.values()])),
        "proposition_rows": sum(bool(value["propositions"]) for value in features.values()),
        "explicit_link_rows": sum(bool(value["links"]) for value in features.values()),
        "structure_json_bytes": sum(len(json.dumps([v["mentions"], v["propositions"], v["links"]])) for v in features.values()),
    }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["locomo-dev", "hotpot-fresh"])
    parser.add_argument("data", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--features", type=Path, help="cache emitted by the offline feature adapter")
    args = parser.parse_args()
    rows = cases(args.suite, args.data)
    if args.features is None:
        with args.out.open("w") as out:
            prepare(rows, out)
    else:
        features = {}
        with args.features.open() as cached:
            for line in cached:
                feature = json.loads(line)
                features[feature["key"]] = feature
        report = evaluate(rows, features, args.suite)
        report["data_sha256"] = hashlib.sha256(args.data.read_bytes()).hexdigest()
        report["cache_bytes"] = args.features.stat().st_size
        args.out.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
