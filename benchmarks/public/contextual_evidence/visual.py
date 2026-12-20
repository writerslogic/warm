# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0
# /// script
# requires-python = ">=3.11"
# dependencies = ["lz4==4.4.5", "numpy==2.3.5", "pillow==12.2.0", "tiktoken==0.14.0",
#                 "zstandard==0.25.0", "zxing-cpp==3.0.0"]
# ///
"""Raster QR transport with byte-exact verification by a separate decoder."""

import argparse
from collections import Counter
from io import BytesIO
import json
from pathlib import Path
from time import perf_counter_ns

import numpy as np
from PIL import Image
import zxingcpp

from compress import PACK, UNPACK, fixture, quantile


def experiment(samples):
    totals = Counter()
    elapsed = {"encode_ms": [], "read_and_decode_ms": []}
    for text, _, _ in samples:
        binary = PACK.compress(text.encode())
        started = perf_counter_ns()
        barcode = zxingcpp.create_barcode(binary, zxingcpp.BarcodeFormat.QRCode)
        image = Image.fromarray(np.asarray(zxingcpp.write_barcode_to_image(barcode, scale=3)))
        stream = BytesIO()
        image.save(stream, format="PNG", optimize=True)
        physical = stream.getvalue()
        elapsed["encode_ms"].append((perf_counter_ns() - started) / 1e6)
        started = perf_counter_ns()
        recovered = zxingcpp.read_barcode(Image.open(BytesIO(physical)), formats=zxingcpp.BarcodeFormat.QRCode)
        exact = recovered is not None and recovered.bytes == binary and UNPACK.decompress(recovered.bytes).decode() == text
        elapsed["read_and_decode_ms"].append((perf_counter_ns() - started) / 1e6)
        totals.update({
            "exact": exact, "png_bytes": len(physical), "binary_payload_bytes": len(binary),
            "source_utf8_bytes": len(text.encode()), "raster_pixels": image.width * image.height,
        })
    return {
        **totals, "cases": len(samples), "barcode_library_bytes": Path(zxingcpp.__file__).stat().st_size,
        **{name: {"p50": quantile(v, 0.5), "p95": quantile(v, 0.95)} for name, v in elapsed.items()},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.write_text(json.dumps(experiment(fixture()), indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
