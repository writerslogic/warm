# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy==2.3.5", "tiktoken==0.14.0", "lz4==4.4.5", "zstandard==0.25.0"]
# ///
"""Equal-space directed association retrieval under correlated load."""

import argparse
from collections import defaultdict
from hashlib import blake2b, shake_128
import json
from pathlib import Path
import resource
import struct
import sys
from time import perf_counter_ns

import numpy as np

from compress import Bytes, PACK, UNPACK, varint

TAU = 2 * np.pi
HEADER_BYTES = 20


def container_bytes(value, seen=None):
    if seen is None:
        seen = set()
    if id(value) in seen:
        return 0
    seen.add(id(value))
    size = sys.getsizeof(value)
    if isinstance(value, dict):
        return size + sum(container_bytes(k, seen) + container_bytes(v, seen) for k, v in value.items())
    if isinstance(value, (list, tuple)):
        return size + sum(container_bytes(v, seen) for v in value)
    return size


def dataset(n, seed):
    rng = np.random.default_rng(seed)
    population = max(32, n // 4)
    facts = set()
    while len(facts) < n:
        who = int(rng.integers(population // 2))
        role = int(rng.integers(4))
        scope = int(rng.integers(3))
        # A tight neighborhood shares subjects, objects and predicates across scopes.
        target = (who + role + int(rng.integers(1, 7))) % population
        facts.add((scope, who, role, target))
    sample = sorted(facts)
    absent = set()
    while len(absent) < n:
        item = (int(rng.integers(3)), int(rng.integers(population // 2)),
                int(rng.integers(4)), int(rng.integers(population)))
        if item not in facts:
            absent.add(item)
    groups = {
        "present": sample,
        "absent": sorted(absent),
        "reversed": sorted({(s, b, rel, a) for s, a, rel, b in sample} - facts),
        "wrong_scope": sorted({((s + 1) % 3, a, rel, b) for s, a, rel, b in sample} - facts),
    }
    return facts, groups, population


class Exact:
    def __init__(self, rows):
        adjacency = defaultdict(list)
        for *key, obj in sorted(rows):
            adjacency[tuple(key)].append(obj)
        raw = bytearray()
        for key, targets in adjacency.items():
            for x in (*key, len(targets)):
                raw.extend(varint(x))
            prev = 0
            for target in targets:
                raw.extend(varint(target - prev))
                prev = target
        self.image = PACK.compress(raw)
        self.bytes = HEADER_BYTES + len(self.image)
        encoded = Bytes(UNPACK.decompress(self.image))
        self.posts = {}
        while not encoded.done():
            key = tuple(encoded.integer() for _ in range(3))
            targets = []
            prev = 0
            for _ in range(encoded.integer()):
                prev += encoded.integer()
                targets.append(prev)
            self.posts[key] = tuple(targets)

    def find(self, row):
        return row[-1] in self.posts.get(row[:-1], ())


def signature(row, dims, seed):
    bound = np.zeros(dims, dtype="<u2")
    for role, symbol in enumerate(row):
        encoded = struct.pack("<QII", seed, role, symbol)
        bound += np.frombuffer(shake_128(encoded).digest(dims * 2), dtype="<u2")
    return bound


def bucket(row):
    return int.from_bytes(blake2b(struct.pack("<4I", *row), digest_size=8).digest(), "little")


def encode_phase(angles, bits):
    k = 1 << bits
    values = (np.rint((angles % TAU) * (k / TAU)).astype(np.uint16) & (k - 1))
    return np.packbits((values[:, None] >> np.arange(bits) & 1).astype(np.uint8), bitorder="little").tobytes()


def decode_phase(data, bits, dims):
    values = np.unpackbits(np.frombuffer(data, np.uint8), count=bits * dims, bitorder="little")
    return (values.reshape(dims, bits) @ (1 << np.arange(bits))) * (TAU / (1 << bits))


class Phase:
    def __init__(self, rows, dims, bits, seed, cap, min_margin=None):
        self.dims, self.bits, self.seed = dims, bits, seed
        self.nodes = []
        self.loads = []
        phases = np.stack([signature(row, dims, seed) for row in rows]) * (TAU / 65536)
        hashes = [bucket(row) for row in rows]
        unit = np.exp(1j * phases)

        def build(indices, depth):
            idx = len(self.nodes)
            self.nodes.append(None)
            if len(indices):
                angles = np.angle(unit[indices].sum(axis=0))
                image = encode_phase(angles, bits)
                quantized = decode_phase(image, bits, dims)
                split = len(indices) > cap
                if min_margin is not None and len(indices) > 1 and not split:
                    split = np.cos(phases[indices] - quantized).mean(axis=1).min() < min_margin
                if depth < 24 and split:
                    left = [i for i in indices if not (hashes[i] >> depth) & 1]
                    right = [i for i in indices if (hashes[i] >> depth) & 1]
                    self.nodes[idx] = (build(left, depth + 1), build(right, depth + 1))
                else:
                    self.nodes[idx] = image
                    self.loads.append(len(indices))
            return idx

        build(list(range(len(rows))), 0)
        # Actual tree image: leaf phase bytes, a one-byte tag per node and two u32 branch offsets.
        serial = bytearray()
        for node in self.nodes:
            if isinstance(node, tuple):
                serial.extend(b"\x02" + struct.pack("<2I", *node))
            elif node is None:
                serial.extend(b"\x00")
            else:
                serial.extend(b"\x01" + node)
        self.bytes = HEADER_BYTES + len(serial)
        self.directory_bytes = self.bytes - sum(len(n) for n in self.nodes if isinstance(n, bytes))
        self.build_scratch = phases.nbytes + unit.nbytes

    def score(self, row):
        node = self.nodes[0]
        if isinstance(node, tuple):
            route = bucket(row)
            while isinstance(node, tuple):
                node = self.nodes[node[route & 1]]
                route >>= 1
        if node is None:
            return -1.0
        angles = decode_phase(node, self.bits, self.dims)
        return float(np.cos(angles - signature(row, self.dims, self.seed) * (TAU / 65536)).mean())


class Histogram:
    """Matched subject/role/object phase histogram with a scope factor."""

    def __init__(self, rows, dims, bits, seed):
        self.dims, self.bits, self.seed = dims, bits, seed
        self.count = len(rows)
        self.columns = np.arange(dims)
        self.matrix = np.zeros((dims, 1 << bits), dtype="<u4")
        for r in rows:
            self.matrix[self.columns, self.trace(r)] += 1
        self.bytes = HEADER_BYTES + self.matrix.nbytes
        self.directory_bytes = HEADER_BYTES
        self.loads = [len(rows)]
        self.build_scratch = 0

    def trace(self, row):
        return signature(row, self.dims, self.seed) >> (16 - self.bits)

    def score(self, row):
        return float(self.matrix[self.columns, self.trace(row)].mean()) - self.count / (1 << self.bits)


def benchmark(n):
    facts, test, population = dataset(n, 12345 + n)
    calibration, development, _ = dataset(n, 5557 + n)
    known, other = sorted(facts), sorted(calibration)
    order = sorted({k[:-1] for k in known})[::max(1, len(known) // 32)][:48]
    start = perf_counter_ns()
    exact = Exact(known)
    exact_build = perf_counter_ns() - start
    checks = []
    for label, group in test.items():
        start = perf_counter_ns()
        flags = [exact.find(r) for r in group]
        assert flags == [label == "present"] * len(group)
        checks.append((perf_counter_ns() - start) / len(group))
    exact_object_time = perf_counter_ns()
    original = [set(exact.posts[key]) for key in order]
    exact_object_time = (perf_counter_ns() - exact_object_time) / len(order)
    equal_dims = exact.bytes - HEADER_BYTES - 1
    layout = Phase(known, 1, 4, 7921, 16)
    equal_block_bytes = (exact.bytes - layout.directory_bytes) // len(layout.loads)
    methods = [
        ("histogram_32x256", Histogram, (256, 5), ()),
        ("global_phase8", Phase, (256, 8), (n,)),
        ("equal_bytes_phase8", Phase, (equal_dims, 8), (n,)),
        *[(f"equal_bytes_blocks16_phase{bits}", Phase, (equal_block_bytes * 8 // bits, bits), (16,))
          for bits in (4, 8, 12) if equal_block_bytes * 8 >= bits],
        ("blocks16_phase4", Phase, (256, 4), (16,)),
        ("blocks16_phase8", Phase, (256, 8), (16,)),
        ("blocks16_phase12", Phase, (256, 12), (16,)),
        ("split_on_interference", Phase, (256, 8), (16, 0.15)),
        ("phase_plus_exact", Phase, (256, 8), (16,)),
    ]
    report = {"facts": n, "objects": population, "exact": {"bytes": exact.bytes,
              "build_ms": exact_build / 1e6, "mean_lookup_ns": sum(checks) / len(checks),
              "mean_object_lookup_ns": exact_object_time,
              "resident_python_payload_bytes": container_bytes(vars(exact)),
              "literal_replay_log_bytes_if_retained": n * 16}, "variants": {}}
    for name, method, shape, splittings in methods:
        start = perf_counter_ns()
        book = method(known, *shape, 7921, *splittings)
        if name.startswith("equal_bytes"):
            assert book.bytes <= exact.bytes
        elapsed = perf_counter_ns() - start
        calibrator = method(other, *shape, 7921, *splittings)
        scores = [calibrator.score(row) for group in ("absent", "reversed", "wrong_scope")
                  for row in development[group]]
        # Calibrate to 1% false associations against independently generated negatives.
        threshold = float(np.quantile(scores, 0.99))
        verified = name == "phase_plus_exact"

        def predicted(row):
            before = book.score(row) > threshold
            return before and (not verified or exact.find(row))

        statistics = {
            "shape": shape, "bytes": book.bytes + (exact.bytes if verified else 0),
            "threshold": threshold, "blocks": len(book.loads), "max_load": max(book.loads),
            "directory_bytes": book.directory_bytes, "build_ms": elapsed / 1e6,
            "builder_working_arrays_bytes": book.build_scratch,
            "resident_python_payload_bytes": container_bytes(vars(book)) + (container_bytes(vars(exact)) if verified else 0),
        }
        if method is Histogram:
            statistics["bytes_with_ordered_event_log"] = book.bytes + n * 16
        for label, group in test.items():
            start = perf_counter_ns()
            positives = sum(predicted(row) for row in group)
            statistics[label] = {
                "positive": positives, "n": len(group),
                "mean_score_and_verify_ns": (perf_counter_ns() - start) / len(group),
            }
        start = perf_counter_ns()
        seen = [set(i for i in range(population) if predicted((*key, i))) for key in order]
        statistics["mean_object_search_ns"] = (perf_counter_ns() - start) / len(order)
        statistics["object_candidates_scored"] = len(order) * population
        statistics["complete_object_sets"] = sum(a == b for a, b in zip(original, seen, strict=True))
        statistics["object_queries"] = len(order)
        statistics["object_recall"] = sum(len(a & b) for a, b in zip(original, seen, strict=True)) / sum(map(len, original))
        report["variants"][name] = statistics
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    stats = [benchmark(n) for n in (32, 128, 512, 2048)]
    args.out.write_text(json.dumps({"runs": stats, "peak_rss_kib": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss},
                                   indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
