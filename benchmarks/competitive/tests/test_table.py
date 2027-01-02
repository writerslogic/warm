# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""The table must be a pure function of the committed results files: every cell recomputes from
its cited file, every cited key path resolves, every cited file is tracked by git, and the
committed COMPARISON.md equals a fresh generation."""

import json
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from warmbench import analyze, jsvector, registry, table  # noqa: E402
from warmbench.common import ROOT  # noqa: E402

HAVE_RESULTS = bool(list(table.RESULTS.glob("*.json"))) and table.CELLS.exists()


def resolve(data, path):
    """Resolve `a.b[*].c[3]` or `a[flag]` against parsed JSON; `[*]` fans out. Returns the matched values."""
    nodes = [data]
    for part in re.findall(r"[^.\[\]]+|\[[^\]]*\]", path):
        nxt = []
        for node in nodes:
            if part == "[*]":
                nxt += list(node)
            elif part.startswith("[") and part[1:-1].isdigit():
                nxt.append(node[int(part[1:-1])])
            elif part.startswith("["):
                # `[flag]` keeps the list items whose `flag` is truthy (analyze.py
                # writes serve_rounds[graph_built] for rounds that built the graph).
                nxt += [item for item in node if isinstance(item, dict) and item.get(part[1:-1])]
            else:
                key = part
                if isinstance(node, dict) and key in node:
                    nxt.append(node[key])
                elif isinstance(node, list):
                    for item in node:
                        if isinstance(item, dict) and key in item:
                            nxt.append(item[key])
                else:
                    raise KeyError(f"{path}: {key}")
        nodes = nxt
    return nodes


def tracked(path):
    out = subprocess.run(["git", "-C", str(ROOT), "ls-files", "--error-unmatch", str(path)], capture_output=True, text=True)
    return out.returncode == 0


@pytest.mark.skipif(not HAVE_RESULTS, reason="no committed competitive results yet")
def test_every_cell_recomputes_from_its_results_file():
    cells = json.loads(table.CELLS.read_text())
    markdown = table.COMPARISON.read_text()
    assert cells, "empty cell index"
    by_file, fresh_views = {}, {}
    for cell in cells:
        by_file.setdefault(cell["file"], []).append(cell)
    for file, group in by_file.items():
        path = ROOT / file
        whole = json.loads(path.read_text())
        if path == table.graph_profiles.SWEEP:
            for cell in group:
                row = whole
                for part in cell["source"].split("#/", 1)[1].split("/"):
                    row = row[part]
                assert row == cell["value"], cell["source"]
                assert cell["text"] in markdown
            continue
        if whole.get("kind") == "js":  # JavaScript runs carry their own schema (build_seconds, ingest_s, close_s); jsvector recomputes them
            fresh = {(c["section"], c["metric"], c["system"]): json.loads(json.dumps(c)) for c in jsvector.cells_for(path, whole)}
            for cell in group:
                assert fresh[(cell["section"], cell["metric"], cell["system"])] == cell, (file, cell["metric"], cell["system"])
                assert cell["text"] in markdown, (file, cell["metric"], cell["text"])
            continue
        # A file written under two text timing contracts is read as one view per contract; a cell belongs to the view
        # named in its section title. Both views share the file's Bonferroni family.
        views = [d for _, d in table.contract_views(path, whole)]
        siblings = [d for d in views if d.get("contract")]
        for cell in group:
            data = next((d for d in views if not d.get("contract") or f"{d['contract']} contract" in cell["section"]), None)
            assert data is not None, cell["section"]
            if (file, data.get("contract")) not in fresh_views:
                metrics, _, _ = table.metrics_for(path, data, siblings)
                entries, _ = table.per_build_for(path, data)
                fresh_views[(file, data.get("contract"))] = (metrics, {(e["system"], e["build"], e["metric"]): e for e in entries})
            metrics, by_build = fresh_views[(file, data.get("contract"))]
            if cell.get("per_build"):
                system, build = cell["per_build"]
                entry = by_build[(system, build, cell["metric"])]
                if cell.get("derived"):
                    assert cell["verdict"] == entry["verdict"] and cell["text"] == ("n/m" if entry["adv"] is None else table.fx(entry["adv"]["factor"]))
                else:
                    fresh = entry["mine"] if cell["system"] == table.reference(data) else entry["theirs"]
                    assert fresh["value"] == cell["value"] and fresh["source"] == cell["source"]
                    assert resolve(data, cell["source"].split("#", 1)[1]), f"{cell['source']} resolves to nothing"
                continue
            if cell.get("derived"):
                mine, other = metrics[cell["metric"]][cell["warm"]], metrics[cell["metric"]][cell["other"]]
                adv = table.advantage(cell["metric"], mine, other)
                if adv is None:  # one side not measured (n/m), e.g. a static index's replace: no factor is drawn
                    assert cell["factor"] is None and cell["ci"] is None and cell["text"] == "n/m"
                    continue
                assert (None if adv["factor"] == float("inf") else adv["factor"]) == cell["factor"]
                assert (adv["ci"] or None) == (cell["ci"] or None)
                assert cell["text"] == table.fx(adv["factor"])
                continue
            fresh = metrics[cell["metric"]][cell["system"]]
            assert fresh["value"] == cell["value"], (file, cell["metric"], cell["system"])
            assert fresh["n"] == cell["n"]
            assert fresh["source"] == cell["source"]
            assert resolve(data, cell["source"].split("#", 1)[1]) , f"{cell['source']} resolves to nothing"
        # Every number the table prints for this file appears as text in the markdown.
        for cell in group:
            printed = cell["text"] != "n/m" and (cell.get("derived") or cell["value"] is not None)
            if printed:
                assert cell["text"] in markdown, (file, cell["metric"], cell["text"])


@pytest.mark.skipif(not HAVE_RESULTS, reason="no committed competitive results yet")
def test_cited_files_are_committed_and_table_is_current():
    cited = {c["file"] for c in json.loads(table.CELLS.read_text())}
    for file in cited:
        assert (ROOT / file).exists()
        assert tracked(ROOT / file), f"{file} is cited but not committed"
    assert table.main(check=True) == 0, "run ./benchmarks/competitive/warm-bench table"


@pytest.mark.skipif(not HAVE_RESULTS, reason="no committed competitive results yet")
def test_published_tables_regenerate_byte_for_byte(tmp_path):
    paths = subprocess.check_output(["git", "-C", str(ROOT), "ls-files", "--", "README.md", "docs/benchmarks",
                                     "benchmarks/results/competitive", str(table.graph_profiles.SWEEP.relative_to(ROOT)),
                                     "benchmarks/competitive/README-block.md"], text=True).splitlines()
    expected = {path: (ROOT / path).read_bytes() for path in paths}
    for path, content in expected.items():
        target = tmp_path / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
    harness = Path("benchmarks/competitive")
    shutil.copytree(ROOT / harness / "warmbench", tmp_path / harness / "warmbench", ignore=shutil.ignore_patterns("__pycache__"))
    shutil.copy2(ROOT / harness / "warm-bench", tmp_path / harness / "warm-bench")
    generated = subprocess.run([sys.executable, str(tmp_path / harness / "warm-bench"), "table"], cwd=tmp_path,
                               capture_output=True, text=True)
    assert generated.returncode == 0, generated.stderr
    for path, content in expected.items():
        assert (tmp_path / path).read_bytes() == content, f"stale generated file: {path}"


@pytest.mark.skipif(not HAVE_RESULTS, reason="no committed competitive results yet")
def test_readme_headline_is_bound_to_its_cells(tmp_path, monkeypatch):
    readme = table.README.read_text()
    start, end = readme.index(table.HEADLINE_START), readme.index(table.HEADLINE_END)
    headline = readme[start:end]
    assert table.main(check=True) == 0
    # Swapping the two engines' figures keeps every number present but must fail the check.
    qps = re.search(r"WARM ([\d,]+) QPS against (.+?) ([\d,]+),", headline)
    assert qps, headline
    swapped = readme.replace(qps.group(0), f"WARM {qps.group(3)} QPS against {qps.group(2)} {qps.group(1)},", 1)
    copy = tmp_path / "README.md"
    copy.write_text(swapped)
    monkeypatch.setattr(table, "README", copy)
    assert table.main(check=True) == 1


def fake_ann(warm_qps, other_qps, spread=0.01, rounds=10):
    def serve(qps):
        return {"configs": [{"params": {"ef": 64}, "recall_at_10": 0.96,
                             "repeats": [{"qps": qps * (1 + spread * i), "p50_us": 1, "p99_us": 2} for i in range(2)]}],
                "rss_steady": 2**20, "peak_rss_bytes": 2**21, "cold_start_s": 1.0, "index_bytes": 2**20, "build_s": 1.0, "graph_built": True}

    def system(qps, build_runs):
        return {"display": "x", "builds": {"b": {"build_runs": build_runs, "serve_rounds": [serve(qps * (1 + 0.01 * r)) for r in range(rounds)], "params": {}}}}

    runs = [{"build_s": 2.0, "peak_rss_bytes": 2**22, "index_bytes": 2**20}] * 2
    return {"schema_version": 1, "kind": "ann", "suite": "t", "commit": "0" * 40, "date": "2026-01-01T00:00:00", "hardware": {"class": "test"},
            "dataset": {"name": "d", "n_train": 1, "n_test": 1}, "systems": {registry.WARM: system(warm_qps, []), "hnswlib": system(other_qps, runs)}}


def test_headline_rejects_mixed_graph_profiles():
    data = fake_ann(2000, 1000)
    builds = data["systems"][registry.WARM]["builds"]
    builds["other"] = {**builds["b"], "params": {"build_profile": "fast"}}
    with pytest.raises(ValueError, match="build profile"):
        table.metrics_for(Path("mixed.json"), data)
    # Even a single non-default profile must not become the headline.
    del builds["b"]
    with pytest.raises(ValueError, match="build profile"):
        table.metrics_for(Path("fast.json"), data)


def test_graph_profile_sweep():
    data = json.loads(table.graph_profiles.SWEEP.read_text())
    cells = []
    text = "\n".join(table.graph_profiles.lines(data, cells))
    assert "### Standard" in text
    assert "20 settings for WARM and 14 for hnswlib" in text
    assert "9 settings for WARM and 14 for hnswlib" in text
    assert "no head-to-head" in text
    for profile in ("fast", "balanced", "high", "max-recall"):
        section = text.split(f"### {profile}\n", 1)[1].split("### ", 1)[0]
        for key, dataset in data["datasets"].items():
            row = dataset["warm"][profile]
            expected = [f"{row['build_s']['median']:.2f}"]
            for target in ("0.9", "0.95", "0.99"):
                point = row["qps"][target]
                expected.append(f"{point['median']:,.0f}" if point else "unreached")
            assert " | ".join(expected) in section, (key, profile)
    assert len(cells) == 2 * 4 * 4
    assert all(c["profile"] != "standard" and "verdict" not in c for c in cells)
    assert sum(c["value"] is None for c in cells) == 2

    # Count only marks in the two panels, excluding the legend.
    svg = ET.fromstring(table.graph_profiles.chart(cells))
    ns = {"s": "http://www.w3.org/2000/svg"}
    panels = [g for g in svg.findall("s:g/s:g", ns) if g.findall("s:g", ns)]
    assert [len(g.findall("s:g", ns)) for g in panels] == [12, 10]


def test_graph_profile_budget_and_identity():
    data = json.loads(table.graph_profiles.SWEEP.read_text())
    sift = data["datasets"]["sift"]
    sift["warm"]["fast"]["sweep"][0]["params"]["build_profile"] = "balanced"
    with pytest.raises(ValueError, match="build profile"):
        table.graph_profiles.lines(data, [])
    del sift["warm"]["fast"]["sweep"][0]["params"]["build_profile"]
    # Matching tags name the build and are not part of the search grid.
    for name, row in sift["warm"].items():
        for point in row["sweep"]:
            point["params"]["build_profile"] = name
    table.graph_profiles.lines(data, [])
    comparator = next(iter(sift["hnswlib"].values()))
    comparator["sweep"][0]["ef"] += 1
    with pytest.raises(ValueError, match="budget"):
        table.graph_profiles.lines(data, [])
    comparator["sweep"][0]["ef"] -= 1
    sift["warm"]["balanced"]["sweep"].pop()
    with pytest.raises(ValueError, match="budget"):
        table.graph_profiles.lines(data, [])


def test_verdicts_follow_the_interval_and_orientation():
    clear = fake_ann(2000, 1000)
    m = analyze.ann_metrics("x.json", clear, level=0.99)
    mine, other = m["qps@recall0.95"][registry.WARM], m["qps@recall0.95"]["hnswlib"]
    adv = table.advantage("qps@recall0.95", mine, other)
    assert table.verdict(adv) == "WIN" and adv["factor"] == pytest.approx(2.0, rel=0.05)
    # lower is better: a build twice as slow is a loss with the factor below 1.
    slow = {"value": 4.0, "ci": [4.0, 4.0], "n": 1, "source": "", "unit": "s", "note": ""}
    fast = {"value": 2.0, "ci": [2.0, 2.0], "n": 1, "source": "", "unit": "s", "note": ""}
    adv = table.advantage("build_seconds", slow, fast)
    assert adv["factor"] == 0.5 and table.verdict(adv) == "n/v"
    tie = fake_ann(1000, 1000, spread=0.0)
    m = analyze.ann_metrics("x.json", tie, level=0.99)
    assert table.verdict(table.advantage("qps@recall0.95", m["qps@recall0.95"][registry.WARM], m["qps@recall0.95"]["hnswlib"])) == "TIE"


def test_unreached_recall_target_is_reported_not_dropped():
    data = fake_ann(1000, 1000)
    data["systems"]["hnswlib"]["builds"]["b"]["serve_rounds"][0]["configs"][0]["recall_at_10"] = 0.5
    for r in data["systems"]["hnswlib"]["builds"]["b"]["serve_rounds"]:
        r["configs"][0]["recall_at_10"] = 0.5
    cell = analyze.ann_metrics("x.json", data)["qps@recall0.95"]["hnswlib"]
    assert cell["value"] is None and "not reached" in cell["note"]


def test_selection_uses_pooled_timings_over_recall_qualified_rows():
    def rnd(a, b):
        return {"configs": [{"params": {"ef": 1}, "recall_at_10": 0.97, "repeats": [{"qps": a}]},
                            {"params": {"ef": 2}, "recall_at_10": 0.99, "repeats": [{"qps": b}]},
                            {"params": {"ef": 3}, "recall_at_10": 0.80, "repeats": [{"qps": 10 * b}]}]}
    builds = {"b": {"serve_rounds": [rnd(100, 50), rnd(300, 60), rnd(110, 55)]}}
    best, _ = analyze.pick_config(builds, 0.95)
    assert best[2] == 0  # ef=3 is faster but below the recall target; ef=1 beats ef=2 on pooled median
    assert analyze.pick_config(builds, 0.999)[0] is None


def test_a_comparator_that_ships_with_the_interpreter_draws_no_install_verdict():
    put = {}

    def collect(metric, system, c):
        put.setdefault(metric, {})[system] = c

    analyze._install_cells(collect, "sqlite-fts5", {"install": {"bytes": 0, "distributions": 0, "ships_with_interpreter": True}}, "x")
    analyze._install_cells(collect, "tantivy", {"install": {"bytes": 3 * 2**20, "distributions": 1}}, "x")
    name, best = table.best_other("install_mib", put["install_mib"])
    assert name == "tantivy" and best["value"] == 3.0
    assert put["install_mib"]["sqlite-fts5"]["informational"]


def test_raw_pass_timings_from_older_files_summarise_like_stored_summaries():
    from warmbench.common import pass_summary

    raw = [[5_000, 1_000, 3_000, 9_000], [2_000, 2_000, 4_000, 8_000]]
    old = {"passes_ns": raw}
    new = {"passes": [pass_summary(ns) for ns in raw]}
    assert analyze._passes(old) == analyze._passes(new) == new["passes"]


@pytest.mark.parametrize("kind", ["ann", "text"])
@pytest.mark.parametrize("classes, expected", [
    ({"warm-server": "per-request-flush", "qdrant-server": "per-request-flush"}, "n/v"),
    ({"warm-server": "per-request-flush", "qdrant-server": "periodic"}, "n/v"),
    ({"warm-server": "per-request-flush", "qdrant-server": "undocumented"}, "n/v"),
    ({"warm-server": "per-request-flush"}, "n/v"),
    ({}, "n/v"),
])
def test_server_operation_verdicts_require_matching_recorded_classes(kind, classes, expected, monkeypatch):
    data = fake_ann(2000, 1000)
    data["systems"] = {"warm-server": data["systems"][registry.WARM], "qdrant-server": data["systems"]["hnswlib"]}
    data.update(kind=kind, mode="server", reference="warm-server", facts={}, protocol={"durability_class": classes})
    if not classes:
        data.pop("protocol")
    data["hardware"].update(cpu="c", logical_cores=1, memory_bytes=2**30, os="o")
    data["dataset"].update(documents=200, queries=1)
    for i, entry in enumerate(data["systems"].values(), 1):
        entry["ops"] = {name: {"supported": True, "per_op_ms_durable": i} for name in ("replace", "delete")}
        if kind == "text":
            entry.update(build_runs=[{"ingest_s": 1, "peak_rss_bytes": 2**20, "disk_bytes": 2**20}],
                         serve_rounds=[{"passes_ns": [[1000, 2000]], "peak_rss_bytes": 2**20, "cold_start_s": 1}])
    monkeypatch.setattr(table, "load_results", lambda: [(Path("server.json"), data)])
    markdown, cells, _, gaps, _ = table.build()
    sec = table.section(Path("server.json"), data)
    _, tally = table.render_section(sec, [])
    operation_keys = {"replace_ms_per_op", "delete_ms_per_op"}
    derived = [c for c in cells if c.get("derived") and c["metric"] in operation_keys]
    assert len(derived) == 2
    assert {c["verdict"] for c in derived} == {expected}
    rows = [line for line in markdown.splitlines() if line.startswith(("| Replace one", "| Delete one"))]
    matching = classes.get("warm-server") == classes.get("qdrant-server") == "per-request-flush"
    if matching:
        assert all(c["factor"] == 2 for c in derived)
        assert not any(r[0] in operation_keys for r in tally["WIN"])
    else:
        assert all("†" in line for line in rows)
        assert all(c["factor"] is None and c["ci"] is None for c in derived)
        assert "durability classes " + (classes.get("warm-server") or "unrecorded") in markdown
        assert "vs " + (classes.get("qdrant-server") or "unrecorded") + "; no verdict" in markdown
    assert not any(g["metric"] in operation_keys for g in gaps)


def test_audit_unreplicated_timing_never_proves_superiority():
    mine = analyze.cell(1.0, source="x", unit="ms")
    other = analyze.cell(10.0, source="x", unit="ms")
    assert table.verdict(table.advantage("replace_ms_per_op", mine, other)) == "n/v"
    mine = analyze.cell(1.0, unit="MiB", uncertainty="deterministic")
    other = analyze.cell(2.0, unit="MiB", uncertainty="deterministic")
    assert table.verdict(table.advantage("disk_mib", mine, other)) == "WIN"


def test_audit_invalid_measurement_and_unknown_revision_cannot_win():
    data = fake_ann(2000, 1000)
    data["commit"] = "unknown"
    m, _, _ = table.metrics_for(Path("x.json"), data)
    assert table.verdict(table.advantage("qps@recall0.95", m["qps@recall0.95"][registry.WARM], m["qps@recall0.95"]["hnswlib"])) == "n/v"
    data["measurement_validity"] = {"qps@recall0.95": {"status": "valid"}}
    m, _, _ = table.metrics_for(Path("x.json"), data)
    assert m["qps@recall0.95"][registry.WARM]["validity"] == "unverified"
    data["commit"] = "a" * 40
    data["measurement_validity"] = {"serving_rss_mib": {"status": "invalid", "reason": "inherited process high-water mark"}}
    m, _, _ = table.metrics_for(Path("x.json"), data)
    assert m["serving_rss_mib"][registry.WARM]["value"] is None
    assert "high-water" in m["serving_rss_mib"][registry.WARM]["note"]


def test_audit_text_uncertainty_counts_process_rounds_not_passes():
    rounds = [{"passes": [{"queries": 1, "total_ns": ns, "p50_ns": ns, "p99_ns": ns}] * 3,
               "peak_rss_bytes": 1024, "cold_start_s": 1.0} for ns in (100, 200, 400)]
    data = {"systems": {"warm": {"serve_rounds": rounds, "build_runs": [{"ingest_s": 1.0, "peak_rss_bytes": 1024, "disk_bytes": 1024}]}}}
    cells = analyze.text_metrics("x", data)
    assert cells["qps"]["warm"]["n"] == 3
    assert cells["p99_latency"]["warm"]["n"] == 3


def test_quality_verdict_is_a_paired_comparison_of_the_same_queries():
    """A system 0.005 ahead of another on every query is a WIN under the paired interval; the unpaired intervals of
    the two means overlap and would call it a TIE."""
    import numpy as np
    base = list(np.random.default_rng(5).uniform(0, 1, 300))
    ahead = [v + 0.005 for v in base]
    cells = {name: analyze.cell(float(np.mean(per)), common_ci(per), 300, "x", "nDCG") | {"per_query": per, "level": 0.95}
             for name, per in (("ahead", ahead), ("base", base))}
    adv = table.advantage("ndcg@10", cells["ahead"], cells["base"])
    assert table.verdict(adv) == "WIN"
    assert adv["paired"]["difference"] == pytest.approx(0.005)
    assert adv["paired"]["ci"][0] > 0
    # Without the per-query scores there is no interval of the factor itself, so no verdict.
    unpaired = {k: {key: v for key, v in c.items() if key != "per_query"} for k, c in cells.items()}
    assert table.verdict(table.advantage("ndcg@10", unpaired["ahead"], unpaired["base"])) == "n/v"
    with pytest.raises(ValueError):
        table.advantage("ndcg@10", cells["ahead"], cells["base"] | {"per_query": base[:10]})


def common_ci(values):
    from warmbench.common import bootstrap_ci
    import statistics
    return bootstrap_ci(values, statistics.fmean, rounds=1000)


@pytest.mark.skipif(not HAVE_RESULTS, reason="no committed competitive results yet")
def test_js_builds_record_ingest_and_close_time():
    for _, data in jsvector.load():
        for key, entry in data["systems"].items():
            for build in entry["build_runs"]:
                assert build["ingest_s"] >= 0 and build["close_s"] >= 0, (data["dataset"]["name"], key)
                assert build["ingest_s"] + build["close_s"] == pytest.approx(build["build_seconds"]), (data["dataset"]["name"], key)
