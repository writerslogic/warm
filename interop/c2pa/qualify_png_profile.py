# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Qualify the PNG assessment profile against a pinned assessment release.

Positive cases re-validate samples already signed by the release generator; the
signer is never invoked here. Generation cases must be refused before any output
is published, and trust, time and timestamp-role cases are validation only.
"""

import argparse
import base64
import datetime as dt
import json
import os
import re
import struct
import subprocess
import sys
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import (MAX_ASSET, MAX_JUMBF_DEPTH, MAX_PROVENANCE, PNG_SIGNATURE,
                       PRODUCT_NAME, PRODUCT_VERSION, PROFILE, PROVENANCE_LABEL, PROVENANCE_PROFILE,
                       ROOT, SPEC_VERSION, Rejected, digest, failure_codes, load_release, parse_json,
                       pin_file, private_directory, read_file, require, run, stage_signer, validate_with)
from security_gate import write_fresh

# The PNG supplied in the Administrator's sample library; case a ingests it.
OFFICIAL_PNG_SHA256 = "4c5b26ee01a716bb4031e0f976a31ddb7729b43d879845d4bf984425c160d515"
# The URIs the Conformulator gives the official lists, which validation results cite.
OFFICIAL_TRUST_URI = "https://raw.githubusercontent.com/c2pa-org/conformance-public/main/trust-list/C2PA-TRUST-LIST.pem"
OFFICIAL_TSA_TRUST_URI = "https://raw.githubusercontent.com/c2pa-org/conformance-public/main/trust-list/C2PA-TSA-TRUST-LIST.pem"
# The Conformulator's name for the list holding its session test certificates, which this test root signs.
TEST_TRUST_URI = "session-test-certificates"
# The published Conformulator test signing certificate (DER) and its validity window.
TEST_LEAF_SHA256 = "b27c27d45019dc80d4755a26207b9e02e236e54d70928573d68e4ece18068755"
# crJSON carries no certificate bytes, so a sample names its signer by issuer and serial.
TEST_LEAF_SERIAL = "62a183196dde76b83fb6b2dd2d8461b23f61226c"
TEST_ROOT_CN = "C2PA Conformance Test Root"
EXPIRED_TIME = "2036-02-07T00:00:00Z"
FUTURE_TIME = "2020-01-01T00:00:00Z"
REJECTED = "C2PA generation rejected: "
UNTRUSTED = "signingCredential.untrusted"


def chunk(kind, payload):
    return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)


def box(kind, payload):
    return struct.pack(">I", 8 + len(payload)) + kind + payload


def chunks(data):
    require(data.startswith(PNG_SIGNATURE), "Case source is not PNG")
    offset, result = len(PNG_SIGNATURE), []
    while offset < len(data):
        length = struct.unpack(">I", data[offset:offset + 4])[0]
        result.append((data[offset + 4:offset + 8], offset, length))
        offset += 12 + length
    return result


def with_store(source, store):
    """Insert a caBX chunk after IHDR of a PNG that carries none."""
    found = chunks(source)
    require(all(kind != b"caBX" for kind, _, _ in found), "Case source already carries a manifest store")
    end = found[0][1] + 12 + found[0][2]
    return source[:end] + chunk(b"caBX", store) + source[end:]


def flip(source, kind, position):
    """Flip one byte inside the first chunk of a kind and repair its CRC, keeping the PNG well formed."""
    _, offset, length = next(item for item in chunks(source) if item[0] == kind)
    data = bytearray(source)
    data[offset + 8 + int(length * position)] ^= 0x01
    payload = bytes(data[offset + 4:offset + 8 + length])
    data[offset + 8 + length:offset + 12 + length] = struct.pack(">I", zlib.crc32(payload) & 0xFFFFFFFF)
    return bytes(data)


def flip_action(source):
    """Change one letter of the last CBOR "action" value in the manifest store (an assertion, not the claim)."""
    _, offset, length = next(item for item in chunks(source) if item[0] == b"caBX")
    store = source[offset + 8:offset + 8 + length]
    position = store.rfind(b"\x66action")
    require(position >= 0 and store[position + 8:position + 13] == b"c2pa.", "Signed ingredient has no actions assertion")
    data = bytearray(source)
    data[offset + 8 + position + 13] ^= 0x01
    payload = bytes(data[offset + 4:offset + 8 + length])
    data[offset + 8 + length:offset + 12 + length] = struct.pack(">I", zlib.crc32(payload) & 0xFFFFFFFF)
    return bytes(data)


def nested(depth):
    payload = box(b"jumd", b"c2pa\x00")
    for _ in range(depth):
        payload = box(b"jumb", payload)
    return payload


def generation_cases(ingredients):
    signed, unsigned = ingredients["a"], ingredients["b"]
    padding = MAX_ASSET + 1 - len(unsigned) - 12
    require(padding > 0, "Unsigned ingredient is too large for the oversized-asset case")
    return [
        ("damaged-payload", flip(signed, b"IDAT", 0.5), "embedded",
         "Incoming Content Credentials failed validation: assertion.dataHash.mismatch"),
        ("damaged-manifest", flip_action(signed), "embedded",
         "Incoming Content Credentials failed validation: assertion.hashedURI.mismatch"),
        ("compressed-generation", unsigned, "compressed", "PNG assessment profile permits only uncompressed embedded PNG"),
        ("detached-generation", unsigned, "detached", "PNG assessment profile permits only uncompressed embedded PNG"),
        ("brotli-content", with_store(unsigned, box(b"jumb", box(b"jumd", b"c2pa\x00") + box(b"brob", b"jumb\x00"))),
         "embedded", "PNG assessment profile rejects compressed manifests"),
        ("oversized-box", with_store(unsigned, struct.pack(">I", 4096) + b"jumb" + b"\x00" * 8),
         "embedded", "PNG manifest box exceeds its bounds"),
        ("extended-overflow", with_store(unsigned, struct.pack(">I", 1) + b"jumb" + struct.pack(">Q", 1 << 63) + b"\x00" * 8),
         "embedded", "PNG manifest box exceeds its bounds"),
        ("nested-beyond-limit", with_store(unsigned, nested(MAX_JUMBF_DEPTH + 1)),
         "embedded", "PNG profile JUMBF nesting exceeds its limit"),
        ("oversized-asset", unsigned[:-12] + chunk(b"tEXt", b"x" * padding) + unsigned[-12:],
         "embedded", "Input exceeds its size limit"),
    ]


def codes(report, section):
    manifests = report.get("manifests")
    require(isinstance(manifests, list) and manifests, "crJSON carries no manifests")
    return sorted({entry.get("code") for entry in manifests[0].get("validationResults", {}).get(section, [])})


def trust_view(directory, claim, tsa, test=False):
    """Lists equal to an official list carry its official URI; the test root is its own session list."""
    options = ((["--c2pa-trust-uri", OFFICIAL_TRUST_URI] if claim == "official" else [])
               + (["--tsa-trust-uri", OFFICIAL_TSA_TRUST_URI] if tsa == "official-tsa" else [])
               + (["--test-trust", str(directory / "test-root.pem"), "--test-trust-uri", TEST_TRUST_URI] if test else []))
    return directory / (claim + ".pem"), directory / (tsa + ".pem"), options


def validate_at(runtime, asset, view, time, destination):
    claim, tsa, options = view
    result = subprocess.run(["/opt/homebrew/bin/python3", "-I", "-S", str(ROOT / "interop/c2pa/validation.py"),
                             "--runtime", str(runtime), *options, str(asset), str(claim), str(tsa), time],
                            capture_output=True, timeout=120)
    require(result.returncode == 0, "Assessment validation failed: " + result.stderr.decode(errors="replace").strip())
    write_fresh(destination, result.stdout)
    report = parse_json(result.stdout)
    return report, result.returncode


def generate(case_directory, release, source, mode, provenance):
    case_directory.mkdir(mode=0o700)
    (case_directory / "input.png").write_bytes(source)
    (case_directory / "provenance.json").write_bytes(provenance)
    arguments = ["/bin/bash", str(ROOT / "scripts/sign-c2pa-asset.sh"), "--release", str(release)]
    if mode != "embedded":
        arguments += ["--manifest-mode", mode]
    arguments += [str(case_directory / "input.png"), str(case_directory / "output.png"), str(case_directory / "provenance.json")]
    result = subprocess.run(arguments, capture_output=True, timeout=300)
    remaining = sorted(path.name for path in case_directory.iterdir())
    return result, remaining


def qualify(args):
    started = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    now = started.isoformat().replace("+00:00", "Z")
    config, tools, trust, pinned = load_release(args.release)
    require(config["purpose"] == "assessment", "Qualification requires the assessment release")
    runtime = parse_json(read_file(args.runtime, 1024 * 1024, private=True))
    require(runtime.get("product_version") == PRODUCT_VERSION and runtime.get("engine", {}).get("sha256")
            == config["tools"]["engine"]["sha256"], "Validation runtime does not use the released engine")
    pin_file(runtime["engine"])
    pin_file(runtime["clock"])
    official, official_tsa, test_root = (read_file(path, MAX_PROVENANCE) for path in
                                         (args.official_trust, args.official_tsa_trust, args.test_root))
    sign, verify = trust["sign"], trust["verify"]
    require([(entry["uri"], entry["pem"].encode()) for entry in sign]
            == [(OFFICIAL_TRUST_URI, official), (OFFICIAL_TSA_TRUST_URI, official_tsa)]
            and len(verify) == 3 and (verify[2]["uri"], verify[2]["pem"].encode()) == (TEST_TRUST_URI, test_root),
            "Release must sign with the official lists under their official URIs and verify with the test root")
    provenance = read_file(args.provenance, MAX_PROVENANCE)
    samples = {name: read_file(args.samples / name, MAX_ASSET)
               for name in ("a-ingredient1.png", "a-sample.png", "b-ingredient1.png", "b-sample.png")}
    require(digest(samples["a-ingredient1.png"]) == OFFICIAL_PNG_SHA256, "Case a must ingest the supplied official PNG")
    with private_directory(prefix="warm-c2pa-qualify-signer-", dir="/private/tmp") as temporary:
        _, info = stage_signer(config["claim_signer"], pinned, config["tools"]["signer"], Path(temporary), "assessment")
    leaf = re.search(r"-----BEGIN CERTIFICATE-----([A-Za-z0-9+/=\s]+)-----END CERTIFICATE-----", info["sign_cert"])
    require(info.get("hms_test_only") is False and leaf is not None
            and digest(base64.b64decode("".join(leaf.group(1).split()))) == TEST_LEAF_SHA256,
            "Samples must come from the normal release signer with the published test certificate")
    args.output.mkdir(mode=0o700)
    output = args.output.resolve(strict=True)
    trust = output / "trust"
    trust.mkdir(mode=0o700)
    files = {"official": official, "official-tsa": official_tsa,
             "official-claim-and-tsa": official + official_tsa, "test-root": test_root, "empty": b""}
    for name, data in files.items():
        (trust / (name + ".pem")).write_bytes(data)
    release_view = trust_view(trust, "official", "official-tsa", test=True)
    results = []

    with private_directory(prefix="warm-c2pa-qualify-") as temporary:
        stage = Path(temporary)
        staged = {}
        for name in ("engine", "jq"):
            path = stage / name
            path.write_bytes(pin_file(config["tools"][name])[1])
            path.chmod(0o700)
            staged[name] = str(path)
        predicate = stage / "validate.jq"
        predicate.write_bytes(pinned[str(ROOT / "interop/c2pa/validate-active-manifest.jq")])
        verify_set = stage / "verify-trust.json"
        verify_set.write_text(json.dumps({"anchors": verify}))
        for case in ("a", "b"):
            sample = args.samples / (case + "-sample.png")
            ingredient = args.samples / (case + "-ingredient1.png")
            verification, detailed = validate_with(staged, stage, sample, verify_set, case + "-verify")
            failures = failure_codes(detailed)
            run([staged["jq"], "-e", "--arg", "digest", digest(provenance), "--arg", "product", PRODUCT_NAME,
                 "--arg", "version", PRODUCT_VERSION, "--arg", "spec", SPEC_VERSION,
                 "--arg", "provenance_label", PROVENANCE_LABEL, "--arg", "provenance_profile", PROVENANCE_PROFILE,
                 "--argjson", "allow_untrusted", "false", "-f", str(predicate), str(verification)],
                stage / (case + "-predicate.json"), 10)
            report, _ = validate_at(args.runtime, sample, release_view, now, output / (case + "-crjson.json"))
            inherited = None
            if case == "a":
                source, _ = validate_at(args.runtime, ingredient, release_view, now, output / "a-ingredient-crjson.json")
                upstream = [manifest.get("label") for manifest in source["manifests"]]
                labels = [manifest.get("label") for manifest in report["manifests"]]
                inherited = len(labels) == len(upstream) + 1 and set(upstream) <= set(labels)
            certificate = report["manifests"][0].get("signature", {}).get("certificateInfo", {})
            test_leaf = (str(certificate.get("serialNumber", "")).lower() == TEST_LEAF_SERIAL
                         and certificate.get("issuer", {}).get("CN") == TEST_ROOT_CN)
            passed = not failures and not codes(report, "failure") and inherited is not False and test_leaf
            results.append({"case": case, "kind": "positive", "ingredient": "samples/" + ingredient.name,
                            "ingredient_sha256": digest(samples[ingredient.name]), "asset": "samples/" + sample.name,
                            "asset_sha256": digest(samples[sample.name]), "validation_time": now,
                            "upstream_manifests_inherited": inherited, "signed_by_test_leaf": test_leaf,
                            "passed": passed})

    cases = output / "cases"
    cases.mkdir(mode=0o700)
    ingredients = {"a": samples["a-ingredient1.png"], "b": samples["b-ingredient1.png"]}
    for name, source, mode, expected in generation_cases(ingredients):
        result, remaining = generate(cases / name, args.release, source, mode, provenance)
        message = result.stderr.decode(errors="replace").strip().splitlines()[-1:] or [""]
        write_fresh(output / (name + "-generation.log"), result.stderr)
        rejected = result.returncode != 0 and message[0].startswith(REJECTED)
        reason = message[0][len(REJECTED):] if rejected else None
        matched = reason == expected
        clean = remaining == ["input.png", "provenance.json"]
        results.append({"case": name, "kind": "negative", "ingredient_sha256": digest(source), "input_bytes": len(source),
                        "manifest_mode": mode, "rejection": reason, "rejected_without_asset_publication": rejected and clean,
                        "passed": rejected and matched and clean})

    a_sample, scott = args.samples / "a-sample.png", args.samples / "a-ingredient1.png"
    validations = [
        ("claim-root-in-tsa-only", a_sample, "official", "test-root", False, now, {"failure": [UNTRUSTED]}),
        ("expired-time", a_sample, "official", "official-tsa", True, EXPIRED_TIME,
         {"failure": ["signingCredential.expired", UNTRUSTED]}),
        ("future-credential", a_sample, "official", "official-tsa", True, FUTURE_TIME,
         {"failure": ["signingCredential.expired", UNTRUSTED]}),
        ("timestamp-root-in-tsa-role", scott, "official", "official-tsa", False, now,
         {"failure": [], "success_includes": "timeStamp.trusted"}),
        ("timestamp-root-in-claim-role-only", scott, "official-claim-and-tsa", "empty", False, now,
         {"failure": [], "informational_includes": "timeStamp.untrusted", "success_excludes": "timeStamp.trusted"}),
    ]
    for name, asset, claim, tsa, test, time, expected in validations:
        report, exit_code = validate_at(args.runtime, asset, trust_view(trust, claim, tsa, test), time,
                                        output / (name + "-crjson.json"))
        failures, success, informational = (codes(report, section) for section in ("failure", "success", "informational"))
        passed = failures == sorted(expected["failure"])
        passed &= expected.get("success_includes", "") in success or "success_includes" not in expected
        passed &= expected.get("informational_includes", "") in informational or "informational_includes" not in expected
        passed &= expected.get("success_excludes") not in success
        results.append({"case": name, "kind": "negative" if expected["failure"] or "success_excludes" in expected else "positive",
                        "asset_sha256": digest(read_file(asset, MAX_ASSET)), "claim_trust": claim, "tsa_trust": tsa, "test_trust": test,
                        "validation_time": time, "exit_code": exit_code, "failure_codes": failures,
                        "timestamp_codes": [code for code in success + informational if code.startswith("timeStamp.")],
                        "passed": passed})

    gate = all(result["passed"] for result in results)
    signer = pin_file(config["tools"]["signer"])[1]
    report = {"recorded": started.isoformat(), "profile": PROFILE, "release_sha256": digest(read_file(args.release, 1024 * 1024, private=True)),
              "engine_sha256": config["tools"]["engine"]["sha256"], "signer_sha256": digest(signer),
              "generator_sha256": digest(pinned[str(ROOT / "interop/c2pa/generator.py")]),
              "validation_sha256": digest(pinned[str(ROOT / "interop/c2pa/validation.py")]),
              "clock_sha256": runtime["clock"]["sha256"], "official_png_sha256": OFFICIAL_PNG_SHA256,
              "sample_signer": "release configured with the normal signer and the published test certificate;"
                               " each sample's active manifest names that certificate by issuer and serial",
              "test_leaf_sha256": TEST_LEAF_SHA256, "test_keys_only": True, "results": results,
              "gate": "passed" if gate else "failed"}
    write_fresh(output / "qualification.json", (json.dumps(report, indent=2) + "\n").encode())
    print(json.dumps({"gate": report["gate"], "failed": [result["case"] for result in results if not result["passed"]]}))
    return 0 if gate else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", type=Path, required=True, help="Assessment release configuration")
    parser.add_argument("--runtime", type=Path, required=True, help="Validation runtime receipt")
    parser.add_argument("--samples", type=Path, required=True, help="Directory with a/b ingredient and sample PNGs")
    parser.add_argument("--provenance", type=Path, required=True, help="Provenance signed into a and b")
    parser.add_argument("--official-trust", type=Path, required=True)
    parser.add_argument("--official-tsa-trust", type=Path, required=True)
    parser.add_argument("--test-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="Fresh qualification directory")
    args = parser.parse_args()
    previous = os.umask(0o077)
    try:
        return qualify(args)
    except (Rejected, OSError, subprocess.TimeoutExpired, KeyError, StopIteration) as error:
        print("PNG profile qualification rejected: " + (str(error) if isinstance(error, Rejected) else type(error).__name__),
              file=sys.stderr)
        return 1
    finally:
        os.umask(previous)


if __name__ == "__main__":
    sys.exit(main())
