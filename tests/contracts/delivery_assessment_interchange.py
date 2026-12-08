"""Verify the bounded Backend #342 delivery projection with Python and Rust."""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from pinned_owner import verified_blobs

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REVISION = "a186462c22efda771afada6111d5eadf9ca1d950"
OWNER_FILES = {
    "tests/integration/purchase_delivery_assessment.py":
        "06b6b914603ecaea080e8f2e842bac939f9576b22d695aca48c0641a7673875a",
    "tests/integration/test_purchase_delivery_assessment.py":
        "82b904fba3ef1f87950856f7dc847eef0f44c506734528dba92a0ad931b45d4a",
}
MAX_BYTES = 64 * 1024


def unique_members(pairs):
    members = {}
    for key, value in pairs:
        if key in members:
            raise ValueError("Duplicate JSON member")
        members[key] = value
    return members


def read_fixture(raw, expected):
    if len(raw) > MAX_BYTES:
        raise ValueError("Oversized assessment fixture")
    try:
        actual = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_members)
    except RecursionError as error:
        raise ValueError("Excessive JSON nesting") from error
    # Compare JSON encodings so True, 1 and 1.0 remain different values.
    if not isinstance(actual, dict) or actual.keys() != expected.keys():
        raise ValueError("Unexpected assessment fixture members")
    for key, value in expected.items():
        if json.dumps(actual[key], sort_keys=True) != json.dumps(value, sort_keys=True):
            raise ValueError(f"Unexpected assessment fixture evidence: {key}")


def negative_cases(raw):
    yield "invalid-json", b"{"
    yield "non-object", b"[]"
    yield "oversized", raw + b" " * MAX_BYTES
    yield "duplicate-case", raw.replace(b'"full":', b'"full":{}, "full":', 1)
    yield "duplicate-member", raw.replace(b'"revision":', b'"revision":null, "revision":', 1)
    for name, path, value in (
        ("wrong-format", ("fixture_version",), True),
        ("wrong-owner-revision", ("backend_revision",), "f" * 40),
        ("wrong-tenant", ("cases", "full", "scope", "tenant_id"), "foreign"),
        ("wrong-checkpoint-org", ("cases", "full", "receipt", "scope", "organization_id"), "foreign"),
        ("wrong-checkpoint-line", ("cases", "full", "receipt", "line", "purchase_line_id"), "foreign"),
        ("changed-promise-revision", ("cases", "full", "commitments", "latest", "revision"), 3),
        ("wrong-checkpoint-sequence", ("cases", "full", "receipt", "through_sequence"), 1),
        ("changed-cutoff", ("cases", "full", "cutoff"), "2026-03-24T11:00:01Z"),
        ("wrong-denominator", ("cases", "partial_not_due", "on_time", "denominator_ea"), 6),
        ("float-denominator", ("cases", "full", "on_time", "denominator_ea"), 10.0),
        ("legacy-guessed-zero", ("cases", "legacy_lot", "late"), 0),
        ("invented-open-balance", ("cases", "partial_at_deadline", "open_ea"), 4),
        ("invented-lifecycle", ("cases", "unsupported_closure", "closure"), "cancelled"),
    ):
        changed = json.loads(raw)
        obj = changed
        for key in path[:-1]:
            obj = obj[key]
        obj[path[-1]] = value
        yield name, json.dumps(changed).encode()
    changed = json.loads(raw)
    lots = changed["cases"]["full"]["receipt"]["lots"]
    lots[1]["receipt_id"] = lots[0]["receipt_id"]
    yield "duplicate-receipt", json.dumps(changed).encode()
    del changed["cases"]["joined_null"]["posted"]
    yield "omitted-explicit-null", json.dumps(changed).encode()


def reproduce(backend, scratch):
    sources = verified_blobs(backend, REVISION, OWNER_FILES)
    for path, data in sources.items():
        (scratch / Path(path).name).write_bytes(data)
    exporter = scratch / "export_delivery_assessment.py"
    exporter.write_bytes((HERE / exporter.name).read_bytes())
    subprocess.run(
        [sys.executable, "-IB", "-m", "unittest", "discover", "-s", str(scratch), "-v"],
        cwd=scratch, check=True, timeout=15,
    )
    # -I drops the script directory; explicitly allow only the reviewed copies.
    bootstrap = "import runpy, sys; sys.path.insert(0, sys.argv.pop(1)); "
    raw_cases = subprocess.check_output(
        [sys.executable, "-IB", "-c", bootstrap + "runpy.run_path(sys.argv[1], run_name='__main__')",
         str(scratch), str(exporter)],
        cwd=scratch, timeout=15,
    )
    return json.dumps({
        "fixture_version": 1,
        "backend_revision": REVISION,
        "cases": json.loads(raw_cases),
    }).encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend-root", type=Path, required=True)
    args = parser.parse_args()
    expected = json.loads((HERE / "fixtures/delivery-assessment.json").read_bytes(),
                          object_pairs_hook=unique_members)
    with tempfile.TemporaryDirectory(prefix="sdk-delivery-assessment-") as directory:
        scratch = Path(directory)
        raw = reproduce(args.backend_root, scratch.resolve())
        read_fixture(raw, expected)
        valid = scratch / "valid.json"
        valid.write_bytes(raw)
        rejected = []
        for name, payload in negative_cases(raw):
            try:
                read_fixture(payload, expected)
            except ValueError:
                path = scratch / f"{name}.json"
                path.write_bytes(payload)
                rejected.append(path)
            else:
                raise AssertionError(f"Python accepted {name}")
        subprocess.run(
            ["cargo", "run", "--quiet", "--locked", "-p", "erp4us-messaging",
             "--example", "delivery_assessment_fixture", "--", valid, *rejected],
            cwd=ROOT, check=True, timeout=300,
        )
        print(f"Python and Rust accepted {len(expected['cases'])} owner scenarios "
              f"and rejected {len(rejected)} mutations")


if __name__ == "__main__":
    main()
