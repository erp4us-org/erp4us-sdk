"""Capture scoped owner responses in disposable replicas and check both SDK readers."""

import argparse
from contextlib import chdir
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from uuid import UUID, uuid4

SDK = Path(__file__).resolve().parents[2]
OWNER_REVISION = "b39879fa43811dc67276e3491752617191713e6d"
PROCUREMENT_TEST = "query::line_lifecycle_tests::mongo_lifecycle_read_binds_exact_issuance_without_attesting_balance"
INVENTORY_TEST = "receipt::mongo::tests::checkpoint::mongo_checkpoint_attests_only_committed_exact_line_history"


def insert_before(path, anchor, code):
    source = path.read_text()
    if source.count(anchor) != 1:
        raise ValueError(f"Expected one capture anchor in {path.name}: {anchor}")
    path.write_text(source.replace(anchor, code + anchor))


def instrument_procurement(owner):
    test = owner / "services/procurement/src/query/line_lifecycle_tests.rs"
    insert_before(test, '    let observed = evidence', '''
    let directory = std::path::PathBuf::from(std::env::var_os("SDK_LINE_CAPTURE").unwrap());
    let capture = |name, body: &serde_json::Value| {
        std::fs::write(directory.join(name), serde_json::to_vec(body).unwrap()).unwrap();
    };
    capture("issued.json", &json!({"actor": ACTOR, "source": endplate, "body": evidence}));
''')
    insert_before(test, '    assert_eq!(response["lifecycle_status"]', '''
    capture("closed.json", &response);
''')
    insert_before(test, '    assert_eq!(batches.find_one', '''
    capture("expired.json", &response);
''')


def instrument_inventory(owner, issued):
    tests = owner / "services/inventory/src/receipt/mongo/tests.rs"
    checkpoint = tests.parent / "tests/checkpoint.rs"
    adapter = checkpoint.with_name("sdk_checkpoint_capture.rs")
    adapter.write_bytes(Path(__file__).with_name("purchase_line_checkpoint_adapter.rs").read_bytes())
    with checkpoint.open("a") as source:
        source.write('\n#[path = "sdk_checkpoint_capture.rs"]\nmod sdk_capture;\n')
    for anchor, code in (
        ("    let empty = read()", '    let capture = sdk_capture::Capture::start(store.clone()).await;\n'
                                  '    capture.read("empty").await;\n'),
        ("    let during = read()", '    capture.read("uncommitted").await;\n'),
        ("    let checkpoint = read()", '    capture.read("committed").await;\n'),
        ("    if drop_database", '    capture.shutdown().await;\n'),
    ):
        insert_before(checkpoint, anchor, code)

    # Bind the original transaction fixture to the IDs of the actual issued
    # line. Only test constants change; the owner routes and stores are intact.
    body = issued["body"]
    # Restrict replacement to the fixture declarations.
    declarations, functions = tests.read_text().split("\nfn command(", 1)
    fields = ("tenant_id", "organization_id", "actor", "order_id", "line_id", "plan_id",
              "purchase_order_id", "purchase_line_id")
    ids = {**body, "actor": issued["actor"]}
    for old, field in zip((1, 2, 3, 4, 5, 6, 9, 10), fields, strict=True):
        anchor = f"Uuid::from_u128({old})"
        if declarations.count(anchor) != 1:
            raise ValueError(f"Expected one Inventory fixture ID for {field}")
        declarations = declarations.replace(anchor, f"Uuid::from_u128(0x{UUID(ids[field]).hex})")
    tests.write_text(declarations + "\nfn command(" + functions)


def run_owner(package, test, uri_variable, database, env):
    from fixture_mongo import fixture_replica_set

    cargo = ["cargo", "test", "--locked", "-p", package, "--bin", package]
    ignored = subprocess.check_output(
        [*cargo, "--", "--ignored", "--list"], env=env, text=True, timeout=900,
    )
    if f"{test}: test" not in ignored.splitlines():
        raise RuntimeError(f"Missing exact owner test: {test}")
    with fixture_replica_set(database) as (uri, _, _):
        scoped_uri = urlsplit(uri)._replace(path=f"/{database}").geturl()
        subprocess.run(
            [*cargo, "--", "--ignored", "--exact", test],
            env={**env, uri_variable: scoped_uri}, check=True, timeout=120,
        )


def run(backend):
    with TemporaryDirectory(prefix="sdk-line-evidence-") as directory:
        scratch = Path(directory)
        owner = scratch / "owner"
        owner.mkdir()
        archive = scratch / "owner.tar"
        subprocess.run(["git", "-C", backend, "archive", "-o", archive, OWNER_REVISION],
                       check=True, timeout=60)
        with tarfile.open(archive) as source:
            source.extractall(owner, filter="data")
        archive.unlink()
        lock = (owner / "Cargo.lock").read_bytes()
        target = Path(os.environ.get("CARGO_TARGET_DIR", scratch / "target")).resolve()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target), SDK_LINE_CAPTURE=str(scratch))
        instrument_procurement(owner)
        sys.path.insert(0, str(owner / "tests/integration"))
        with chdir(owner):
            run_owner("procurement", PROCUREMENT_TEST, "PROCUREMENT_LIFECYCLE_TEST_MONGO_URI",
                      "sdk_procurement_lifecycle", env)
            issued = json.loads((scratch / "issued.json").read_bytes())
            instrument_inventory(owner, issued)
            run_owner("inventory", INVENTORY_TEST, "INVENTORY_RECEIPT_TEST_MONGO_URI",
                      f"inventory_receipt_test_{uuid4().hex}", env)
        if (owner / "Cargo.lock").read_bytes() != lock:
            raise RuntimeError("Pinned owner lock changed")
        subprocess.run(
            [sys.executable, "-B", SDK / "tests/contracts/purchase_line_evidence.py",
             backend, OWNER_REVISION, scratch], cwd=SDK, env=env, check=True, timeout=900,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"Local Backend Git repo with {OWNER_REVISION}")
    run(parser.parse_args().backend.resolve())
