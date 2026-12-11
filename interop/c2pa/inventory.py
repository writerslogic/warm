# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Record the selected macOS candidate runtime and recursively linked libraries."""

import argparse
import datetime as dt
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import MAX_TOOL, PRODUCT_VERSION, ROOT, SDK_VERSION, digest, read_file
from security_gate import write_fresh


def inventory(args):
    programs = {name: getattr(args, name).resolve(strict=True) for name in ("engine", "signer", "jq", "python")}
    programs["bash"] = Path("/bin/bash")
    if args.clock:
        programs["clock"] = args.clock.resolve(strict=True)
    code = "import json,sys;sys.path.insert(0,'interop/c2pa');import generator;print(json.dumps(sorted({m.__file__ for m in sys.modules.values() if isinstance(getattr(m,'__file__',None),str) and m.__file__.endswith('.so')})))"
    extensions = json.loads(subprocess.check_output([str(programs["python"]), "-I", "-S", "-c", code], cwd=ROOT, timeout=10))
    files, system = {}, set()
    pending = [*programs.values(), *map(Path, extensions)]
    def record(path):
        data = read_file(path, MAX_TOOL, private=True)
        files[str(path)] = {"path": str(path), "sha256": digest(data), "size": len(data)}
    while pending:
        path = pending.pop().resolve(strict=True)
        if str(path) in files:
            continue
        record(path)
        output = subprocess.check_output(["/usr/bin/otool", "-L", str(path)], timeout=10).decode()
        identity = subprocess.check_output(["/usr/bin/otool", "-D", str(path)], timeout=10).decode().splitlines()[1:]
        for line in output.splitlines()[1:]:
            item = line.strip().split(" (compatibility")[0]
            if item in identity:
                continue
            if item.startswith(("/usr/lib/", "/System/", "@")):
                system.add(item)
            elif item.startswith("/opt/homebrew/"):
                target = Path(item).resolve(strict=True)
                if target != path:
                    pending.append(target)
            else:
                raise ValueError("Unclassified runtime dependency")
    components = []
    def component(name, version, path=None, cpes=(), kind="application"):
        entry = {"bom-ref": "warm-runtime:" + name + "@" + version, "type": kind, "name": name, "version": version}
        if path:
            entry["hashes"] = [{"alg": "SHA-256", "content": files[str(path.resolve())]["sha256"]}]
        if cpes:
            entry["cpe"] = cpes[0]
            entry["properties"] = [{"name": "syft:cpe23", "value": item} for item in cpes[1:]]
        components.append(entry)
    os_version = subprocess.check_output(["/usr/bin/sw_vers", "-productVersion"], timeout=10).decode().strip()
    python_version = subprocess.check_output([str(programs["python"]), "--version"], timeout=10).decode().split()[1]
    jq_version = subprocess.check_output([str(programs["jq"]), "--version"], timeout=10).decode().strip().removeprefix("jq-")
    component("macOS", os_version, cpes=[f"cpe:2.3:o:apple:macos:{os_version}:*:*:*:*:*:*:*"], kind="operating-system")
    component("Python", python_version, programs["python"], [f"cpe:2.3:a:python:python:{python_version}:*:*:*:*:*:*:*"])
    component("jq", jq_version, programs["jq"], [f"cpe:2.3:a:{vendor}:jq:{jq_version}:*:*:*:*:*:*:*" for vendor in ("jqlang", "stedolan", "jq_project")])
    component("oniguruma", args.oniguruma_version, cpes=[f"cpe:2.3:a:oniguruma_project:oniguruma:{args.oniguruma_version}:*:*:*:*:*:*:*"], kind="library")
    component("Apple Bash", "3.2.57", programs["bash"])
    component("WARM Keychain signer", PRODUCT_VERSION, programs["signer"])
    component("WARM C2PA engine", PRODUCT_VERSION, programs["engine"])
    components[-1]["properties"] = [{"name": "warm:c2pa-rs-version", "value": SDK_VERSION}]
    if "clock" in programs:
        component("WARM assessment validation clock", PRODUCT_VERSION, programs["clock"], kind="library")
    for package, vendor, product in (("openssl@3", "openssl", "openssl"), ("xz", "tukaani", "xz"), ("zstd", "facebook", "zstandard")):
        matching = [Path(path) for path in files if "/Cellar/" + package + "/" in path]
        if matching:
            path = matching[0]
            version = path.parts[path.parts.index(package) + 1].split("_")[0]
            component(product, version, path, [f"cpe:2.3:a:{vendor}:{product}:{version}:*:*:*:*:*:*:*"], kind="library")
    sources = ROOT / "interop/c2pa"
    for path in [*sources.glob("*.py"), *sources.glob("*.jq"), sources / "keychain-signer.swift", sources / "validation-clock.c",
                 sources / "assessment-profile.json", sources / "c2pa-validator-trust-roles.patch", sources / "engine/Cargo.toml",
                 sources / "engine/Cargo.lock", *sources.glob("engine/src/*.rs"), *ROOT.glob("scripts/*c2pa*.sh")]:
        record(path.resolve())
    return {"recorded": dt.datetime.now(dt.timezone.utc).isoformat(), "components": components,
            "files": sorted(files.values(), key=lambda item: item["path"]), "system_dependencies": sorted(system),
            "notes": ["Python extensions and recursively linked Homebrew libraries observed with otool; host receipt records the exact Apple system build.",
                      "jq official build configuration uses builtin Oniguruma; its version must be independently read from the checksum-verified matching source archive. CPE vendor aliases are match candidates requiring finding review.",
                      "Local candidate inventory only; production certificates, trust lists and release configuration remain separate inputs."]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("engine", "signer", "jq", "python", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--clock", type=Path, help="Assessment-only validation clock library")
    parser.add_argument("--oniguruma-version", required=True)
    args = parser.parse_args()
    write_fresh(args.output, (json.dumps(inventory(args), indent=2) + "\n").encode())


if __name__ == "__main__":
    main()
