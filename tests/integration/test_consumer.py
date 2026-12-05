"""Synthetic, offline checks for the pinned consumer rehearsal guards."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from consumer import lock_inventory, prepare_manifest, verify_resolution


OLD = "a" * 40
CANDIDATE = "b" * 40
URL = "https://github.com/erp4us-org/erp4us-sdk"
SDK_NAMES = ("erp4us-identity", "erp4us-messaging")
IDENTITY = f'erp4us-identity = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0" }}'
MESSAGING = f'erp4us-messaging = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0" }}'
MANIFEST = f"""[workspace]
members = ["services/sales", "services/inventory"]

[workspace.dependencies]
{IDENTITY}
{MESSAGING}

[patch.crates-io]
nkeys = {{ path = "third-party/nkeys-compat" }}

# Unrelated mention of the original pin: {OLD}
"""


def source(revision):
    return f"git+{URL}?rev={revision}#{revision}"


def lockfile(revision):
    entries = [
        f'[[package]]\nname = "{name}"\nversion = "0.1.0"\nsource = "{source(revision)}"\n'
        for name in SDK_NAMES
    ]
    return "version = 4\n\n" + "\n".join(entries) + """
[[package]]
name = "unrelated"
version = "1.0.0"
source = "registry+https://example.test/index"
checksum = "test-checksum"
dependencies = ["erp4us-identity"]
"""


def metadata():
    return {
        "workspace_members": ["sales", "inventory"],
        "packages": [
            {"id": name, "name": name, "version": "0.1.0", "source": source(CANDIDATE)}
            for name in SDK_NAMES
        ] + [{"id": name, "name": name} for name in ("sales", "inventory")],
        "resolve": {"nodes": [
            {"id": owner, "deps": [
                {"pkg": name, "dep_kinds": [{"kind": None, "target": None}]}
                for name in SDK_NAMES
            ]}
            for owner in ("sales", "inventory")
        ]},
    }


class ConsumerTest(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.manifest = Path(directory.name) / "Cargo.toml"
        self.lock = Path(directory.name) / "Cargo.lock"

    def test_only_two_workspace_revisions_change(self):
        original = MANIFEST.replace("\n", "\r\n").encode()
        self.manifest.write_bytes(original)
        self.assertEqual(prepare_manifest(self.manifest, CANDIDATE), dict.fromkeys(SDK_NAMES, OLD))
        expected = original.replace(f'rev = "{OLD}"'.encode(), f'rev = "{CANDIDATE}"'.encode())
        self.assertEqual(self.manifest.read_bytes(), expected)

    def test_rejects_unexpected_pin_without_writing(self):
        cases = {
            "missing": MANIFEST.replace(MESSAGING, ""),
            "foreign URL": MANIFEST.replace(URL, "https://example.test/sdk", 1),
            "floating branch": MANIFEST.replace(f'rev = "{OLD}"', 'branch = "main"', 1),
            "short pin": MANIFEST.replace(f'rev = "{OLD}"', 'rev = "abcdef"', 1),
            "local override": MANIFEST.replace(f'rev = "{OLD}"', 'path = "crates/erp4us-identity"', 1),
            "unexpected version": MANIFEST.replace('"0.1.0"', '"0.2.0"', 1),
            "ambiguous declaration": MANIFEST + f"\n[other]\n{IDENTITY}\n",
        }
        for case, manifest in cases.items():
            with self.subTest(case=case):
                self.manifest.write_text(manifest, encoding="utf-8")
                with self.assertRaises(SystemExit):
                    prepare_manifest(self.manifest, CANDIDATE)
                self.assertEqual(self.manifest.read_text(encoding="utf-8"), manifest)

    def test_rejects_non_immutable_candidate(self):
        self.manifest.write_text(MANIFEST, encoding="utf-8")
        for revision in ("main", CANDIDATE[:12], CANDIDATE.upper(), CANDIDATE + "\n"):
            with self.subTest(revision=revision), self.assertRaisesRegex(SystemExit, "full SDK Git SHA"):
                prepare_manifest(self.manifest, revision)
        self.assertEqual(self.manifest.read_text(encoding="utf-8"), MANIFEST)

    def test_lock_inventory_allows_only_sdk_source_update(self):
        self.lock.write_text(lockfile(OLD), encoding="utf-8")
        before = lock_inventory(self.lock, dict.fromkeys(SDK_NAMES, OLD))
        candidate_lock = lockfile(CANDIDATE)
        pins = dict.fromkeys(SDK_NAMES, CANDIDATE)
        self.lock.write_text(candidate_lock, encoding="utf-8")
        self.assertEqual(before, lock_inventory(self.lock, pins))
        changes = {
            "version": ('version = "1.0.0"', 'version = "2.0.0"'),
            "source": ("https://example.test/index", "https://example.test/other"),
            "checksum": ("test-checksum", "changed-checksum"),
            "dependencies": ('["erp4us-identity"]', "[]"),
        }
        for field, (old, new) in changes.items():
            with self.subTest(field=field):
                self.lock.write_text(candidate_lock.replace(old, new), encoding="utf-8")
                self.assertNotEqual(before, lock_inventory(self.lock, pins))

    def test_lock_rejects_stale_unexpected_or_duplicate_sdk_source(self):
        pins = dict.fromkeys(SDK_NAMES, CANDIDATE)
        candidate_lock = lockfile(CANDIDATE)
        first_package = candidate_lock.split("[[package]]")[1]
        cases = {
            "stale pin": lockfile(OLD),
            "foreign URL": candidate_lock.replace(URL, "https://example.test/sdk", 1),
            "duplicate SDK crate": candidate_lock + f"\n[[package]]{first_package}",
        }
        for case, lock in cases.items():
            with self.subTest(case=case):
                self.lock.write_text(lock, encoding="utf-8")
                with self.assertRaisesRegex(SystemExit, "exact SDK Git pin|exactly one"):
                    lock_inventory(self.lock, pins)

    def test_both_owners_resolve_both_sdk_crates(self):
        verify_resolution(metadata(), CANDIDATE)

    def test_metadata_rejects_wrong_resolved_commit(self):
        resolved = metadata()
        resolved["packages"][0]["source"] = f"git+{URL}?rev={CANDIDATE}#{OLD}"
        with self.assertRaisesRegex(SystemExit, "exact SDK Git revision"):
            verify_resolution(resolved, CANDIDATE)

    def test_metadata_rejects_non_runtime_owner_dependency(self):
        resolved = metadata()
        resolved["resolve"]["nodes"][1]["deps"][0]["dep_kinds"][0]["kind"] = "dev"
        with self.assertRaisesRegex(SystemExit, "inventory does not consume both"):
            verify_resolution(resolved, CANDIDATE)


if __name__ == "__main__":
    unittest.main()
