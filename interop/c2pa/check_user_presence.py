# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Interactive acceptance check using a disposable identity and the normal signer."""

import argparse
import datetime as dt
import hashlib
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import PRODUCT_VERSION, ROOT, Rejected, read_file, require
from security_gate import write_fresh
from test_keychain_signer import KeychainSigner


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_directory", type=Path, help="Existing directory for the approve and cancel receipts")
    args = parser.parse_args()
    fixture = KeychainSigner
    fixture.test_only = False
    try:
        fixture.setUpClass()
        command = [str(fixture.binary), "--config", str(fixture.config_path)]
        metadata = subprocess.run([*command, "--signer-info"], capture_output=True, timeout=20)
        require(metadata.returncode == 0, "Normal signer metadata failed")
        info = json.loads(metadata.stdout)
        require(info.get("hms_test_only") is False and info.get("hms_user_presence_required") is True,
                "Acceptance check requires the normal signer")
        signer_sha256 = hashlib.sha256(read_file(fixture.binary, 1024 * 1024)).hexdigest()
        source_sha256 = hashlib.sha256(read_file(ROOT / "interop/c2pa/keychain-signer.swift", 1024 * 1024)).hexdigest()
        for instruction, expected, name in (("APPROVE the first authentication prompt", True, "final-signer-approve.json"),
                                            ("CANCEL the second authentication prompt", False, "final-signer-cancel.json")):
            print(instruction + "; only the disposable test identity is used.", flush=True)
            result = subprocess.run(command, input=b"WARM ephemeral user-presence acceptance check", capture_output=True, timeout=60)
            signed = result.returncode == 0 and len(result.stdout) == 64
            require(signed == expected and (expected or not result.stdout), "Approve/deny behavior did not match the requested check")
            receipt = {"recorded": dt.datetime.now(dt.timezone.utc).isoformat(), "product_version": PRODUCT_VERSION,
                       "identity": "disposable test identity; not a production certificate", "test_only_binary": False,
                       "signer_sha256": signer_sha256, "source_sha256": source_sha256,
                       "results": [{"requested_approval": expected, "signature_released": signed, "exit": result.returncode}],
                       "acceptance": "passed"}
            output = args.output_directory / name
            write_fresh(output, (json.dumps(receipt, indent=2) + "\n").encode())
            print("Acceptance evidence saved to " + str(output), flush=True)
    except (Rejected, OSError, subprocess.TimeoutExpired) as error:
        print("User-presence acceptance failed: " + (str(error) if isinstance(error, Rejected) else type(error).__name__), file=sys.stderr)
        return 1
    finally:
        fixture.doClassCleanups()
    return 0


if __name__ == "__main__":
    sys.exit(main())
