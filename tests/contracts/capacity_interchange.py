"""Reproduce the exact UI #108 projection and check it in Python and Rust."""

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

from pinned_owner import verified_blobs

ROOT = Path(__file__).resolve().parents[2]
BACKEND_REVISION = "e01778a103747bcaffecb071f732da994fb0a990"
UI_REVISION = "39b607472301c2fac8b882ea18ece41b9dae0f92"
BACKEND_FILES = {
    "tests/contracts/capacity/explanation.py":
        "b14fb5c83bd7a6e337355653f24ea43b918580bf3ea8ad332ead6ebd86698ac4",
    "tests/contracts/capacity/test_explanation.py":
        "adacc6ea9aa6514437460eea44d9831c8af0bfba098f147c4c88e38ce84061f8",
}
EXPORTER = "tests/fixtures/export-capacity.py"
PROJECTION = "tests/fixtures/capacity-v1.json"
UI_FILES = {
    EXPORTER: "e95fe403a02cf0384b1d3ffd79569b35ab0cddd0a59a9fdae31e163ebef13eb2",
    PROJECTION: "ead647172451cc743547610676b51a338eab8893649816946414cabcb51ef733",
}
TECH = "technician-T1"
CALENDAR = "calendar"
LOAD = "exclusive capacity"
SKILL = "qualification"


def utc(hour):
    return f"2030-01-15T{hour:02d}:00:00Z"


def interval(start, end):
    return {"start": utc(start), "end": utc(end)}


def revision(source, number=3):
    return {"source": source, "number": number}


def finding(role, name, requirement, state="verified", reason="verified for entire interval", job=None):
    return {
        "resource": {"role": role, "name": name},
        "requirement": requirement,
        "state": state,
        "reason": reason,
        "source": None if state == "unknown" else revision(f"{name}/{requirement}"),
        "assignments": [] if job is None else [{"job": job, "interval": interval(10, 12)}],
    }


def window(start, end, bench, state, *exceptions):
    rows = {(row["resource"]["role"], row["requirement"]): row for row in exceptions}
    requirements = [("person", TECH, kind) for kind in (CALENDAR, LOAD, SKILL)]
    if bench is not None:
        requirements.extend(("bench", bench, kind) for kind in (CALENDAR, LOAD))
    return {
        "interval": interval(start, end),
        "person": TECH,
        "bench": bench,
        "state": state,
        "findings": [rows.get((role, kind)) or finding(role, name, kind) for role, name, kind in requirements],
    }


def expected_fixture():
    # Expected observations, not a calendar, capacity or qualification calculation.
    busy_tech = finding("person", TECH, LOAD, "blocked", "committed assignment", "build-X")
    busy_bench = finding("bench", "bench-A", LOAD, "blocked", "committed assignment", "build-X")
    downtime = finding("bench", "bench-B", CALENDAR, "blocked", "downtime")
    missing_skill = finding("person", TECH, SKILL, "unknown", "missing evidence")
    project_conflict = finding("person", TECH, LOAD, "blocked", "committed assignment", "project-X")
    return {
        "fixture_version": 1,
        "backend_revision": BACKEND_REVISION,
        "scope": {"tenant": "synthetic-tenant", "organization": "synthetic-organization"},
        "as_of": utc(9),
        "build": {
            "job": "build-Y",
            "source": revision("operation-Y", 2),
            "skill": "acceptance-test",
            "requested": window(11, 13, "bench-A", "blocked", busy_tech, busy_bench),
            "bench_swap": window(11, 13, "bench-B", "blocked", busy_tech, downtime),
            "suggested": window(13, 15, "bench-B", "verified"),
        },
        "unknown": window(13, 15, "bench-B", "unknown", missing_skill),
        "service": {
            "job": "project-Y",
            "source": revision("service-visit", 1),
            "skill": "consulting",
            "requested": window(10, 12, None, "blocked", project_conflict),
            "suggested": window(12, 14, None, "verified"),
        },
    }


def unique_members(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("Duplicate JSON member")
        result[key] = value
    return result


def read_fixture(raw):
    actual = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_members)
    # Compare canonical encodings so Python's True == 1 and 3.0 == 3 cannot hide drift.
    expected = expected_fixture()
    if not isinstance(actual, dict) or actual.keys() != expected.keys():
        raise ValueError("Unexpected capacity fixture fields")
    for key, value in expected.items():
        if json.dumps(actual[key], sort_keys=True) != json.dumps(value, sort_keys=True):
            raise ValueError(f"Unexpected capacity fixture evidence: {key}")


def negative_cases(raw):
    yield "malformed JSON", b"{"
    yield "non-object JSON", b"[]"
    yield "duplicate member", b'{"fixture_version":1,' + raw.lstrip()[1:]
    for name, path, replacement in (
        ("wrong tenant", ("scope", "tenant"), "other-tenant"),
        ("wrong organization", ("scope", "organization"), "other-org"),
        ("positional scope array", ("scope",), ["synthetic-tenant", "synthetic-organization"]),
        ("wrong backend revision", ("backend_revision",), "f" * 40),
        ("wrong fixture version", ("fixture_version",), True),
        ("shifted cutoff", ("as_of",), utc(8)),
        ("reversed interval", ("build", "suggested", "interval", "end"), utc(12)),
        ("non-overlapping blocker", ("build", "requested", "findings", 1, "assignments", 0, "interval"),
         interval(9, 11)),
        ("wrong source revision", ("build", "bench_swap", "findings", 3, "source", "number"), 4),
        ("unknown with a source", ("unknown", "findings", 2, "source"), revision(f"{TECH}/{SKILL}")),
        ("unknown relabeled verified", ("unknown", "state"), "verified"),
        ("service bench", ("service", "suggested", "bench"), "bench-B"),
    ):
        changed = json.loads(raw)
        obj = changed
        for key in path[:-1]:
            obj = obj[key]
        obj[path[-1]] = replacement
        yield name, json.dumps(changed).encode()
    changed = json.loads(raw)
    rows = changed["build"]["requested"]["findings"]
    rows[2] = rows[0]  # Keep the row count, replacing a required qualification with a duplicate.
    yield "duplicate requirement", json.dumps(changed).encode()
    changed = json.loads(raw)
    del changed["service"]["suggested"]["bench"]
    yield "omitted explicit null", json.dumps(changed).encode()
    changed = json.loads(raw)
    changed["build"]["suggested"]["booked"] = True
    yield "invented booking", json.dumps(changed).encode()


def reproduce(backend, ui, directory):
    sources = verified_blobs(backend, BACKEND_REVISION, BACKEND_FILES)
    projection = verified_blobs(ui, UI_REVISION, UI_FILES)
    for path, data in (*sources.items(), (EXPORTER, projection[EXPORTER])):
        (directory / Path(path).name).write_bytes(data)
    subprocess.run(
        [sys.executable, "-IB", "-m", "unittest", "discover", "-s", str(directory), "-v"],
        check=True, timeout=15,
    )
    raw = subprocess.check_output(
        [sys.executable, "-IB", str(directory / Path(EXPORTER).name), str(directory)],
        timeout=15,
    )
    if raw != projection[PROJECTION]:
        raise ValueError("Pinned UI JSON differs from the projection of the pinned evaluator")
    return raw


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend-root", type=Path, required=True)
    parser.add_argument("--ui-root", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="sdk-capacity-") as directory:
        scratch = Path(directory)
        raw = reproduce(args.backend_root, args.ui_root, scratch)
        read_fixture(raw)
        paths = [scratch / "valid.json"]
        paths[0].write_bytes(raw)
        for name, invalid in negative_cases(raw):
            try:
                read_fixture(invalid)
            except ValueError:
                path = scratch / f"{name}.json"
                path.write_bytes(invalid)
                paths.append(path)
            else:
                raise AssertionError(f"Python accepted {name}")
        subprocess.run(
            ["cargo", "run", "--quiet", "--locked", "-p", "erp4us-messaging",
             "--example", "capacity_fixture", "--", *paths],
            cwd=ROOT, check=True, timeout=300,
        )
        print(f"Python and Rust accepted the pinned projection and rejected {len(paths) - 1} mutations")


if __name__ == "__main__":
    main()
