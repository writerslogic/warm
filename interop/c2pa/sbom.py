# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Bind Syft inventory to the compiled C2PA engine and observed local runtime."""

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import PRODUCT_VERSION, SDK_VERSION, digest, parse_json, read_file, require

# Syft must scan a directory holding the engine lock file as engine/Cargo.lock.
LOCK_LOCATION = "/engine/Cargo.lock"
from security_gate import write_fresh


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--syft", type=Path, required=True)
    parser.add_argument("--generator-build", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--scope-receipt", type=Path, required=True)
    args = parser.parse_args()
    sbom_bytes, graph_bytes, runtime_bytes = (read_file(args.syft, 32 * 1024 * 1024),
        read_file(args.generator_build, 32 * 1024 * 1024), read_file(args.runtime, 4 * 1024 * 1024))
    sbom = parse_json(sbom_bytes)
    require(sbom.get("bomFormat") == "CycloneDX" and isinstance(sbom.get("components"), list), "Expected Syft CycloneDX input")
    compiled = set()
    for line in graph_bytes.splitlines():
        record = parse_json(line)
        if record.get("reason") == "compiler-artifact":
            match = re.search(r"#([^#@]+)@([^@]+)$", record.get("package_id", ""))
            require(match is not None, "Unknown Cargo package identifier")
            compiled.add(match.groups())
    require(("warm-c2pa-engine", PRODUCT_VERSION) in compiled and ("c2pa", SDK_VERSION) in compiled,
            "Build graph does not contain the pinned C2PA engine and SDK")
    excluded, included = [], []
    for component in sbom["components"]:
        locations = {entry["value"] for entry in component.get("properties", []) if entry["name"].startswith("syft:location:")}
        if locations == {LOCK_LOCATION} and (component["name"], component.get("version")) not in compiled:
            excluded.append({"name": component["name"], "version": component.get("version"),
                             "reason": "absent from the concrete producer compiler-artifact graph"})
        else:
            included.append(component)
    runtime = parse_json(runtime_bytes)
    require(isinstance(runtime.get("components"), list), "Runtime inventory components are missing")
    included.extend(runtime["components"])
    identifiers = {component["bom-ref"] for component in included}
    require(len(identifiers) == len(included), "Duplicate SBOM component identifier")
    sbom["components"] = included
    sbom["dependencies"] = [dict(item, dependsOn=[key for key in item.get("dependsOn", []) if key in identifiers])
        for item in sbom.get("dependencies", []) if item["ref"] in identifiers]
    sbom.setdefault("metadata", {}).setdefault("properties", []).extend([
        {"name": "warm:producer-build-sha256", "value": digest(graph_bytes)},
        {"name": "warm:runtime-inventory-sha256", "value": digest(runtime_bytes)}])
    for entry in runtime.get("files", []):
        sbom["metadata"]["properties"].append({"name": "warm:input-sha256", "value": entry["sha256"]})
    receipt = {"syft_sha256": digest(sbom_bytes), "producer_build_sha256": digest(graph_bytes),
        "runtime_sha256": digest(runtime_bytes), "producer_compiled_packages": len(compiled),
        "included_components": len(included), "excluded_optional_producer_lock_entries": excluded,
        "limits": "Engine lock entries absent from the compiler-artifact graph are excluded, all others are conservatively included; vendor runtime identities and CPE matches require review; host OS covers its system frameworks. This is local candidate evidence, not a production-release scan."}
    write_fresh(args.output, (json.dumps(sbom, indent=2) + "\n").encode())
    write_fresh(args.scope_receipt, (json.dumps(receipt, indent=2) + "\n").encode())
    print(json.dumps({"components": len(included), "excluded_optional_producer_entries": len(excluded)}))


if __name__ == "__main__":
    main()
