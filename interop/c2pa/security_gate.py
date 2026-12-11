# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

"""Release-time vulnerability deadlines with immutable, cumulative detection ledgers."""

import argparse
import datetime as dt
import hashlib
import json
import os
import re
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from generator import Rejected, parse_json, read_file, require


def timestamp(value):
    require(isinstance(value, str), "Missing scan timestamp")
    try:
        result = dt.datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError as error:
        raise Rejected("Invalid scan timestamp") from error
    require(result.tzinfo is not None, "Scan timestamp must include a timezone")
    return result


def findings(report, now):
    require(isinstance(report, dict) and isinstance(report.get("matches"), list), "Invalid Grype report")
    descriptor = report.get("descriptor", {})
    require(descriptor.get("name") == "grype", "Report is not a Grype scan")
    age = now - timestamp(descriptor.get("timestamp"))
    require(dt.timedelta() <= age <= dt.timedelta(days=1), "Release requires a scan from the last 24 hours")
    database = descriptor.get("db", {})
    require(database.get("status", {}).get("valid") is True, "Scanner database is invalid")
    age = now - timestamp(database.get("status", {}).get("built"))
    require(dt.timedelta() <= age <= dt.timedelta(days=7), "Vulnerability database exceeds the seven-day release limit")
    require("nvd" in database.get("providers", {}), "Scanner database has no NVD provider")
    result = {}
    for match in report["matches"]:
        vulnerability, artifact = match.get("vulnerability", {}), match.get("artifact", {})
        identifier, name, version = vulnerability.get("id"), artifact.get("name"), artifact.get("version")
        require(all(isinstance(v, str) and 0 < len(v) <= 256 for v in (identifier, name, version)), "Invalid vulnerability/package identity")
        require(re.fullmatch(r"[A-Za-z0-9._+-]+", identifier), "Invalid vulnerability identifier")
        severity = vulnerability.get("severity")
        require(severity in ("Negligible", "Low", "Medium", "High", "Critical", "Unknown"), "Unknown scanner severity")
        scores = [entry.get("metrics", {}).get("baseScore") for entry in vulnerability.get("cvss", [])
                  if str(entry.get("version", "")).split(".")[0] in ("3", "4")]
        require(all(isinstance(v, (int, float)) and not isinstance(v, bool) and 0 <= v <= 10 for v in scores), "Invalid CVSS score")
        key = identifier + "|" + name + "|" + version
        high = severity in ("High", "Critical") or any(score >= 7 for score in scores)
        require(severity != "Unknown" or not identifier.startswith("CVE-"), "Unscored CVE requires classification before release")
        result[key] = {"id": identifier, "package": name, "version": version,
                       "severity": severity, "cvss3_or_later": scores,
                       "deadline_applies": high, "source": vulnerability.get("dataSource", "")}
    return result


def ledger_for(report, scan_bytes, sbom_bytes, previous, now):
    active = findings(report, now)
    records = {}
    for ledger in previous:
        require(isinstance(ledger, dict) and ledger.get("schema") == 1
                and isinstance(ledger.get("records"), dict), "Invalid previous detection ledger")
        for key, record in ledger["records"].items():
            require(isinstance(record, dict), "Invalid detection record")
            first = timestamp(record.get("first_detected"))
            require(first <= now, "Detection ledger contains a future observation")
            if key not in records or timestamp(records[key]["first_detected"]) > first:
                records[key] = dict(record)
    for key, value in active.items():
        first = records.get(key, {}).get("first_detected", now.isoformat())
        records[key] = dict(value, first_detected=first)
    return {"schema": 1, "security_owner": "David Condrey", "max_age_days": 90,
            "scan_sha256": hashlib.sha256(scan_bytes).hexdigest(),
            "sbom_sha256": hashlib.sha256(sbom_bytes).hexdigest(), "records": records}


def check(report, scan_bytes, sbom_bytes, ledger, previous, now):
    active = findings(report, now)
    require(ledger.get("schema") == 1 and ledger.get("max_age_days") == 90, "Invalid remediation policy")
    require(ledger.get("scan_sha256") == hashlib.sha256(scan_bytes).hexdigest(), "Ledger does not match this scan")
    require(ledger.get("sbom_sha256") == hashlib.sha256(sbom_bytes).hexdigest(), "Ledger does not match this SBOM")
    expected = ledger_for(report, scan_bytes, sbom_bytes, previous, now)
    require(isinstance(ledger.get("records"), dict), "Detection records are missing")
    for key, record in expected["records"].items():
        require(key in ledger["records"], "Detection history was removed")
        actual = timestamp(ledger["records"][key].get("first_detected"))
        require(actual <= timestamp(record["first_detected"]), "Detection clock was reset")
    overdue = []
    for key, finding in active.items():
        require(key in ledger["records"], "A current finding has not been recorded")
        first = timestamp(ledger["records"][key].get("first_detected"))
        require(first <= now, "Detection clock is in the future")
        if finding["deadline_applies"] and now - first >= dt.timedelta(days=90):
            overdue.append(key)
    require(not overdue, "Release blocked: Critical/High findings reached the 90-day detection deadline")
    return {"findings": len(active), "critical_or_high": sum(v["deadline_applies"] for v in active.values()),
            "overdue": 0, "gate": "passed", "scan_sha256": ledger["scan_sha256"], "sbom_sha256": ledger["sbom_sha256"]}


def write_fresh(path, data):
    path = Path(path)
    if path.exists():
        require(read_file(path, 16 * 1024 * 1024) == data, "Ledger output already exists with different contents")
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".hms-ledger-", delete=False) as stream:
        temporary = Path(stream.name)
        try:
            os.fchmod(stream.fileno(), 0o600)
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            os.link(temporary, path, follow_symlinks=False)
        finally:
            temporary.unlink()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scan", type=Path, required=True)
    parser.add_argument("--sbom", type=Path, required=True)
    parser.add_argument("--ledger", type=Path, required=True)
    parser.add_argument("--previous", type=Path, action="append", default=[])
    parser.add_argument("--record", action="store_true")
    args = parser.parse_args()
    try:
        now = dt.datetime.now(dt.timezone.utc)
        scan_bytes, sbom_bytes = read_file(args.scan, 16 * 1024 * 1024), read_file(args.sbom, 32 * 1024 * 1024)
        report = parse_json(scan_bytes)
        require(isinstance(parse_json(sbom_bytes), dict), "Invalid SBOM")
        previous = [parse_json(read_file(path, 16 * 1024 * 1024)) for path in args.previous]
        if args.record:
            ledger = ledger_for(report, scan_bytes, sbom_bytes, previous, now)
            write_fresh(args.ledger, (json.dumps(ledger, sort_keys=True, indent=2) + "\n").encode())
        else:
            ledger = parse_json(read_file(args.ledger, 16 * 1024 * 1024))
        print(json.dumps(check(report, scan_bytes, sbom_bytes, ledger, previous, now), sort_keys=True))
    except (Rejected, OSError) as error:
        print("Release security gate rejected: " + (str(error) if isinstance(error, Rejected) else type(error).__name__), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
