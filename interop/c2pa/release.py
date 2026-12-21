# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Prepare a pinned release configuration and package its gated evidence."""

import argparse
import io
import json
import os
import sys
import tarfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import (MAX_TOOL, PRODUCT_VERSION, PURPOSES, ROOT, Rejected, digest,
                       load_release, output_location, pin_file, private_directory, publish,
                       read_file, require, stage_signer)

SOURCES = ("interop/c2pa/generator.py", "interop/c2pa/security_gate.py", "interop/c2pa/release.py",
           "interop/c2pa/validation.py", "interop/c2pa/validate-active-manifest.jq",
           "interop/c2pa/assessment-profile.json", "scripts/sign-c2pa-asset.sh")


def pin(path):
    path = Path(path).resolve(strict=True)
    return {"path": str(path), "sha256": digest(read_file(path, MAX_TOOL, private=True))}


def prepare(args):
    signer = json.loads(read_file(args.signer_config, 16384, private=True))
    files = [ROOT / name for name in SOURCES]
    files.extend([args.signer_config, Path(signer["chain_path"])])
    runtime = json.loads(read_file(args.runtime_inventory, 4 * 1024 * 1024, private=True))
    for entry in runtime["files"]:
        path, _ = pin_file(entry if set(entry) == {"path", "sha256"} else {key: entry[key] for key in ("path", "sha256")})
        files.append(path)
    files.append(args.runtime_inventory)
    configuration = {"product_version": PRODUCT_VERSION, "purpose": args.purpose,
        "platform": {"system": "Darwin", "version": "27.0", "architecture": "arm64"},
        "profile": pin(ROOT / "interop/c2pa/assessment-profile.json"),
        "tools": {name: pin(path) for name, path in {"python": sys.executable, "jq": args.jq,
                  "signer": args.signer, "engine": args.engine}.items()},
        "files": [pin(path) for path in dict.fromkeys(Path(path).resolve(strict=True) for path in files)],
        "claim_signer": [str(args.signer.resolve(strict=True)), "--config", str(args.signer_config.resolve(strict=True))],
        "c2pa_trust": pin(args.c2pa_trust), "c2pa_trust_uri": args.c2pa_trust_uri,
        "tsa_trust": pin(args.tsa_trust), "tsa_trust_uri": args.tsa_trust_uri,
        "test_trust": pin(args.test_trust) if args.test_trust else None, "test_trust_uri": args.test_trust_uri,
        "security": {"scan": pin(args.scan), "sbom": pin(args.sbom), "ledger": pin(args.ledger),
                     "previous": [pin(path) for path in args.previous]}}
    destination = output_location(args.output)
    try:
        with private_directory(dir=destination[0].parent, prefix=".warm-release-") as temporary:
            stage = Path(temporary) / "release.json"
            stage.write_text(json.dumps(configuration, indent=2) + "\n")
            stage.chmod(0o600)
            config, _, _, pinned = load_release(stage)
            validate_signer(config, pinned)
            publish(stage, destination)
    finally:
        os.close(destination[1])


def validate_signer(configuration, pinned):
    with private_directory(prefix="warm-c2pa-release-signer-", dir="/private/tmp") as temporary:
        stage_signer(configuration["claim_signer"], pinned, configuration["tools"]["signer"], Path(temporary),
                     configuration["purpose"])


def package(args):
    configuration, _, _, pinned = load_release(args.configuration)
    validate_signer(configuration, pinned)
    entries = [*configuration["tools"].values(), *configuration["files"], configuration["profile"],
               configuration["c2pa_trust"], configuration["tsa_trust"]]
    if configuration["test_trust"] is not None:
        entries.append(configuration["test_trust"])
    entries += [configuration["security"][key] for key in ("scan", "sbom", "ledger")]
    entries += configuration["security"]["previous"]
    destination = output_location(args.output)
    try:
        with private_directory(dir=destination[0].parent, prefix=".warm-package-") as temporary:
            archive_path = Path(temporary) / "release.tar.gz"
            inventory = []
            with tarfile.open(archive_path, "w:gz") as archive:
                def add(name, data):
                    info = tarfile.TarInfo(name)
                    info.size, info.mode = len(data), 0o600
                    archive.addfile(info, io.BytesIO(data))
                add("release.json", (json.dumps(configuration, indent=2) + "\n").encode())
                for index, entry in enumerate(entries):
                    path, data = pin_file(entry)
                    name = "inputs/" + str(index) + "-" + path.name
                    require("/" not in path.name and path.name not in ("", ".", ".."), "Invalid package member")
                    add(name, data)
                    inventory.append(dict(entry, archive_member=name))
                add("inventory.json", (json.dumps(inventory, indent=2) + "\n").encode())
            archive_path.chmod(0o600)
            publish(archive_path, destination)
    finally:
        os.close(destination[1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    creation = commands.add_parser("prepare")
    for name in ("signer-config", "signer", "engine", "jq", "c2pa-trust", "tsa-trust", "runtime-inventory", "scan", "sbom", "ledger", "output"):
        creation.add_argument("--" + name, type=Path, required=True)
    for name in ("c2pa-trust-uri", "tsa-trust-uri"):
        creation.add_argument("--" + name, required=True, help="URI naming the trust list's published source")
    creation.add_argument("--test-trust", type=Path, help="Assessment test root, trusted only to verify the output")
    creation.add_argument("--test-trust-uri", help="URI naming the test trust list")
    creation.add_argument("--purpose", choices=PURPOSES, required=True)
    creation.add_argument("--previous", type=Path, action="append", default=[])
    packaging = commands.add_parser("package")
    packaging.add_argument("configuration", type=Path)
    packaging.add_argument("output", type=Path)
    args = parser.parse_args()
    previous = os.umask(0o077)
    try:
        (prepare if args.command == "prepare" else package)(args)
    except (Rejected, OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        print("Release preparation rejected: " + (str(error) if isinstance(error, Rejected) else type(error).__name__), file=sys.stderr)
        return 1
    finally:
        os.umask(previous)
    return 0


if __name__ == "__main__":
    sys.exit(main())
