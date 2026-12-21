#!/usr/bin/env python3
# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""WARM asset signing: bounded PNG generation under one pinned assessment profile."""

import argparse
from contextlib import contextmanager
import datetime as dt
import hashlib
import json
import os
import platform
import re
import resource
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "interop/c2pa"))
PRODUCT_NAME = "WARM asset signing"
PRODUCT_VERSION = "0.8.1"
SPEC_VERSION = "2.4"
SDK_VERSION = "0.91.7"
PROFILE = {"schema": 1, "id": "png-v" + PRODUCT_VERSION.replace(".", ""), "product_version": PRODUCT_VERSION,
           "specification": SPEC_VERSION, "media_types": ["image/png"], "compressed": False,
           "detached": False, "timestamp_requests": False, "max_asset_bytes": 16 * 1024 * 1024,
           "max_manifest_bytes": 1024 * 1024, "max_pixels": 16_777_216, "max_jumbf_depth": 16}
MAX_ASSET = PROFILE["max_asset_bytes"]
MAX_MANIFEST = PROFILE["max_manifest_bytes"]
MAX_PIXELS = PROFILE["max_pixels"]
MAX_JUMBF_DEPTH = PROFILE["max_jumbf_depth"]
MAX_PROVENANCE = 4 * 1024 * 1024
MAX_REPORT = 16 * 1024 * 1024
MAX_CONFIG = 1024 * 1024
MAX_TOOL = 256 * 1024 * 1024
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
PROVENANCE_LABEL = "org.writerslogic.hms.provenance"
PROVENANCE_PROFILE = "urn:hms:provenance:v2"
PARENT_LABEL = "source"
PURPOSES = ("production", "assessment")
UNTRUSTED = "signingCredential.untrusted"
MAX_TRUST_URI = 512


class Rejected(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Rejected(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "JSON contains a duplicate key")
        result[key] = value
    return result


def parse_json(data):
    try:
        return json.loads(data, object_pairs_hook=unique_object,
                          parse_constant=lambda _: require(False, "JSON contains a non-finite number"))
    except (UnicodeError, json.JSONDecodeError) as error:
        raise Rejected("Invalid UTF-8 JSON") from error


def read_file(path, maximum, private=False):
    descriptor = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    try:
        before = os.fstat(descriptor)
        require(stat.S_ISREG(before.st_mode), "Input must be a regular non-symlink file")
        require(0 <= before.st_size <= maximum, "Input exceeds its size limit")
        if private:
            require(before.st_uid in (0, os.geteuid()), "Configuration has an unexpected owner")
            require(before.st_mode & 0o022 == 0, "Configuration is writable by another account")
        chunks = []
        remaining = maximum + 1
        while remaining:
            chunk = os.read(descriptor, min(remaining, 1024 * 1024))
            if not chunk:
                break
            chunks.append(chunk)
            remaining -= len(chunk)
        data = b"".join(chunks)
        after = os.fstat(descriptor)
        fields = ("st_dev", "st_ino", "st_size", "st_mtime_ns", "st_ctime_ns")
        require(len(data) <= maximum, "Input exceeds its size limit")
        require(all(getattr(before, f) == getattr(after, f) for f in fields), "Input changed while being read")
        require(len(data) == after.st_size, "Input was not read completely")
        return data
    finally:
        os.close(descriptor)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pin_file(entry, maximum=MAX_TOOL):
    require(isinstance(entry, dict) and set(entry) == {"path", "sha256"}, "Invalid pinned-file entry")
    require(isinstance(entry["path"], str) and entry["path"], "Pinned path is missing")
    require(isinstance(entry["sha256"], str) and re.fullmatch(r"[0-9a-f]{64}", entry["sha256"]), "Invalid pinned SHA-256")
    path = Path(entry["path"])
    if not path.is_absolute():
        path = ROOT / path
    data = read_file(path, maximum, private=True)
    require(digest(data) == entry["sha256"], "Pinned file hash mismatch")
    return path, data


def check_profile(data):
    """The profile file declares the configuration; the constants above enforce it."""
    require(parse_json(data) == PROFILE, "Assessment profile differs from this generator's enforced profile")


def jumbf(data, depth=1):
    """Checks JUMBF box bounds, nesting depth and the absence of compressed content."""
    offset = 0
    while offset < len(data):
        require(len(data) - offset >= 8, "PNG manifest box exceeds its bounds")
        length, kind = struct.unpack_from(">I4s", data, offset)
        header = 8
        if length == 1:
            require(len(data) - offset >= 16, "PNG manifest box exceeds its bounds")
            length, header = struct.unpack_from(">Q", data, offset + 8)[0], 16
        elif length == 0:
            length = len(data) - offset
        require(header <= length <= len(data) - offset, "PNG manifest box exceeds its bounds")
        require(kind != b"brob", "PNG assessment profile rejects compressed manifests")
        if kind == b"jumb":
            require(depth <= MAX_JUMBF_DEPTH, "PNG profile JUMBF nesting exceeds its limit")
            jumbf(data[offset + header:offset + length], depth + 1)
        offset += length


def png(data):
    """Checks PNG structure and profile limits; returns the embedded manifest store, if any."""
    require(len(data) <= MAX_ASSET, "Input exceeds its size limit")
    require(data.startswith(PNG_SIGNATURE), "Only PNG content is supported")
    offset, seen_data, seen_header, manifest = 8, False, False, None
    while offset < len(data):
        require(len(data) - offset >= 12, "Truncated PNG chunk")
        length = struct.unpack_from(">I", data, offset)[0]
        require(length < 2 ** 31, "PNG chunk length exceeds the format limit")
        end = offset + 12 + length
        require(end <= len(data), "PNG chunk exceeds input")
        kind, payload = data[offset + 4:offset + 8], data[offset + 8:end - 4]
        require(zlib.crc32(kind + payload) & 0xFFFFFFFF == struct.unpack_from(">I", data, end - 4)[0], "PNG chunk CRC mismatch")
        if not seen_header:
            require(kind == b"IHDR" and length == 13, "PNG must start with IHDR")
            width, height = struct.unpack_from(">II", payload)
            require(width > 0 and height > 0 and width * height <= MAX_PIXELS, "PNG dimensions exceed the supported limit")
            seen_header = True
        else:
            require(kind != b"IHDR", "PNG repeats IHDR")
        if kind == b"caBX":
            require(manifest is None, "PNG carries more than one manifest store")
            require(length <= MAX_MANIFEST, "PNG manifest store exceeds the profile limit")
            jumbf(payload)
            manifest = payload
        seen_data = seen_data or kind == b"IDAT"
        if kind == b"IEND":
            require(length == 0 and end == len(data) and seen_data, "Invalid PNG end or missing image data")
            return manifest
        offset = end
    raise Rejected("PNG is missing IEND")


def safe_environment():
    result = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin", "LANG": "C", "LC_ALL": "C"}
    for key in ("HOME", "USER", "LOGNAME", "TMPDIR"):
        if key in os.environ:
            result[key] = os.environ[key]
    return result


@contextmanager
def private_directory(prefix="warm-c2pa-", dir=None):
    require(shutil.rmtree.avoids_symlink_attacks, "This host lacks descriptor-based temporary-directory cleanup")
    path = tempfile.mkdtemp(prefix=prefix, dir=dir)
    try:
        yield path
    finally:
        shutil.rmtree(path)


def child_limits():
    resource.setrlimit(resource.RLIMIT_FSIZE, (2 * MAX_ASSET, 2 * MAX_ASSET))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def run(arguments, destination, timeout=60, environment=None, stdin=None):
    with destination.open("xb") as output, tempfile.TemporaryFile() as errors:
        process = subprocess.Popen(arguments, stdin=subprocess.DEVNULL if stdin is None else stdin,
                                   stdout=output, stderr=errors,
                                   env=safe_environment() if environment is None else environment,
                                   start_new_session=True, preexec_fn=child_limits)
        try:
            result = process.wait(timeout=timeout)
        except BaseException:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                # The process group already exited; there is nothing left to kill.
                pass
            process.wait()
            raise
        errors.seek(0)
        detail = errors.read(600).decode("utf-8", "replace").strip().splitlines()
    require(result == 0, "C2PA subprocess " + destination.stem + " failed (exit " + str(result) + ")"
            + (": " + detail[-1][:300] if detail else ""))


def output_location(value):
    path = Path(value).absolute()
    require(path.name not in ("", ".", ".."), "Invalid output filename")
    descriptor = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        metadata = os.fstat(descriptor)
        require(metadata.st_uid in (0, os.geteuid()) and metadata.st_mode & 0o022 == 0,
                "Output directory must be controlled by this account and not writable by another account")
        require(not os.path.lexists(path), "Output already exists")
        return path, descriptor
    except BaseException:
        os.close(descriptor)
        raise


def publish(source, location):
    path, directory = location
    current, original = os.stat(path.parent), os.fstat(directory)
    require(current.st_ino == original.st_ino and current.st_dev == original.st_dev, "Output directory changed")
    with source.open("rb") as stream:
        os.fsync(stream.fileno())
    os.link(source, path.name, dst_dir_fd=directory, follow_symlinks=False)
    os.fsync(directory)


def trust_uri(value):
    """Validation results cite this URI as the list a credential was found in."""
    require(isinstance(value, str) and 0 < len(value) <= MAX_TRUST_URI and all(33 <= ord(c) <= 126 for c in value),
            "Trust list URI must be 1 to 512 visible ASCII characters")
    return value


def content_uri(role, data):
    return "urn:warm:trust:" + role + ":sha256:" + digest(data)


def pem_text(data, name):
    require(data.isascii() and (not data or b"-----BEGIN CERTIFICATE-----" in data), "Invalid " + name + " trust anchors")
    return data.decode("ascii")


def trust_sets(claim, claim_uri, tsa, tsa_uri, test=None, test_uri=None):
    """Ingredients are trusted only through the named claim and timestamp lists. A test root, kept as its own
    named list, joins them only to verify the generator's own test-signed output."""
    sign = [{"kind": "manifest", "uri": trust_uri(claim_uri), "pem": pem_text(claim, "claim-signing")},
            {"kind": "tsa", "uri": trust_uri(tsa_uri), "pem": pem_text(tsa, "timestamp")}]
    verify = list(sign)
    if test is not None:
        require(test, "Test trust list is empty")
        verify.append({"kind": "manifest", "uri": trust_uri(test_uri), "pem": pem_text(test, "test")})
    require(len({entry["uri"] for entry in verify}) == len(verify), "Trust list URIs must be distinct")
    return {"sign": sign, "verify": verify}


def claim_anchors(trust_set):
    return any(entry["kind"] == "manifest" and entry["pem"] for entry in trust_set)


def load_release(path):
    config = parse_json(read_file(path, MAX_CONFIG, private=True))
    required = {"product_version", "purpose", "platform", "profile", "tools", "files", "claim_signer",
                "c2pa_trust", "c2pa_trust_uri", "tsa_trust", "tsa_trust_uri", "test_trust", "test_trust_uri", "security"}
    require(isinstance(config, dict) and set(config) == required, "Invalid release configuration fields")
    require(config["product_version"] == PRODUCT_VERSION, "Unsupported product release")
    require(config["purpose"] in PURPOSES, "Release purpose must be production or assessment")
    require(config["platform"] == {"system": "Darwin", "version": "27.0", "architecture": "arm64"}, "Unsupported release platform declaration")
    require(platform.system() == "Darwin" and platform.machine() == "arm64"
            and platform.mac_ver()[0] == "27.0", "Release signing requires macOS 27.0 arm64")
    check_profile(pin_file(config["profile"], MAX_CONFIG)[1])
    require(isinstance(config["tools"], dict) and set(config["tools"]) == {"python", "jq", "signer", "engine"}, "Release tool inventory is incomplete")
    tools = {}
    for name, entry in config["tools"].items():
        target, _ = pin_file(entry)
        require(target.is_absolute() and os.access(target, os.X_OK), "Pinned tool is not executable")
        tools[name] = str(target)
    require(Path(tools["python"]).resolve() == Path(sys.executable).resolve(), "Unexpected Python runtime")
    require(isinstance(config["files"], list) and 5 <= len(config["files"]) <= 128, "Release component inventory is incomplete or exceeds its limit")
    pinned = {}
    total = 0
    for entry in config["files"]:
        target, data = pin_file(entry, MAX_TOOL)
        total += len(data)
        require(total <= MAX_TOOL, "Pinned release files exceed their combined size limit")
        require(str(target) not in pinned, "Repeated pinned component")
        pinned[str(target)] = data
    for relative in ("interop/c2pa/generator.py", "interop/c2pa/security_gate.py", "interop/c2pa/validate-active-manifest.jq",
                     "interop/c2pa/assessment-profile.json", "scripts/sign-c2pa-asset.sh"):
        require(str(ROOT / relative) in pinned, "Release does not pin a generator component")
    command = config["claim_signer"]
    require(isinstance(command, list) and len(command) == 3 and all(isinstance(v, str) and v for v in command)
            and command[0] == tools["signer"] and command[1] == "--config", "Release must use the pinned native signer and its configuration")
    require(str(Path(command[2])) in pinned, "Signer configuration is not pinned")
    signer_config = parse_json(pinned[str(Path(command[2]))])
    require(isinstance(signer_config, dict) and str(Path(signer_config.get("chain_path", ""))) in pinned, "Signer public chain is not pinned")
    _, anchors = pin_file(config["c2pa_trust"], MAX_PROVENANCE)
    _, tsa = pin_file(config["tsa_trust"], MAX_PROVENANCE)
    require(b"-----BEGIN CERTIFICATE-----" in anchors, "Claim-signing trust anchors are missing")
    test = None
    if config["test_trust"] is not None:
        require(config["purpose"] == "assessment", "Only an assessment release may trust a test root")
        _, test = pin_file(config["test_trust"], MAX_PROVENANCE)
    else:
        require(config["test_trust_uri"] is None, "Test trust URI given without a test trust list")
    trust = trust_sets(anchors, config["c2pa_trust_uri"], tsa, config["tsa_trust_uri"], test, config["test_trust_uri"])
    security = config["security"]
    require(isinstance(security, dict) and set(security) == {"scan", "sbom", "ledger", "previous"}
            and isinstance(security["previous"], list), "Release security inputs are incomplete")
    reports = {key: pin_file(security[key], 32 * 1024 * 1024)[1] for key in ("scan", "sbom", "ledger")}
    sbom = parse_json(reports["sbom"])
    require(sbom.get("bomFormat") == "CycloneDX", "Release requires a CycloneDX software inventory")
    covered = {entry.get("value") for entry in sbom.get("metadata", {}).get("properties", [])
               if entry.get("name") == "warm:input-sha256"}
    require(all(entry["sha256"] in covered for entry in config["tools"].values()),
            "Release tools differ from the scanned runtime inventory")
    previous = [parse_json(pin_file(entry, MAX_REPORT)[1]) for entry in security["previous"]]
    import security_gate
    try:
        security_gate.check(parse_json(reports["scan"]), reports["scan"], reports["sbom"],
                            parse_json(reports["ledger"]), previous, dt.datetime.now(dt.timezone.utc))
    except ValueError as error:
        raise Rejected(str(error)) from error
    return config, tools, trust, pinned


def signer_info(command, stage):
    metadata = stage / "signer-info.json"
    run([*command, "--signer-info"], metadata, 10)
    info = parse_json(read_file(metadata, MAX_CONFIG))
    require(isinstance(info, dict) and info.get("alg") == "es256", "The claim signer must use ES256")
    require(info.get("tsa_url") is None, "PNG assessment profile does not request timestamps")
    require(isinstance(info.get("sign_cert"), str) and "-----BEGIN CERTIFICATE-----" in info["sign_cert"],
            "The claim signer did not report its certificate chain")
    return info


def stage_signer(command, pinned, signer_entry, stage, purpose):
    signer = stage / "keychain-signer"
    signer.write_bytes(pin_file(signer_entry)[1])
    signer.chmod(0o700)
    config = parse_json(pinned[str(Path(command[2]))])
    chain = stage / "chain.pem"
    chain.write_bytes(pinned[str(Path(config["chain_path"]))])
    config["chain_path"] = str(chain)
    configuration = stage / "signer.json"
    configuration.write_text(json.dumps(config))
    callback = [str(signer), "--config", str(configuration)]
    info = signer_info(callback, stage)
    require(info.get("hms_test_only") is False and info.get("hms_user_presence_required") is True,
            "Release signing requires the operator-authorized native signer; test-only signers are forbidden")
    require(purpose != "production" or info.get("hms_c2pa_claim_signing_eku") is True,
            "Production signing requires a certificate with the C2PA claim-signing EKU")
    return callback, info


def definition(provenance):
    """The manifest a signature covers: the parent PNG is opened, and the supplied
    provenance JSON is identified by digest only."""
    return {
        "claim_generator_info": [{"name": PRODUCT_NAME, "version": PRODUCT_VERSION, "specVersion": SPEC_VERSION}],
        "assertions": [
            {"label": "c2pa.actions.v2", "created": True,
             "data": {"actions": [{"action": "c2pa.opened", "parameters": {"ingredientIds": [PARENT_LABEL]}}],
                      "allActionsIncluded": True}},
            {"label": PROVENANCE_LABEL,
             "data": {"profile": PROVENANCE_PROFILE, "memoryDigestAlg": "sha256", "memoryDigest": digest(provenance)}},
        ],
    }


def failure_codes(report):
    """Every validation failure code: active manifest and ingredient deltas."""
    found = []

    def walk(value):
        if isinstance(value, dict):
            for key, item in value.items():
                if key == "failure" and isinstance(item, list):
                    found.extend(entry.get("code") for entry in item if isinstance(entry, dict))
                else:
                    walk(item)
        elif isinstance(value, list):
            for item in value:
                walk(item)

    walk(report.get("validation_results", {}))
    return found


def validate_with(tools, stage, asset, trust_path, name, detailed=True):
    report = stage / (name + ".json")
    arguments = [tools["engine"], "validate", str(asset), str(trust_path), "@now"]
    run(arguments + (["--detailed"] if detailed else []), report)
    return report, parse_json(read_file(report, MAX_REPORT))


def sign(args):
    require(args.development != bool(args.release), "Choose --development or --release configuration")
    require(args.manifest_mode == "embedded", "PNG assessment profile permits only uncompressed embedded PNG")
    require(Path(args.output).suffix.lower() == ".png", "Signed output must use .png")
    source = read_file(args.source, MAX_ASSET)
    incoming = png(source)
    provenance = read_file(args.provenance, MAX_PROVENANCE)
    require(provenance, "Provenance input is empty")
    pinned, config, purpose = None, None, "development"
    if args.development:
        engine = args.engine or shutil.which("warm-c2pa-engine")
        tools = {"engine": str(Path(engine).absolute()) if engine else None, "jq": shutil.which("jq")}
        require(all(tools.values()), "The C2PA engine and jq are required")
        claim = args.claim_signer.split()
        require(claim, "Missing signer command")
        selected = shutil.which(claim[0])
        require(selected is not None, "Development signer executable is unavailable")
        claim[0] = str(Path(selected).absolute())
        claim_pem, tsa_pem = (read_file(path, MAX_PROVENANCE) if path else b"" for path in (args.claim_trust, args.tsa_trust))
        test_pem = read_file(args.test_trust, MAX_PROVENANCE) if args.test_trust else None
        require(args.test_trust_uri is None or test_pem is not None, "Test trust URI given without a test trust list")
        trust = trust_sets(claim_pem, args.claim_trust_uri or content_uri("manifest", claim_pem),
                           tsa_pem, args.tsa_trust_uri or content_uri("tsa", tsa_pem), test_pem,
                           args.test_trust_uri or (content_uri("test", test_pem) if test_pem is not None else None))
    else:
        require(all(value is None for value in (args.engine, args.claim_trust, args.tsa_trust, args.test_trust,
                                                args.claim_trust_uri, args.tsa_trust_uri, args.test_trust_uri)),
                "Release tools and trust lists come from the pinned release")
        config, tools, trust, pinned = load_release(args.release)
        purpose = config["purpose"]
        claim = config["claim_signer"]
        require(not args.claim_signer or args.claim_signer == " ".join(claim), "Claim signer differs from the pinned release")
    output, report = output_location(args.output), None
    try:
        if args.report:
            report = output_location(args.report)
            require(output[0] != report[0], "Asset and report paths must differ")
            require(os.fstat(output[1]).st_dev == os.fstat(report[1]).st_dev, "Report must share the output filesystem")
        previous_mask = os.umask(0o077)
        try:
            with private_directory(prefix=".warm-c2pa-", dir=output[0].parent) as directory:
                stage = Path(directory)
                if pinned is not None:
                    for name in ("engine", "jq"):
                        executable = stage / name
                        executable.write_bytes(pin_file(config["tools"][name])[1])
                        executable.chmod(0o700)
                        tools[name] = str(executable)
                version = stage / "engine-version.txt"
                run([tools["engine"], "--version"], version, 10)
                require(read_file(version, 1024).decode().strip()
                        == "warm-c2pa-engine " + PRODUCT_VERSION + " SDK " + SDK_VERSION, "Unsupported C2PA engine version")
                source_path, signed_path = stage / "source.png", stage / "signed.png"
                source_path.write_bytes(source)
                sign_trust, verify_trust = stage / "sign-trust.json", stage / "verify-trust.json"
                sign_trust.write_text(json.dumps({"anchors": trust["sign"]}))
                verify_trust.write_text(json.dumps({"anchors": trust["verify"]}))
                # Without a claim trust list nothing can be trusted, so only then
                # is an untrusted signer tolerated.
                ingredient_tolerated, tolerated = ([] if claim_anchors(trust[key]) else [UNTRUSTED]
                                                   for key in ("sign", "verify"))
                if incoming is not None:
                    _, received = validate_with(tools, stage, source_path, sign_trust, "ingredient")
                    failures = failure_codes(received)
                    require(all(code in ingredient_tolerated for code in failures),
                            "Incoming Content Credentials failed validation: " + ", ".join(sorted(set(failures))))
                with private_directory(prefix="warm-c2pa-callback-", dir="/private/tmp" if sys.platform == "darwin" else "/tmp") as callback_directory:
                    callback = Path(callback_directory)
                    if pinned is not None:
                        claim, info = stage_signer(claim, pinned, config["tools"]["signer"], callback, purpose)
                    else:
                        info = signer_info(claim, callback)
                    chain_path = stage / "chain.pem"
                    chain_path.write_text(info["sign_cert"])
                    manifest_path = stage / "manifest.json"
                    manifest_path.write_text(json.dumps(definition(provenance)))
                    run([tools["engine"], "sign", str(source_path), str(manifest_path), str(chain_path),
                         str(sign_trust), str(signed_path), "--", *claim], stage / "sign.log", 120)
                signed = read_file(signed_path, MAX_ASSET)
                require(png(signed) is not None, "Signed output carries no manifest store")
                verification_path, verification = validate_with(tools, stage, signed_path, verify_trust, "verify")
                failures = failure_codes(verification)
                require(all(code in tolerated for code in failures),
                        "Signed output failed validation: " + ", ".join(sorted(set(failures))))
                predicate = ROOT / "interop/c2pa/validate-active-manifest.jq"
                if pinned is not None:
                    predicate_path = stage / "validate.jq"
                    predicate_path.write_bytes(pinned[str(predicate)])
                    predicate = predicate_path
                run([tools["jq"], "-e", "--arg", "digest", digest(provenance), "--arg", "product", PRODUCT_NAME,
                     "--arg", "version", PRODUCT_VERSION, "--arg", "spec", SPEC_VERSION,
                     "--arg", "provenance_label", PROVENANCE_LABEL, "--arg", "provenance_profile", PROVENANCE_PROFILE,
                     "--argjson", "allow_untrusted", json.dumps(bool(tolerated)), "-f", str(predicate),
                     str(verification_path)], stage / "predicate.json", 10)
                if report:
                    crjson_path, _ = validate_with(tools, stage, signed_path, verify_trust, "crjson", detailed=False)
                    publish(crjson_path, report)
                with signed_path.open("rb") as asset:
                    os.fsync(asset.fileno())
                publish(signed_path, output)
        finally:
            os.umask(previous_mask)
    finally:
        os.close(output[1])
        if report:
            os.close(report[1])
    print("Signed PNG published; policy=" + purpose + ("-untrusted" if tolerated else "-trusted"))


def parser():
    result = argparse.ArgumentParser(description=__doc__)
    result.add_argument("--version", action="version", version=PRODUCT_NAME + " " + PRODUCT_VERSION)
    mode = result.add_mutually_exclusive_group(required=True)
    mode.add_argument("--development", action="store_true")
    mode.add_argument("--release", type=Path)
    result.add_argument("--engine", type=Path, help="Development engine path")
    result.add_argument("--claim-trust", type=Path, help="Development claim-signing trust list")
    result.add_argument("--tsa-trust", type=Path, help="Development timestamp trust list")
    result.add_argument("--test-trust", type=Path, help="Development test root, trusted only to verify the output")
    for role in ("claim", "tsa", "test"):
        result.add_argument("--" + role + "-trust-uri", help="URI naming the development " + role + " trust list")
    result.add_argument("--manifest-mode", choices=("embedded", "compressed", "detached"), default="embedded")
    result.add_argument("--report", help="Write the signed output's crJSON validation report here")
    result.add_argument("source")
    result.add_argument("output")
    result.add_argument("provenance")
    result.add_argument("claim_signer", nargs="?", default="")
    return result


def interrupted(_number, _frame):
    raise Rejected("Signing interrupted")


def main():
    signal.signal(signal.SIGTERM, interrupted)
    try:
        sign(parser().parse_args())
    except (Rejected, OSError, subprocess.TimeoutExpired, KeyboardInterrupt) as error:
        message = str(error) if isinstance(error, Rejected) else type(error).__name__
        print("C2PA generation rejected: " + message, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
