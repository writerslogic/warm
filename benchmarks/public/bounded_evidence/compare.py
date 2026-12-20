# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Run the two paired comparisons and check the frozen quality and resource ceilings."""

from collections import defaultdict
from hashlib import sha256
import argparse
import json
from pathlib import Path
import subprocess
import sys

import numpy as np

from cohort import AMOUNT, FILES, RESULTS, arguments, prepare
from experiment import CONTROLS, SELECTORS, load_rows, sha
from run import paired


HERE = Path(__file__).resolve().parent
ARMS = (*CONTROLS, *SELECTORS)
RECORD = RESULTS / "bounded_evidence_20261202"


def clusters(labels):
    members = list(range(len(labels)))

    def root(i):
        while i != members[i]:
            i = members[i]
        return i

    owners = {}
    for i, row in enumerate(labels):
        for title in row["support_titles"]:
            previous = owners.setdefault(title, i)
            members[root(i)] = root(previous)
    groups = defaultdict(list)
    for i in range(len(labels)):
        groups[root(i)].append(i)
    return tuple(groups.values())


def compare(outcomes, baseline, groups):
    delta = np.asarray(outcomes, dtype=np.int8) - np.asarray(baseline, dtype=np.int8)
    n = len(groups)
    group_delta = np.array([delta[group].sum() for group in groups])
    group_size = np.array([len(group) for group in groups])
    rng = np.random.default_rng(8917)
    samples = rng.integers(0, n, size=(5000, n))
    changes = group_delta[samples].sum(axis=1) / group_size[samples].sum(axis=1)
    return {**paired(outcomes, baseline),
            "support_cluster_95_pp": (100 * np.percentile(changes, [2.5, 97.5])).tolist()}


def flags(row, n):
    packed = bytes.fromhex(row["answer_exact_bits_little_endian"])
    if len(packed) != (n + 7) // 8:
        raise ValueError("unexpected reader bitset length")
    values = np.unpackbits(np.frombuffer(packed, dtype=np.uint8), bitorder="little")
    if values[n:].any() or values[:n].sum() != row["exact"]:
        raise ValueError("reader bitset disagrees with its report")
    return values[:n]


def compact(values):
    return np.packbits(values, bitorder="little").tobytes().hex()


def report(work, score, reader, baseline_profile, candidate_profile):
    cases = load_rows(score / "pairs.jsonl")
    labels = load_rows(work / "confirm-labels.jsonl")
    summary = json.loads((score / "retrieval.json").read_text())
    read = json.loads(reader.read_text())
    ids = [r["id"] for r in cases]
    if (ids != read["case_ids"] or ids != [r["id"] for r in labels]
            or len(ids) != AMOUNT or len(set(ids)) != AMOUNT):
        raise ValueError("paired query order differs across artifacts")
    if set(read["arms"]) != set(ARMS) or set(summary["arms"]) != set(ARMS):
        raise ValueError("paired comparison is missing an arm")
    groups = clusters(labels)
    evidence = {a: [c["arms"][a]["complete"] for c in cases] for a in ARMS}
    answers = {a: flags(read["arms"][a], len(cases)) for a in ARMS}
    metrics = {"complete": evidence, "answers": answers}
    primary = {}
    comparisons = {}
    for name, rows in metrics.items():
        strongest = max(CONTROLS, key=lambda a: sum(rows[a]))
        per_arm = {arm: compare(rows["joint"], rows[arm], groups) for arm in ARMS if arm != "joint"}
        comparators = [arm for arm in CONTROLS if sum(rows[arm]) == sum(rows[strongest])]
        conservative = min(comparators, key=lambda arm: per_arm[arm]["bootstrap_95_pp"][0])
        primary[name] = {"strongest": conservative, "controls_tied": comparators,
                         **per_arm[conservative], "incumbent": int(sum(rows[conservative])),
                         "candidate": int(sum(rows["joint"]))}
        comparisons[name] = per_arm
    evidence_primary = primary["complete"]
    failures = len(cases) - evidence_primary["incumbent"]
    relative_reduction = ((evidence_primary["candidate"] - evidence_primary["incumbent"]) / failures
                          if failures else 0.0)
    strata = {}
    for key, pred in (
        ("original_title_pair", lambda r: r["routing"]["pair"]),
        ("pair_missing_support", lambda r: r["routing"]["pair_missing_support"]),
        ("pair_contains_support", lambda r: r["routing"]["pair"] and not r["routing"]["pair_missing_support"]),
        ("no_title_pair", lambda r: not r["routing"]["pair"]),
        ("ambiguous_title", lambda r: r["routing"]["ambiguous"]),
        ("gold_no", lambda r: r["negative_answer"]),
    ):
        query_indices = [i for i, row in enumerate(cases) if pred(row)]
        strata[key] = {"cases": len(query_indices), "arms": {
            arm: {"complete": int(sum(evidence[arm][i] for i in query_indices)),
                  "exact": int(sum(answers[arm][i] for i in query_indices)),
                  "complete_candidates": sum(cases[i]["arms"][arm]["candidate_complete"] for i in query_indices)}
            for arm in ARMS
        }}
    limits = {
        "relative_failure_reduction": relative_reduction >= 0.25,
        "answer_delta": primary["answers"]["delta_pp"] >= 5.0,
        "paired_ci": all(comparisons[metric][arm]["bootstrap_95_pp"][0] > 0
                         for metric in metrics for arm in CONTROLS),
    }
    if baseline_profile and candidate_profile:
        base = baseline_profile["arms"]["planned_gap_lead"]
        candidate = candidate_profile["arms"]["joint"]
        limits.update({
            "relative_latency": candidate["total_ms"]["p95"] <= base["total_ms"]["p95"] + 5,
            "relative_rss": candidate_profile["rss_after"]["VmHWM_kib"]
            <= baseline_profile["rss_after"]["VmHWM_kib"] + 32 * 1024,
            "relative_storage": candidate_profile["storage"]["total_bytes"]
            <= baseline_profile["storage"]["total_bytes"] + 1024 * 1024,
            "matched_operations": (candidate["reads"]["max"] <= 12 and candidate["searches"]["max"] <= 5
                                   and candidate["embeddings"]["max"] <= 1 and candidate["tokens"]["max"] <= 256),
        })
    else:
        limits["isolated_profiles"] = False
    return {
        "input": summary["input"], "case_ids": ids, "bootstrap_clusters": len(groups),
        "native_extension_sha256": summary["native_extension_sha256"],
        "largest_cluster": max(map(len, groups)), "relative_evidence_failure_reduction": relative_reduction,
        "cohort_gates": limits, "passed": all(limits.values()), "primary": primary, "paired": comparisons,
        "flag_order_sha256": sha256("\n".join(ids).encode()).hexdigest(),
        "outcomes": {arm: {"complete": sum(evidence[arm]), "exact": int(sum(answers[arm])),
                           "complete_bits": compact(evidence[arm]), "answer_exact_bits": compact(answers[arm])}
                     for arm in ARMS},
        "strata": strata, "retrieval": summary["arms"], "reader": read,
        "profiles": {"incumbent": baseline_profile, "candidate": candidate_profile},
    }


def run(script, *args):
    subprocess.run([sys.executable, str(script), *map(str, args)], check=True)


def verify_source():
    from writerslogic_warm import evidence

    root = HERE.parents[2]
    for line in (RECORD / "incumbent-source.sha256").read_text().splitlines():
        expected, relative = line.split("  ", 1)
        if relative == "src/bindings/python/warm.rs":
            continue
        if sha(root / relative) != expected:
            raise ValueError(f"incumbent source changed: {relative}")
    for line in (RECORD / "confirmation-source.sha256").read_text().splitlines():
        expected, relative = line.split("  ", 1)
        file = Path(evidence.__file__) if relative.endswith("/writerslogic_warm/evidence.py") else root / relative
        if sha(file) != expected:
            raise ValueError(f"confirmation source changed: {relative}")


def main(args):
    verify_source()
    prepare(args, verify=args.prepared)
    previous = RESULTS / "adaptive_retrieval_20261201" / "hotpot-reader.json"
    manifest = json.loads(previous.read_text())["model"]["files"]
    if set(manifest) != {p.name for p in args.flan.iterdir() if p.is_file()}:
        raise ValueError("unexpected files in the reader checkpoint")
    for name, entry in manifest.items():
        if sha(args.flan / name) != entry["sha256"]:
            raise ValueError(f"reader checkpoint does not match the freeze: {name}")
    args.out.mkdir(parents=True, exist_ok=False)
    paths = {}
    for family in FILES:
        directory, work = args.out / family, args.work / family
        score = directory / "score"
        run(HERE / "experiment.py", work, score, "--split", "confirm", "--arms", ",".join(ARMS),
            "--pack", args.pack)
        paths[family] = (work, directory, score)
    from reader import read

    for work, directory, score in paths.values():
        reader = directory / "reader.json"
        read(score / "contexts.jsonl", reader, args.flan, ARMS, args.reader_threads)
    for work, directory, score in paths.values():
        for name in ("planned_gap_lead", "joint"):
            run(HERE / "experiment.py", work, directory / name, "--split", "confirm", "--arms", name,
                "--pack", args.pack, "--profile")
        base = json.loads((directory / "planned_gap_lead" / "retrieval.json").read_text())
        candidate = json.loads((directory / "joint" / "retrieval.json").read_text())
        result = report(work, score, directory / "reader.json", base, candidate)
        (directory / "comparison.json").write_text(json.dumps(result, sort_keys=True, indent=2) + "\n")
    gates = {family: json.loads((directory / "comparison.json").read_text())["cohort_gates"]
             for family, (_, directory, _) in paths.items()}
    (args.out / "gates.json").write_text(json.dumps(gates, sort_keys=True, indent=2) + "\n")
    return all(all(values.values()) for values in gates.values())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    arguments(parser)
    parser.add_argument("--flan", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--prepared", action="store_true")
    parser.add_argument("--reader-threads", type=int, default=3)
    sys.exit(0 if main(parser.parse_args()) else 1)
