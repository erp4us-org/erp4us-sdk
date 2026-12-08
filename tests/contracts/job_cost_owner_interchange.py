"""Replay the exact Backend #340 assembly and exercise an independent reader."""

import argparse
from copy import deepcopy
from dataclasses import asdict
from datetime import datetime
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from uuid import UUID

from pinned_owner import verified_blobs


HERE = Path(__file__).resolve().parent
BACKEND_REVISION = "7271b9d46e9e857fdbc84293a20a8932782f0750"
BACKEND_FILES = {
    "tests/contracts/cost_forecast/forecast.py":
        "1ba63dc6fe280e3c30ae618e6ca1bf48e29e41b4d20c63d5535cee41f12e6026",
    "tests/contracts/cost_forecast/owner_assembly.py":
        "326b418ad1659c8b89f2b70a7a483ed4adbbe22e7b6fe7b6d831278dcc75776d",
    "tests/contracts/cost_forecast/test_owner_assembly.py":
        "e8bf7b13950847767a8ad583298613a59063eca6bbc40e828a2727325ca02201",
}


def encode_source_value(value):
    if isinstance(value, datetime):
        return value.isoformat()
    if isinstance(value, UUID):
        return str(value)
    raise TypeError(f"Unexpected owner value: {type(value).__name__}")


def export_fixture():
    # This import runs only in the isolated child with the verified blobs.
    from test_owner_assembly import IssuedLineAssemblyTest

    case = IssuedLineAssemblyTest()
    case.setUp()
    first = case.assemble()
    if case.assemble() != first:
        raise AssertionError("Owner fixture replay changed the assembly")
    print(json.dumps({
        "fixture_version": 1,
        "backend_revision": BACKEND_REVISION,
        "assembly": asdict(first),
    }, default=encode_source_value))


def replay(backend, scratch):
    for path, data in verified_blobs(backend, BACKEND_REVISION, BACKEND_FILES).items():
        (scratch / Path(path).name).write_bytes(data)
    bootstrap = (
        "import sys; sys.path[:0] = sys.argv[1:]; "
        "from job_cost_owner_interchange import export_fixture; export_fixture()"
    )
    return subprocess.check_output(
        [sys.executable, "-IB", "-c", bootstrap, str(scratch), str(HERE)],
        cwd=scratch, timeout=10,
    )


def negative_cases(raw):
    yield "truncated-json", raw.rstrip()[:-1]
    for member in ("backend_revision", "tenant_id"):
        key = json.dumps(member).encode() + b":"
        changed = raw.replace(key, key + b' "substituted", ' + key, 1)
        if changed == raw:
            raise AssertionError(f"Missing duplicate probe target: {member}")
        yield f"duplicate-{member}", changed
    yield "oversized", raw + b" " * 4096

    fixture = json.loads(raw)
    cutoff = fixture["assembly"]["cutoff"]
    for path, value in (
        (("backend_revision",), "f" * 40),
        (("assembly", "issued_line_status"), "missing"),
        (("assembly", "cutoff"), [cutoff["as_of"], cutoff["known_at"]]),
        (("assembly", "cutoff", "as_of"), "2026-03-20T09:46:41+00:00"),
        (("assembly", "cutoff", "known_at"), "2026-03-20T09:46:42+00:00"),
        (("assembly", "issued_line", "issued_at"), "2026-03-20T09:46:39+00:00"),
        (("assembly", "issued_line", "pin", "tenant_id"), "00000000-0000-0000-0000-000000000011"),
        (("assembly", "issued_line", "pin", "organization_id"), "00000000-0000-0000-0000-000000000012"),
        (("assembly", "issued_line", "pin", "sales_line_id"), "00000000-0000-0000-0000-000000000016"),
        (("assembly", "issued_line", "pin", "purchase_line_id"), "00000000-0000-0000-0000-000000000019"),
        (("assembly", "issued_line", "pin", "terms_revision"), 3),
        (("assembly", "issued_line", "ordered_pieces"), 11),
        (("assembly", "issued_line", "currency"), "USD"),
        (("assembly", "issued_line", "gross_cents"), 36121),
        (("assembly", "issued_line", "gross_cents"), 36120.0),
        (("assembly", "actual_cents"), 0),
        (("assembly", "eac_cents"), 36120),
    ):
        changed = deepcopy(fixture)
        obj = changed
        for key in path[:-1]:
            obj = obj[key]
        obj[path[-1]] = value
        yield f"changed-{path[-1]}-{type(value).__name__}", json.dumps(changed).encode()

    changed = deepcopy(fixture)
    del changed["assembly"]["unresolved"]
    yield "missing-unresolved", json.dumps(changed).encode()
    for role in fixture["assembly"]["unresolved"]:
        changed = deepcopy(fixture)
        changed["assembly"]["unresolved"].remove(role)
        yield f"missing-{role}", json.dumps(changed).encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend-root", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="sdk-job-cost-owner-") as directory:
        scratch = Path(directory).resolve()
        raw = replay(args.backend_root, scratch)
        valid = scratch / "replay.json"
        valid.write_bytes(raw)
        rejected = []
        for name, payload in negative_cases(raw):
            path = scratch / f"{name}.json"
            path.write_bytes(payload)
            rejected.append(path)
        subprocess.run(
            ["cargo", "run", "--quiet", "--locked", "-p", "erp4us-messaging",
             "--example", "job_cost_owner_fixture", "--", valid, *rejected],
            cwd=HERE.parents[1], check=True, timeout=300,
        )
        print(f"Rust accepted the Backend #340 replay and rejected {len(rejected)} mutations")


if __name__ == "__main__":
    main()
