import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "check_rust_api", Path(__file__).with_name("check-rust-api.py")
)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

REPORT = """\
    Checking warm-rust v0.9.0 -> v{current} (no change; assume minor)

--- failure constructible_struct_adds_field: struct adds field ---

Failed in:
  field Recalled.aliases in /repo/types.rs:483
{more}
     Summary semver requires new major version: 1 major and 0 minor checks failed
"""
REMOVED = """
--- failure function_missing: pub fn removed or renamed ---

Failed in:
  function writerslogic_warm::chunk_document, previously in file /repo/documents.rs:12
"""
CHANGELOG = """\
## [Unreleased]

Upgrading from 0.9:

- `Recalled` has the new field `aliases`.

### Added

- `chunk_document` is mentioned, but not as something to upgrade.

## [0.9.0]
"""


class Verdict(unittest.TestCase):
    def verdict(self, more="", current="0.9.0", changelog=CHANGELOG):
        return check.verdict(REPORT.format(more=more, current=current), changelog)

    def test_a_break_passes_only_when_the_upgrade_note_names_it(self):
        self.assertIsNone(self.verdict())
        self.assertIn("chunk_document", self.verdict(more=REMOVED))
        self.assertIn("aliases", self.verdict(changelog="## [Unreleased]\n\n## [0.9.0]\n"))

    def test_a_bumped_version_has_to_be_large_enough(self):
        self.assertIn("too small", self.verdict(current="0.9.1"))

    def test_a_run_that_did_not_finish_fails(self):
        self.assertIn("did not finish", check.verdict("error: no such crate", CHANGELOG))


if __name__ == "__main__":
    unittest.main()
