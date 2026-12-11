# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import json
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

import generator

HERE = Path(__file__).resolve().parent
LIMIT = generator.MAX_JUMBF_DEPTH


def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)


def box(kind, payload):
    return struct.pack(">I", 8 + len(payload)) + kind + payload


def nested(depth, leaf=b""):
    """`depth` jumb superboxes, one inside the next."""
    content = leaf
    for _ in range(depth):
        content = box(b"jumb", content)
    return content


def image(store=None, padding=0):
    header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    body = chunk(b"IHDR", header)
    if store is not None:
        body += chunk(b"caBX", store)
    if padding:
        body += chunk(b"tEXt", b"p" * padding)
    return generator.PNG_SIGNATURE + body + chunk(b"IDAT", zlib.compress(b"\0\0\0\0")) + chunk(b"IEND", b"")


def sized_image(total):
    """A valid PNG exactly `total` bytes long."""
    return image(padding=total - len(image(padding=1)) + 1)


class Profile(unittest.TestCase):
    def test_declared_profile_is_the_enforced_profile(self):
        generator.check_profile((HERE / "assessment-profile.json").read_bytes())
        self.assertEqual(generator.PROFILE["product_version"], generator.PRODUCT_VERSION)
        for key, value in (("compressed", True), ("detached", True), ("timestamp_requests", True),
                           ("max_asset_bytes", generator.MAX_ASSET + 1), ("media_types", ["image/jpeg"]),
                           ("max_jumbf_depth", LIMIT + 1), ("product_version", "0.7.0")):
            changed = dict(generator.PROFILE, **{key: value})
            with self.subTest(key=key), self.assertRaises(generator.Rejected):
                generator.check_profile(json.dumps(changed).encode())

    def test_asset_size_boundary(self):
        for total in (generator.MAX_ASSET - 1, generator.MAX_ASSET, generator.MAX_ASSET + 1):
            data = sized_image(total)
            self.assertEqual(len(data), total)
            with self.subTest(total=total):
                if total <= generator.MAX_ASSET:
                    self.assertIsNone(generator.png(data))
                else:
                    with self.assertRaises(generator.Rejected):
                        generator.png(data)

    def test_manifest_store_size_boundary(self):
        for size in (generator.MAX_MANIFEST - 1, generator.MAX_MANIFEST, generator.MAX_MANIFEST + 1):
            store = box(b"jumb", box(b"free", b"\0" * (size - 16)))
            self.assertEqual(len(store), size)
            with self.subTest(size=size):
                if size <= generator.MAX_MANIFEST:
                    self.assertEqual(generator.png(image(store)), store)
                else:
                    with self.assertRaises(generator.Rejected):
                        generator.png(image(store))

    def test_jumbf_nesting_boundary(self):
        for depth in (LIMIT - 1, LIMIT, LIMIT + 1):
            with self.subTest(depth=depth):
                if depth <= LIMIT:
                    generator.png(image(nested(depth)))
                else:
                    with self.assertRaisesRegex(generator.Rejected, "nesting"):
                        generator.png(image(nested(depth)))

    def test_compressed_and_malformed_boxes_are_rejected(self):
        whole = len(box(b"jumb", b""))
        cases = {
            "brotli": nested(3, box(b"brob", b"jumb" + b"\0" * 8)),
            "oversized": struct.pack(">I", 64) + b"jumb" + b"\0" * 8,
            "extended-overflow": struct.pack(">I", 1) + b"jumb" + struct.pack(">Q", 2 ** 64 - 1),
            "extended-undersized": struct.pack(">I", 1) + b"jumb" + struct.pack(">Q", 15),
            "short-header": b"\0\0\0",
            "undersized": struct.pack(">I", 4) + b"jumb",
        }
        for name, store in cases.items():
            with self.subTest(case=name), self.assertRaises(generator.Rejected):
                generator.png(image(store))
        self.assertEqual(whole, 8)
        to_end = struct.pack(">I", 0) + b"jumb" + box(b"free", b"")
        generator.png(image(to_end))

    def test_one_manifest_store_and_format_chunk_limit(self):
        store = nested(2)
        header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
        twice = (generator.PNG_SIGNATURE + chunk(b"IHDR", header) + chunk(b"caBX", store) + chunk(b"caBX", store)
                 + chunk(b"IDAT", zlib.compress(b"\0\0\0\0")) + chunk(b"IEND", b""))
        with self.assertRaisesRegex(generator.Rejected, "more than one"):
            generator.png(twice)
        huge = generator.PNG_SIGNATURE + struct.pack(">I", 2 ** 31) + b"tEXt"
        with self.assertRaises(generator.Rejected):
            generator.png(huge)

    def test_compressed_and_detached_generation_are_refused_without_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            source, provenance = base / "source.png", base / "provenance.json"
            source.write_bytes(image())
            provenance.write_text("{}")
            for mode in ("compressed", "detached"):
                output = base / (mode + ".png")
                result = subprocess.run([sys.executable, "-I", "-S", str(HERE / "generator.py"), "--development",
                                         "--manifest-mode", mode, str(source), str(output), str(provenance), "true"],
                                        capture_output=True, timeout=30)
                with self.subTest(mode=mode):
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(b"permits only uncompressed embedded PNG", result.stderr)
                    self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
