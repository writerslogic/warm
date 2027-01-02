# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
"""The graph build sweep is a separate experiment, outside the competitive scoreboard."""

import json
import math

from .common import ROOT

SWEEP = ROOT / "benchmarks/results/qgraph_build_profiles_gcp_v1.json"
CHART = "graph-build-profiles.svg"
PROFILES = ("fast", "balanced", "high", "max-recall")
DATASETS = {"sift": "SIFT-1M", "glove": "GloVe-100-angular"}
TARGETS = ("0.9", "0.95", "0.99")


def check_profile(row, expected):
    """Older files omit the profile. An explicit setting must agree even in an individual round."""
    if isinstance(row, dict):
        actual = row.get("build_profile", expected)
        if actual != expected:
            raise ValueError(f"expected build profile {expected}, got {actual!r}")
        row = row.values()
    elif not isinstance(row, list):
        return
    for child in row:
        check_profile(child, expected)


def budget(name, data):
    warm, other = data["warm"], data["hnswlib"]
    if set(warm) != set(PROFILES) or len(other) != len(warm):
        raise ValueError(f"{name}: incomplete build profile budget")
    for profile, row in warm.items():
        check_profile(row, profile)
    repeats = {row["build_s"]["n"] for row in [*warm.values(), *other.values()]}

    def settings(point):
        return json.dumps({k: v for k, v in point["params"].items() if k != "build_profile"}, sort_keys=True)

    own = {tuple(sorted(map(settings, row["sweep"]))) for row in warm.values()}
    theirs = {tuple(sorted(p["ef"] for p in row["sweep"])) for row in other.values()}
    if len(repeats) != 1 or len(own) != 1 or len(theirs) != 1:
        raise ValueError(f"{name}: uneven tuning budget")
    n = repeats.pop()
    return (f"- {name} used {n} build{'s' if n != 1 else ''} per configuration, "
            f"{len(own.pop())} settings for WARM and {len(theirs.pop())} for hnswlib.")


def lines(data, cells):
    datasets = data["datasets"]
    source = SWEEP.relative_to(ROOT).as_posix()
    out = ["## Graph build profiles", "", "### Standard", "",
           "The [main results](#results) use the default at the tested revision. "
           "The [profile sweep](../../" + source + ") predates the current `standard` default. "
           "It has no measurement for that schedule. Its other profiles never enter the scoreboard or README.", "",
           "### Build time and throughput", "",
           "On a GCP n2-standard-8, each engine had four build configurations and eight build threads. "
           "The search grids differed, so this sweep supplies no head-to-head verdict.", ""]
    out += [budget(label, datasets[key]) for key, label in DATASETS.items()]
    out += ["", "Build times are medians in seconds. Each point shows median queries per second (QPS) "
            "on one pinned core over ten rounds at the indicated recall@10 target. "
            "[The sweep script](../../benchmarks/competitive/build_pareto.py) interpolates log QPS between "
            "measured recall points. The same 10,000 queries served for selection and reporting. "
            "An unreached target has no point.", "",
            f"![Build seconds against QPS at three recall targets. Exact values follow.]({CHART})", ""]
    for profile in PROFILES:
        out += [f"### {profile}", "",
                "| Dataset | Build (s) | QPS at 0.90 | QPS at 0.95 | QPS at 0.99 |", "|---|---:|---:|---:|---:|"]
        for key, label in DATASETS.items():
            row = datasets[key]["warm"][profile]
            fields = [label]
            for metric in ("build_s", *TARGETS):
                build = metric == "build_s"
                stat = row["build_s"] if build else row["qps"][metric]
                value = stat["median"] if stat else None
                text = "unreached" if value is None else format(value, ".2f" if build else ",.0f")
                pointer = "build_s" if build else f"qps/{metric}"
                if stat is not None:
                    pointer += "/median"
                cells.append({"file": source, "section": label, "profile": profile, "system": "warm",
                              "metric": "build_seconds" if build else f"qps@recall{float(metric):.2f}",
                              "value": value, "text": text, "informational": True,
                              "source": f"{source}#/datasets/{key}/warm/{profile}/{pointer}"})
                fields.append(text)
            out.append("| " + " | ".join(fields) + " |")
        out.append("")
    return out


def chart(cells):
    """Plot the indexed medians. The two datasets use independent linear axes."""
    values = {(c["section"], c["profile"], c["metric"]): c["value"] for c in cells if "profile" in c}
    out = ['<!-- Copyright 2024-2026 WritersLogic Contributors -->', '<!-- SPDX-License-Identifier: Apache-2.0 -->',
           '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 372" role="img" aria-labelledby="title desc">',
           '<title id="title">Graph build time and throughput at fixed recall</title>',
           '<desc id="desc">Each column is one measured WARM profile. Shorter builds are on the left. '
           'Higher points serve more queries per second. Exact numbers follow the chart.</desc>',
           '<rect width="1000" height="372" fill="white"/>',
           '<g fill="#23364a" font-family="sans-serif" font-size="12" text-anchor="middle">']
    marks = ('<circle r="5" fill="#06685e"/>', '<rect x="-5" y="-5" width="10" height="10" fill="#3258ad"/>',
             '<path d="M0 -6 L6 0 0 6 -6 0 Z" fill="#a23b09"/>')
    out.append('<text x="343" y="27" font-size="14">Recall@10</text>')
    for i, target in enumerate(TARGETS):
        x = 413 + 80 * i
        out.append(f'<g transform="translate({x} 22)">{marks[i]}<text x="28" y="5">{float(target):.2f}</text></g>')
    for i, label in enumerate(DATASETS.values()):
        times = {p: values[label, p, "build_seconds"] for p in PROFILES}
        qps = [v for (name, _, metric), v in values.items() if name == label and metric.startswith("qps") and v]
        step = math.ceil(max(qps) / 2000) * 500
        out += [f'<g transform="translate({i * 500} 0)">',
                f'<text x="255" y="58" font-size="16" font-weight="bold">{label}</text>',
                '<text x="33" y="58">QPS</text>']
        for j in range(5):
            y = 296 - j * 54
            out += [f'<path d="M61 {y} H470" stroke="#d8e1e8"/>',
                    f'<text x="53" y="{y + 4}" text-anchor="end">{step * j:,}</text>']
        for profile, seconds in times.items():
            x = 61 + round(383 * seconds / max(times.values()))
            out += [f'<path d="M{x} 80 V296" stroke="#bfd0da" stroke-dasharray="3 4"/>',
                    f'<text x="{x}" y="317">{profile}</text>',
                    f'<text x="{x}" y="335">{seconds:.2f}</text>']
            for mark, target in zip(marks, TARGETS):
                value = values[label, profile, f"qps@recall{float(target):.2f}"]
                if value is not None:
                    y = 296 - 54 * value / step
                    out.append(f'<g transform="translate({x} {y:.1f})">{mark}</g>')
        out += ['<text x="255" y="358" font-size="13">Build time (seconds)</text>', '</g>']
    return "\n".join([*out, '</g>', '</svg>', ''])
