# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Four-input, offline PNG validation with distinct claim and timestamp trust roles."""

import argparse
import datetime as dt
import json
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import (MAX_ASSET, MAX_CONFIG, MAX_PROVENANCE, MAX_REPORT, PRODUCT_VERSION,
                       Rejected, parse_json, pin_file, private_directory, read_file, require, run,
                       safe_environment, content_uri, trust_sets)


def validation_time(value):
    require(isinstance(value, str), "Validation time must be RFC 3339 text")
    match = re.fullmatch(r"(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?([Zz]|[+-]\d{2}:\d{2})", value)
    require(match is not None, "Validation time must be RFC 3339 with at most nanosecond precision")
    year, month, day, hour, minute, second = map(int, match.groups()[:6])
    fraction, zone = match.group(7), match.group(8)
    require(zone != "-00:00", "Validation time requires a known UTC offset")
    try:
        if zone.upper() == "Z":
            timezone = dt.timezone.utc
        else:
            hours, minutes = int(zone[1:3]), int(zone[4:6])
            require(hours < 24 and minutes < 60, "Invalid RFC 3339 offset")
            offset = dt.timedelta(hours=hours, minutes=minutes)
            timezone = dt.timezone(offset if zone[0] == "+" else -offset)
        instant = dt.datetime(year, month, day, hour, minute, second, tzinfo=timezone)
        delta = instant.astimezone(dt.timezone.utc) - dt.datetime(1970, 1, 1, tzinfo=dt.timezone.utc)
    except (ValueError, OverflowError) as error:
        raise Rejected("Invalid or unsupported RFC 3339 instant") from error
    return delta.days * 86400 + delta.seconds, int((fraction or "").ljust(9, "0"))


def validate(args):
    seconds, nanoseconds = validation_time(args.time)
    require(args.runtime, "Set WARM_C2PA_VALIDATION_RUNTIME or pass --runtime with the built runtime receipt")
    config = parse_json(read_file(args.runtime, MAX_CONFIG, private=True))
    require(isinstance(config, dict) and set(config) == {"product_version", "engine", "clock"}
            and config["product_version"] == PRODUCT_VERSION, "Invalid assessment runtime receipt")
    engine, _ = pin_file(config["engine"])
    clock, _ = pin_file(config["clock"])
    asset = read_file(args.asset, MAX_ASSET)
    claim, tsa = read_file(args.c2pa_trust, MAX_PROVENANCE), read_file(args.tsa_trust, MAX_PROVENANCE)
    test = read_file(args.test_trust, MAX_PROVENANCE) if args.test_trust else None
    require(args.test_trust_uri is None or test is not None, "Test trust URI given without a test trust list")
    anchors = trust_sets(claim, args.c2pa_trust_uri or content_uri("manifest", claim),
                         tsa, args.tsa_trust_uri or content_uri("tsa", tsa), test,
                         args.test_trust_uri or (content_uri("test", test) if test is not None else None))["verify"]
    previous = os.umask(0o077)
    try:
        with private_directory(prefix="warm-c2pa-validation-") as temporary:
            stage = Path(temporary)
            paths = [stage / "asset.png", stage / "trust.json"]
            paths[0].write_bytes(asset)
            paths[1].write_text(json.dumps({"anchors": anchors}))
            environment = safe_environment()
            environment["DYLD_INSERT_LIBRARIES"] = str(clock)
            environment["HMS_C2PA_VALIDATION_EPOCH"] = f"{seconds}:{nanoseconds}"
            output = stage / "crjson.json"
            run([str(engine), "validate", *map(str, paths), args.time], output, environment=environment)
            result = read_file(output, MAX_REPORT)
            report = parse_json(result)
            require(isinstance(report, dict) and isinstance(report.get("manifests"), list), "SDK output is not manifest crJSON")
            for manifest in report["manifests"]:
                require(isinstance(manifest, dict)
                        and validation_time(manifest.get("validationResults", {}).get("validationTime")) == (seconds, nanoseconds),
                        "SDK output did not preserve the requested validation time")
            sys.stdout.buffer.write(result)
    finally:
        os.umask(previous)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runtime", default=os.environ.get("WARM_C2PA_VALIDATION_RUNTIME"), type=Path)
    parser.add_argument("asset", type=Path)
    parser.add_argument("c2pa_trust", type=Path)
    parser.add_argument("tsa_trust", type=Path)
    parser.add_argument("--c2pa-trust-uri", help="URI naming the claim-signing trust list (default: a content URN)")
    parser.add_argument("--tsa-trust-uri", help="URI naming the timestamp trust list (default: a content URN)")
    parser.add_argument("--test-trust", type=Path, help="Test root, trusted as its own claim-signing list")
    parser.add_argument("--test-trust-uri", help="URI naming the test trust list (default: a content URN)")
    parser.add_argument("time")
    try:
        validate(parser.parse_args())
    except (Rejected, OSError) as error:
        print("Assessment validation rejected: " + (str(error) if isinstance(error, Rejected) else type(error).__name__), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
