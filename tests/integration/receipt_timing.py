"""Rehearse Inventory's pinned opt-in receipt timing API in disposable replicas."""

import argparse
from contextlib import chdir
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from uuid import uuid4

from purchase_line_evidence import SDK, insert_before, run_owner

sys.path.insert(0, str(SDK / "tests/contracts"))
from inventory_receipt_timing import OWNER_REVISION, OPENAPI, OPENAPI_SHA256
from pinned_owner import verified_blobs

RECEIPT_TESTS = "services/inventory/src/receipt/mongo/tests"
PINNED = {
    OPENAPI: OPENAPI_SHA256,
    "Cargo.lock": "a4584664dc2c6c56b110f3e5f487c0d551b4bfff94e1f184b9bbedcb2251ba6b",
    f"{RECEIPT_TESTS}.rs": "31cfd68abd0fa986ad45a0003737c0ded941bf8b00306c9fe5e36c37228ca91b",
    f"{RECEIPT_TESTS}/checkpoint.rs": "c1aa8b02335a5986d130c6f136bd57d7668a6bcd1656f63448cd7cdf83c1edd4",
}


def instrument(owner):
    tests = owner / f"{RECEIPT_TESTS}.rs"
    checkpoint = owner / RECEIPT_TESTS / "checkpoint.rs"
    adapter = checkpoint.with_name("sdk_receipt_timing.rs")
    adapter.write_bytes(Path(__file__).with_name("receipt_timing_capture.rs").read_bytes())
    insert_before(tests, "mod checkpoint;\n", "mod sdk_receipt_timing;\n")
    # Keep the owner assertions and transport. Attach a name to just the calls
    # whose raw status, headers and body the independent readers will consume.
    insert_before(tests, "            let body = if bytes.is_empty() {", """
            let _ = sdk_receipt_timing::NAME.try_with(|name| {
                sdk_receipt_timing::save(name, parts.status, &parts.headers, &bytes);
            });
""")
    source = tests.read_text()
    start = source.index("async fn mongo_application_replays_before_contacting_the_owner()")
    end = source.index("\n#[tokio::test]", start)
    fixture = source[start:end]
    for name, anchor in (
        ('"original"', "let (status, _, body) = |call(\n        address,\n        Method::GET,\n        &intent_path,"),
        ('"normalized_retry"', "let (status, _, replayed) = |call("),
        ('if scope.tenant == SCOPE.tenant { "wrong_organization" } else { "wrong_tenant" }',
         "let (status, _, body) = |get_timing(scope).await;"),
        ('"wrong_line"', 'let foreign = timing_path.replace(&PURCHASE.line.to_string(), &PLAN.to_string());\n'
         "    let (status, _, body) =\n        |call("),
        ('"cutoff"', "let calls_before_second = calls.load(Ordering::Relaxed);\n"
         "    let (status, _, body) = |call("),
        ('"friday"', "let (status, _, before_post) = |get_timing("),
        ('"monday_post"', "let (status, _, posted) = |call("),
        ('"friday_monday"', "let (status, _, timing) = |get_timing("),
    ):
        before, after = anchor.split("|")
        if fixture.count(before + after) != 1:
            raise ValueError(f"Expected one owner capture point for {name}")
        pos = fixture.index(before + after) + len(before)
        close = fixture.index(".await;", pos)
        fixture = (fixture[:pos] + f"sdk_receipt_timing::NAME.scope({name}, "
                   + fixture[pos:close].rstrip() + ")" + fixture[close:])
    tests.write_text(source[:start] + fixture + source[end:])

    for anchor, code in (
        ("    let empty = read()", """
    let capture = sdk_receipt_timing::Capture::start(store.clone(), 12).await;
    capture.read("empty").await;
"""),
        ("    let during = read()", '    capture.read("uncommitted").await;\n'),
        ("    // Simulate an incomplete restore", """
    capture.read("legacy").await;
    capture.post_without_acceptance(lot.receipt_id).await;
    capture.read("omitted").await;
"""),
        ("    assert!(matches!(\n        read_timing().await,", """
    capture.read("incomplete_restore").await;
"""),
        ("    let mut acknowledged = None;", """
    let capture = sdk_receipt_timing::Capture::start(store.clone(), 51).await;
"""),
        ("        let timing = store", """
        capture.read(if expected == 50 { "at_limit" } else { "over_limit" }).await;
"""),
    ):
        insert_before(checkpoint, anchor, code)


def run(backend):
    pinned = verified_blobs(backend, OWNER_REVISION, PINNED)
    with TemporaryDirectory(prefix="sdk-receipt-timing-") as directory:
        scratch = Path(directory)
        owner = scratch / "owner"
        owner.mkdir()
        archive = scratch / "owner.tar"
        subprocess.run(["git", "-C", backend, "archive", "-o", archive, OWNER_REVISION],
                       check=True, timeout=60)
        with tarfile.open(archive) as source:
            source.extractall(owner, filter="data")
        for path, blob in pinned.items():
            if (owner / path).read_bytes() != blob:
                raise ValueError(f"Archived owner blob differs: {path}")
        instrument(owner)
        target = Path(os.environ.get("CARGO_TARGET_DIR", scratch / "target")).resolve()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target), SDK_TIMING_CAPTURE=str(scratch))
        sys.path.insert(0, str(owner / "tests/integration"))
        with chdir(owner):
            for test in (
                "mongo_application_replays_before_contacting_the_owner",
                "checkpoint::mongo_checkpoint_attests_only_committed_exact_line_history",
                "checkpoint::mongo_timing_reports_the_bound_without_returning_a_partial_history",
            ):
                run_owner("inventory", f"receipt::mongo::tests::{test}",
                          "INVENTORY_RECEIPT_TEST_MONGO_URI",
                          f"inventory_receipt_test_{uuid4().hex}", env)
        if (owner / "Cargo.lock").read_bytes() != pinned["Cargo.lock"]:
            raise RuntimeError("Pinned owner lock changed")
        subprocess.run(
            [sys.executable, "-B", SDK / "tests/contracts/inventory_receipt_timing.py",
             backend, scratch], cwd=SDK, env=env, check=True, timeout=900,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"Local Backend Git repo with {OWNER_REVISION}")
    run(parser.parse_args().backend.resolve())
