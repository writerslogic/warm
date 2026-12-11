# Copyright 2024-2026 WritersLogic Contributors
# SPDX-License-Identifier: Apache-2.0

import hashlib
import datetime as dt
import json
import os
import platform
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import generator

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(platform.system() == "Darwin" and shutil.which("swiftc"), "macOS Security framework is required")
class KeychainSigner(unittest.TestCase):
    test_only = True
    @classmethod
    def command(cls, arguments, data=None):
        try:
            result = subprocess.run(arguments, input=data, capture_output=True, timeout=60)
        except subprocess.TimeoutExpired as error:
            raise AssertionError("Ephemeral fixture operation timed out: " + Path(arguments[0]).name) from None
        if result.returncode:
            details = result.stderr.decode(errors="replace").replace(getattr(cls, "password", "unused"), "[redacted]")[:400]
            raise AssertionError("Ephemeral fixture operation failed: " + Path(arguments[0]).name + ": " + details)
        return result.stdout

    @classmethod
    def authorize_fixture_partition(cls, label):
        if (cls.keychain.parent != cls.base or cls.keychain.name != "fixture.keychain-db"
                or not cls.base.name.startswith("hms-c2pa-keychain-test-")
                or not label.startswith("HMS C2PA ephemeral ")):
            raise AssertionError("Partition authorization is restricted to the disposable fixture key")
        signed = subprocess.run(["/usr/bin/codesign", "--display", "--verbose=4", str(cls.binary)],
                                capture_output=True, timeout=10)
        hashes = re.findall(rb"(?m)^CDHash=([0-9a-fA-F]{40})\r?$", signed.stderr)
        if signed.returncode or len(hashes) != 1:
            raise AssertionError("Ephemeral fixture signer has no unique CodeDirectory hash")
        # The -T application ACL does not establish the separate code-signature partition ACL.
        cls.command(["/usr/bin/security", "set-key-partition-list", "-S",
                     "cdhash:" + hashes[0].decode("ascii").lower(), "-k", cls.password,
                     "-t", "private", "-s", "-l", label, str(cls.keychain)])

    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix="hms-c2pa-keychain-test-")
        cls.addClassCleanup(cls.temporary.cleanup)
        # security(1) reports search-list entries in canonical form (/private/var, not /var).
        cls.base = Path(os.path.realpath(cls.temporary.name))
        cls.base.chmod(0o700)
        cls.keychain = cls.base / "fixture.keychain-db"
        cls.addClassCleanup(cls.remove_keychain)
        cls.binary = cls.base / "signer"
        options = ["--test-only"] if cls.test_only else []
        cls.command(["bash", str(ROOT / "scripts/build-c2pa-keychain-signer.sh"), *options, str(cls.binary)])
        cls.password = secrets.token_hex(24)
        cls.command(["/usr/bin/security", "create-keychain", "-p", cls.password, str(cls.keychain)])
        cls.command(["/usr/bin/security", "unlock-keychain", "-p", cls.password, str(cls.keychain)])
        existing = shlex.split(cls.command(["/usr/bin/security", "list-keychains", "-d", "user"]).decode())
        cls.command(["/usr/bin/security", "list-keychains", "-d", "user", "-s", *existing, str(cls.keychain)])
        cls.label = "HMS C2PA ephemeral integration test"
        cls.command(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                     "-keyout", str(cls.base / "root.key"), "-out", str(cls.base / "root.pem"), "-days", "1",
                     "-subj", "/C=US/O=HMS ephemeral test organization/CN=HMS ephemeral test root", "-addext", "basicConstraints=critical,CA:TRUE",
                     "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-addext", "extendedKeyUsage=1.3.6.1.5.5.7.3.36"])
        cls.command(["openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                     "-keyout", str(cls.base / "leaf.key"), "-out", str(cls.base / "leaf.csr"),
                     "-subj", "/C=US/O=HMS ephemeral test organization/CN=HMS ephemeral claim signer"])
        extensions = cls.base / "extensions.cnf"
        extensions.write_text("basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=1.3.6.1.4.1.62558.2.1,1.3.6.1.5.5.7.3.36\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid,issuer\n")
        cls.command(["openssl", "x509", "-req", "-in", str(cls.base / "leaf.csr"), "-CA", str(cls.base / "root.pem"),
                     "-CAkey", str(cls.base / "root.key"), "-CAcreateserial", "-days", "1", "-extfile", str(extensions), "-out", str(cls.base / "leaf.pem")])
        cls.command(["openssl", "pkcs12", "-export", "-inkey", str(cls.base / "leaf.key"), "-in", str(cls.base / "leaf.pem"),
                     "-certfile", str(cls.base / "root.pem"), "-name", cls.label, "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1",
                     "-passout", "pass:" + cls.password, "-out", str(cls.base / "identity.p12")])
        for private in cls.base.glob("*.key"):
            private.chmod(0o600)
        (cls.base / "identity.p12").chmod(0o600)
        cls.command(["/usr/bin/security", "import", str(cls.base / "identity.p12"), "-k", str(cls.keychain),
                     "-P", cls.password, "-T", str(cls.binary), "-x"])
        cls.authorize_fixture_partition(cls.label)
        der = cls.command(["openssl", "x509", "-in", str(cls.base / "leaf.pem"), "-outform", "DER"])
        chain = cls.base / "chain.pem"
        chain.write_bytes((cls.base / "leaf.pem").read_bytes() + (cls.base / "root.pem").read_bytes())
        cls.config = {"certificate_sha256": hashlib.sha256(der).hexdigest(), "chain_path": str(chain),
                      "keychain_scope": "user-search-list", "key_label": cls.label, "tsa_url": None}
        cls.config_path = cls.base / "signer.json"
        cls.config_path.write_text(json.dumps(cls.config))

    @classmethod
    def remove_keychain(cls):
        if not getattr(cls, "keychain", None) or not cls.keychain.exists():
            return
        result = subprocess.run(["/usr/bin/security", "list-keychains", "-d", "user"], capture_output=True, timeout=10)
        if result.returncode == 0:
            paths = [p for p in shlex.split(result.stdout.decode()) if Path(os.path.realpath(p)) != cls.keychain]
            cls.command(["/usr/bin/security", "list-keychains", "-d", "user", "-s", *paths])
        cls.command(["/usr/bin/security", "delete-keychain", str(cls.keychain)])

    def signer(self, config=None, data=None, info=False):
        path = self.config_path
        if config is not None:
            path = self.base / "changed.json"
            path.write_text(json.dumps(config))
        arguments = [str(self.binary), "--config", str(path)]
        if info:
            arguments.append("--signer-info")
        return subprocess.run(arguments, input=data, capture_output=True, timeout=20)

    def test_metadata_and_actual_keychain_signature(self):
        info = self.signer(info=True)
        self.assertEqual(info.returncode, 0, info.stderr.decode())
        self.assertEqual(json.loads(info.stdout)["alg"], "es256")
        self.assertTrue(json.loads(info.stdout)["hms_test_only"])
        self.assertFalse(json.loads(info.stdout)["hms_user_presence_required"])
        signed = self.signer(data=b"authenticated claim bytes")
        self.assertEqual(signed.returncode, 0, signed.stderr.decode())
        self.assertEqual(len(signed.stdout), 64)
        integers = []
        for part in (signed.stdout[:32], signed.stdout[32:]):
            part = part.lstrip(b"\0") or b"\0"
            if part[0] & 0x80:
                part = b"\0" + part
            integers.append(b"\x02" + bytes([len(part)]) + part)
        body = b"".join(integers)
        signature = self.base / "signature.der"
        signature.write_bytes(b"\x30" + bytes([len(body)]) + body)
        public = self.base / "public.pem"
        public.write_bytes(self.command(["openssl", "x509", "-in", str(self.base / "leaf.pem"), "-pubkey", "-noout"]))
        self.command(["openssl", "dgst", "-sha256", "-verify", str(public), "-signature", str(signature)], data=b"authenticated claim bytes")

    def test_identity_label_and_input_boundaries(self):
        wrong = dict(self.config, certificate_sha256="0" * 64)
        self.assertNotEqual(self.signer(wrong, data=b"claim").returncode, 0)
        wrong = dict(self.config, key_label="HMS C2PA ephemeral wrong key")
        result = self.signer(wrong, data=b"claim")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"dedicated configured label", result.stderr)
        for length in (0, 1024 * 1024 - 1, 1024 * 1024, 1024 * 1024 + 1):
            result = self.signer(data=b"x" * length)
            with self.subTest(length=length):
                self.assertEqual(result.returncode == 0, 0 < length <= 1024 * 1024, result.stderr.decode())

    def test_unrelated_locked_keychain_does_not_block_selection(self):
        # A locked keychain elsewhere in the search list must not make securityd ask to unlock it.
        unrelated = self.base / "unrelated.keychain-db"
        password = secrets.token_hex(24)
        self.command(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                      "-keyout", str(self.base / "unrelated.key"), "-out", str(self.base / "unrelated.pem"), "-days", "1",
                      "-subj", "/C=US/O=HMS ephemeral test organization/CN=HMS ephemeral unrelated identity"])
        self.command(["openssl", "pkcs12", "-export", "-inkey", str(self.base / "unrelated.key"), "-in", str(self.base / "unrelated.pem"),
                      "-name", "HMS C2PA ephemeral unrelated", "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1",
                      "-passout", "pass:" + password, "-out", str(self.base / "unrelated.p12")])
        for name in ("unrelated.key", "unrelated.p12"):
            (self.base / name).chmod(0o600)
        self.command(["/usr/bin/security", "create-keychain", "-p", password, str(unrelated)])
        self.addCleanup(self.command, ["/usr/bin/security", "delete-keychain", str(unrelated)])
        self.command(["/usr/bin/security", "import", str(self.base / "unrelated.p12"), "-k", str(unrelated), "-P", password, "-x"])
        # Searches stop at the first match, so the locked keychain must precede the fixture to be reached.
        existing = shlex.split(self.command(["/usr/bin/security", "list-keychains", "-d", "user"]).decode())
        ordered = [p for p in existing if Path(os.path.realpath(p)) != self.keychain] + [str(unrelated), str(self.keychain)]
        self.command(["/usr/bin/security", "list-keychains", "-d", "user", "-s", *ordered])
        def forget():
            current = shlex.split(self.command(["/usr/bin/security", "list-keychains", "-d", "user"]).decode())
            self.command(["/usr/bin/security", "list-keychains", "-d", "user", "-s",
                          *[p for p in current if Path(os.path.realpath(p)) != unrelated]])
        self.addCleanup(forget)
        self.command(["/usr/bin/security", "lock-keychain", str(unrelated)])
        result = self.signer(data=b"claim selected beside a locked keychain")
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(len(result.stdout), 64)

    def test_ca_certificate_cannot_be_claim_signer(self):
        der = self.command(["openssl", "x509", "-in", str(self.base / "root.pem"), "-outform", "DER"])
        wrong = dict(self.config, chain_path=str(self.base / "root.pem"), certificate_sha256=hashlib.sha256(der).hexdigest())
        self.assertNotEqual(self.signer(wrong, data=b"claim").returncode, 0)

    def test_public_chain_cannot_export_private_material(self):
        mixed = self.base / "mixed.pem"
        mixed.write_bytes((self.base / "chain.pem").read_bytes() + (self.base / "leaf.key").read_bytes())
        result = self.signer(dict(self.config, chain_path=str(mixed)), info=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(b"PRIVATE KEY" in result.stdout, "Signer exported private material")

    def test_production_rejects_test_only_signer(self):
        stage = self.base / "production-rejection"
        stage.mkdir()
        pinned = {str(self.config_path): self.config_path.read_bytes(),
                  str(self.base / "chain.pem"): (self.base / "chain.pem").read_bytes()}
        entry = {"path": str(self.binary), "sha256": hashlib.sha256(self.binary.read_bytes()).hexdigest()}
        with self.assertRaises(generator.Rejected):
            generator.stage_signer([str(self.binary), "--config", str(self.config_path)], pinned, entry, stage, "assessment")

    def test_rotation_selects_a_new_nonextractable_identity(self):
        self.command(["openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                      "-keyout", str(self.base / "rotation.key"), "-out", str(self.base / "rotation.csr"),
                      "-subj", "/C=US/O=HMS ephemeral test organization/CN=HMS ephemeral replacement"])
        self.command(["openssl", "x509", "-req", "-in", str(self.base / "rotation.csr"), "-CA", str(self.base / "root.pem"),
                      "-CAkey", str(self.base / "root.key"), "-CAcreateserial", "-days", "1", "-extfile", str(self.base / "extensions.cnf"), "-out", str(self.base / "rotation.pem")])
        label = "HMS C2PA ephemeral replacement"
        self.command(["openssl", "pkcs12", "-export", "-inkey", str(self.base / "rotation.key"), "-in", str(self.base / "rotation.pem"),
                      "-certfile", str(self.base / "root.pem"), "-name", label, "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1",
                      "-passout", "pass:" + self.password, "-out", str(self.base / "rotation.p12")])
        for name in ("rotation.key", "rotation.p12"):
            (self.base / name).chmod(0o600)
        self.command(["/usr/bin/security", "import", str(self.base / "rotation.p12"), "-k", str(self.keychain),
                      "-P", self.password, "-T", str(self.binary), "-x"])
        self.authorize_fixture_partition(label)
        chain = self.base / "rotation-chain.pem"
        chain.write_bytes((self.base / "rotation.pem").read_bytes() + (self.base / "root.pem").read_bytes())
        der = self.command(["openssl", "x509", "-in", str(self.base / "rotation.pem"), "-outform", "DER"])
        config = dict(self.config, certificate_sha256=hashlib.sha256(der).hexdigest(), chain_path=str(chain), key_label=label)
        self.assertNotEqual(config["certificate_sha256"], self.config["certificate_sha256"])
        result = self.signer(config, data=b"replacement identity selected")
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(len(result.stdout), 64)
        self.assertNotEqual(self.signer(dict(config, certificate_sha256=self.config["certificate_sha256"]), data=b"claim").returncode, 0)
        self.assertEqual(self.signer(data=b"old configuration retained for controlled recovery").returncode, 0)

    @unittest.skipUnless(os.environ.get("WARM_C2PA_ENGINE") and shutil.which("jq"), "Built C2PA engine and jq are required")
    def test_keychain_callback_generates_a_bound_png(self):
        engine = os.environ["WARM_C2PA_ENGINE"]
        provenance = ROOT / "docs/reference/fixtures/w3c-sample.json"
        signer = str(self.binary) + " --config " + str(self.config_path)
        def sign(source, output, report):
            return subprocess.run(["bash", str(ROOT / "scripts/sign-c2pa-asset.sh"), "--development", "--engine", engine,
                                   "--report", str(report), str(source), str(output), str(provenance), signer],
                                  capture_output=True, timeout=120)
        output, report = self.base / "signed.png", self.base / "report.json"
        result = sign(ROOT / "assets/logo/warm-logo.png", output, report)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertTrue(output.is_file())
        self.assertEqual(report.stat().st_mode & 0o777, 0o600)
        manifest = json.loads(report.read_bytes())["manifests"][0]
        successes = [entry["code"] for entry in manifest["validationResults"]["success"]]
        self.assertIn("claimSignature.validated", successes)
        self.assertIn("assertion.dataHash.match", successes)
        self.assertEqual(manifest["claim.v2"]["claim_generator_info"]["name"], generator.PRODUCT_NAME)
        inherited, inherited_report = self.base / "signed-input.png", self.base / "signed-input.json"
        result = sign(output, inherited, inherited_report)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(len(json.loads(inherited_report.read_bytes())["manifests"]), 2)
        self.assertFalse(sign(output, output.with_name("again.png"), report).returncode == 0,
                         "An existing report path must not be overwritten")
        runtime = os.environ.get("WARM_C2PA_VALIDATION_RUNTIME")
        if not runtime:
            return
        empty = self.base / "empty.pem"
        empty.write_bytes(b"")
        current = dt.datetime.now(dt.timezone.utc).isoformat()
        cases = (("trusted", self.base / "root.pem", empty, current),
                 ("wrong-role", empty, self.base / "root.pem", current),
                 ("not-yet-valid", self.base / "root.pem", empty, "2000-01-01T00:00:00Z"),
                 ("expired", self.base / "root.pem", empty, "2099-01-01T00:00:00Z"))
        def codes(value):
            if isinstance(value, dict):
                return {value["code"]} if "code" in value else set().union(*(codes(x) for x in value.values()))
            if isinstance(value, list):
                return set().union(*(codes(x) for x in value))
            return set()
        for name, manifest_trust, tsa_trust, time in cases:
            checked = subprocess.run(["bash", str(ROOT / "scripts/validate-c2pa-asset.sh"), "--runtime", runtime,
                                      str(output), str(manifest_trust), str(tsa_trust), time], capture_output=True, timeout=60)
            self.assertEqual(checked.returncode, 0, checked.stderr.decode())
            observed = codes(json.loads(checked.stdout))
            with self.subTest(case=name):
                if name == "trusted":
                    self.assertIn("signingCredential.trusted", observed)
                    self.assertNotIn("signingCredential.untrusted", observed)
                    self.assertIn("claimSignature.validated", observed)
                elif name == "wrong-role":
                    self.assertIn("signingCredential.untrusted", observed)
                else:
                    self.assertTrue(observed & {"signingCredential.expired", "signingCredential.invalid"}, sorted(observed))

if __name__ == "__main__":
    unittest.main()
