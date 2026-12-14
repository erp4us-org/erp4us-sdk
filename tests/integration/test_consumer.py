"""Synthetic, offline checks for the pinned consumer rehearsal guards."""

import copy
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from consumer import (
    lock_inventory, prepare_manifest, reconcile_coupled_sdk_pins, verify_fixtures, verify_resolution,
    verify_serde_json_lock_transition,
)


OLD = "a" * 40
CANDIDATE = "b" * 40
URL = "https://github.com/erp4us-org/erp4us-sdk"
SDK_NAMES = ("erp4us-identity", "erp4us-messaging")
EXPECTED_OWNERS = ("sales", "inventory", "procurement")
IDENTITY = f'erp4us-identity = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0" }}'
MESSAGING = f'erp4us-messaging = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0" }}'
MANIFEST = f"""[workspace]
members = ["services/sales", "services/inventory", "services/procurement"]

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
        "workspace_members": list(EXPECTED_OWNERS),
        "packages": [
            {"id": name, "name": name, "version": "0.1.0", "source": source(CANDIDATE)}
            for name in SDK_NAMES
        ] + [{"id": name, "name": name} for name in EXPECTED_OWNERS],
        "resolve": {"nodes": [
            {"id": owner, "deps": [
                {"pkg": name, "dep_kinds": [{"kind": None, "target": None}]}
                for name in SDK_NAMES
            ]}
            for owner in EXPECTED_OWNERS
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

    def test_coupled_rehearsals_update_only_changed_versions_and_exact_git_revisions(self):
        names = ["erp4us-service-runtime", "erp4us-procurement", *(f"erp4us-fixture-{i}" for i in range(8))]
        manifest = "\n".join(
            f'{name} = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0"'
            + (', features = ["mongo"] }' if name == "erp4us-service-runtime" else ' }')
            for name in names
        )
        lock = "\n".join(
            f'[[package]]\nname = "{name}"\nversion = "0.1.0"\nsource = "{source(OLD)}"\n'
            for name in names
        )
        versions = {"erp4us-service-runtime": "0.3.0", "erp4us-procurement": "0.2.0"}
        with patch("consumer.sdk_crate_version", side_effect=lambda _, _rev, crate: versions[crate]):
            candidate, candidate_lock = reconcile_coupled_sdk_pins(manifest, lock, OLD, CANDIDATE, self.manifest.parent)
            expected_manifest, expected_lock = manifest, lock
            for name, version in versions.items():
                expected_manifest = expected_manifest.replace(
                    f'{name} = {{ git = "{URL}", rev = "{OLD}", version = "0.1.0"',
                    f'{name} = {{ git = "{URL}", rev = "{OLD}", version = "{version}"',
                )
                expected_lock = expected_lock.replace(f'name = "{name}"\nversion = "0.1.0"',
                                                      f'name = "{name}"\nversion = "{version}"')
            self.assertEqual(candidate, expected_manifest.replace(OLD, CANDIDATE))
            self.assertEqual(candidate_lock, expected_lock.replace(OLD, CANDIDATE))
            bad_lock = lock.replace('name = "erp4us-procurement"\nversion = "0.1.0"',
                                    'name = "erp4us-procurement"\nversion = "0.2.0"')
            with self.assertRaisesRegex(SystemExit, "reviewed erp4us-procurement"):
                reconcile_coupled_sdk_pins(manifest, bad_lock, OLD, CANDIDATE, self.manifest.parent)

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

    def test_lock_inventory_preserves_sdk_dependency_edges(self):
        self.lock.write_text(lockfile(OLD), encoding="utf-8")
        before = lock_inventory(self.lock, dict.fromkeys(SDK_NAMES, OLD))
        changed = lockfile(CANDIDATE).replace(
            f'source = "{source(CANDIDATE)}"\n',
            f'source = "{source(CANDIDATE)}"\ndependencies = ["unrelated"]\n', 1,
        )
        self.lock.write_text(changed, encoding="utf-8")
        self.assertNotEqual(before, lock_inventory(self.lock, dict.fromkeys(SDK_NAMES, CANDIDATE)))

    def test_all_owners_resolve_both_sdk_crates(self):
        verify_resolution(metadata(), CANDIDATE)

    def test_metadata_rejects_wrong_resolved_commit(self):
        resolved = metadata()
        resolved["packages"][0]["source"] = f"git+{URL}?rev={CANDIDATE}#{OLD}"
        with self.assertRaisesRegex(SystemExit, "exact SDK Git revision"):
            verify_resolution(resolved, CANDIDATE)

    def test_metadata_rejects_non_runtime_owner_dependency(self):
        resolved = metadata()
        procurement = resolved["resolve"]["nodes"][2]
        procurement["deps"][0]["dep_kinds"][0]["kind"] = "dev"
        with self.assertRaisesRegex(SystemExit, "procurement does not consume the expected pinned SDK crates"):
            verify_resolution(resolved, CANDIDATE)


class SerdeJsonTransitionTest(unittest.TestCase):
    def setUp(self):
        registry = "registry+https://github.com/rust-lang/crates.io-index"
        self.before = {"version": 4, "package": [
            {"name": "serde_json", "version": "1.0.150", "source": registry,
             "checksum": "e8014e44b4736ed0538adeecded0fce2a272f22dc9578a7eb6b2d9993c74cfb9",
             "dependencies": ["indexmap", "itoa"]},
            {"name": "unrelated", "version": "1.0.0"},
        ]}
        self.after = {"version": 4, "package": [
            {"name": "foldhash", "version": "0.2.0", "source": registry,
             "checksum": "77ce24cb58228fbb8aa041425bb1050850ac19177686ea6e0f41a70416f56fdb"},
            {"name": "serde_json", "version": "1.0.157", "source": registry,
             "checksum": "debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc",
             "dependencies": ["foldhash", "indexmap", "itoa"]},
            {"name": "unrelated", "version": "1.0.0"},
        ]}

    def test_accepts_the_exact_serde_json_lock_delta(self):
        verify_serde_json_lock_transition(self.before, self.after)

    def test_rejects_unexpected_lock_drift(self):
        for index, field, value in (
            (0, "checksum", "wrong"),
            (1, "version", "1.0.158"),
            (1, "dependencies", ["indexmap", "itoa"]),
            (2, "version", "2.0.0"),
        ):
            with self.subTest(package=index, field=field):
                changed = copy.deepcopy(self.after)
                changed["package"][index][field] = value
                with self.assertRaisesRegex(SystemExit, "foldhash dependency|lock drift"):
                    verify_serde_json_lock_transition(copy.deepcopy(self.before), changed)


class FixtureDriftTest(unittest.TestCase):
    FIXTURES = {
        "contracts/schemas/nats-envelope-v1.json": b'{"title": "Synthetic envelope"}\n',
        "contracts/schemas/nats-article-registered-v1.json": b'{"title": "Synthetic Article"}\n',
        "contracts/examples/nats/article-registered-v1.json": b'{"sku": "SYNTHETIC"}\n',
    }

    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.backend = root / "backend"
        self.backend.mkdir()
        self.sdk = root / "sdk"
        self.git("init", "--quiet", "--template=")
        for path, data in self.FIXTURES.items():
            for checkout in (self.backend, self.sdk):
                fixture = checkout / path
                fixture.parent.mkdir(parents=True, exist_ok=True)
                fixture.write_bytes(data)
        self.pin = self.commit_fixtures()

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Fixture Test", "-c", "user.email=fixture@example.test",
             "-c", "commit.gpgsign=false", *args],
            cwd=self.backend, text=True,
        ).strip()

    def commit_fixtures(self):
        self.git("add", "contracts")
        self.git("commit", "--quiet", "-m", "Synthetic fixtures")
        return self.git("rev-parse", "HEAD")

    def test_compares_local_commit_even_when_backend_head_and_worktree_differ(self):
        path, data = next(iter(self.FIXTURES.items()))
        fixture = self.backend / path
        fixture.write_bytes(data + b"\n")
        other_pin = self.commit_fixtures()
        fixture.write_bytes(data)
        verify_fixtures(self.backend, self.pin, self.sdk)
        with self.assertRaisesRegex(SystemExit, f"byte drift.*{other_pin}"):
            verify_fixtures(self.backend, other_pin, self.sdk)
        self.assertEqual(self.git("rev-parse", "HEAD"), other_pin)
        self.assertEqual(fixture.read_bytes(), data)

    def test_rejects_formatting_only_sdk_drift_for_each_fixture(self):
        for path, data in self.FIXTURES.items():
            with self.subTest(path=path):
                fixture = self.sdk / path
                changed = data.replace(b"\n", b"\r\n")
                fixture.write_bytes(changed)
                with self.assertRaisesRegex(SystemExit, f"byte drift in {path}"):
                    verify_fixtures(self.backend, self.pin, self.sdk)
                self.assertEqual(fixture.read_bytes(), changed)
                fixture.write_bytes(data)

    def test_rejects_floating_short_and_unavailable_pins_offline(self):
        for pin in ("HEAD", self.pin[:12]):
            with self.subTest(pin=pin), self.assertRaisesRegex(SystemExit, "full backend Git SHA"):
                verify_fixtures(self.backend, pin, self.sdk)
        for pin in ("0" * 40, self.git("rev-parse", "HEAD^{tree}")):
            with self.subTest(pin=pin), self.assertRaisesRegex(SystemExit, "no fetch was attempted"):
                verify_fixtures(self.backend, pin, self.sdk)

    def test_does_not_lazy_fetch_an_available_promised_blob(self):
        partial = self.backend.parent / "partial"
        self.git("config", "uploadpack.allowFilter", "true")
        self.git("clone", "--quiet", "--no-checkout", "--filter=blob:none",
                 self.backend.as_uri(), str(partial))
        path, data = next(iter(self.FIXTURES.items()))
        with self.assertRaisesRegex(SystemExit, f"missing blob {path}"):
            verify_fixtures(partial, self.pin, self.sdk)
        # A regular Git read can retrieve the same blob from the local file remote.
        self.assertEqual(self.git("-C", str(partial), "cat-file", "blob", f"{self.pin}:{path}"),
                         data.decode().strip())

    def test_rejects_fixture_missing_from_either_side(self):
        path, data = next(iter(self.FIXTURES.items()))
        fixture = self.sdk / path
        fixture.unlink()
        with self.assertRaisesRegex(SystemExit, f"cannot read SDK fixture {path}"):
            verify_fixtures(self.backend, self.pin, self.sdk)
        fixture.write_bytes(data)
        (self.backend / path).unlink()
        missing_pin = self.commit_fixtures()
        with self.assertRaisesRegex(SystemExit, f"missing blob {path}"):
            verify_fixtures(self.backend, missing_pin, self.sdk)


if __name__ == "__main__":
    unittest.main()
