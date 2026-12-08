"""Run the standalone client fixture against the exact reviewed Procurement owner."""

import argparse
from contextlib import chdir
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit


OWNER_REVISION = "66cff3b72df118dedb616662b14f30a237db1ac6"
LEGACY_REVISION = "9ffac06ca50790e3a2464873dfccc564ce50099b"
SDK = Path(__file__).resolve().parents[2]
OWNER_TEST = "query::sdk_retry_adapter::pinned_supplier_confirmation_retry"


def instrument_issuance_seed(owner):
    # Change only the owner's test seed. Use two revisions of the same SKU,
    # with a buyer request on A only, before the existing approval/issuance.
    path = owner / "services/procurement/src/purchase_batch.rs"
    source = path.read_text()
    for anchor, replacement in (
        (
            "let draft = Draft::new(&read(&serde_json::from_str(FIXTURE).unwrap()).unwrap());",
            '''let mut fixture: Value = serde_json::from_str(FIXTURE).unwrap();
        fixture["payload"]["buyRows"][0]["revision"] = json!("A");
        fixture["payload"]["buyRows"][1]["sku"] = json!("NM-ENDPLATE");
        fixture["payload"]["buyRows"][1]["revision"] = json!("B");
        let draft = Draft::new(&read(&fixture).unwrap());''',
        ),
        (
            '''                json!({
                    "sku": sku, "revision": revision, "unit_price": price,
                    "supplier_id": suppliers[usize::from(split && index % 2 == 1)].id,
                })''',
            '''                let mut choice = json!({
                    "sku": sku, "revision": revision, "unit_price": price,
                    "supplier_id": suppliers[usize::from(split && index % 2 == 1)].id,
                });
                if (sku, revision) == ("NM-ENDPLATE", Some("A")) {
                    choice["requested_delivery_date"] = json!("2027-03-14");
                }
                choice''',
        ),
    ):
        if source.count(anchor) != 1:
            raise RuntimeError(f"Expected one test seed anchor in {path.name}: {anchor}")
        source = source.replace(anchor, replacement)
    path.write_text(source)


def run(backend):
    with TemporaryDirectory(prefix="erp4us-sdk-procurement-") as directory:
        scratch = Path(directory)
        archive = scratch / "owner.tar"
        owner = scratch / "owner"
        owner.mkdir()
        subprocess.run(["git", "archive", "--format=tar", "-o", str(archive), OWNER_REVISION],
                       cwd=backend, check=True, timeout=30)
        with tarfile.open(archive) as source:
            source.extractall(owner, filter="data")
        archive.unlink()
        lock = (owner / "Cargo.lock").read_bytes()
        legacy_schema = scratch / "legacy-procurement-v1.yaml"
        with legacy_schema.open("wb") as output:
            subprocess.run(
                ["git", "show", f"{LEGACY_REVISION}:contracts/openapi/procurement-v1.yaml"],
                cwd=backend, stdout=output, check=True, timeout=30,
            )
        instrument_issuance_seed(owner)

        query = owner / "services/procurement/src/query.rs"
        with query.open("a") as source:
            source.write('\n#[cfg(test)]\n#[path = "query/sdk_retry_adapter.rs"]\nmod sdk_retry_adapter;\n')
        (query.parent / "query/sdk_retry_adapter.rs").write_bytes(
            Path(__file__).with_name("procurement_retry_adapter.rs").read_bytes(),
        )

        target = Path(os.environ.get("CARGO_TARGET_DIR", scratch / "target")).resolve()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target),
                   ERP4US_TEST_IDENTITY_DIR=str(scratch / "identity"),
                   SDK_RETRY_PYTHON=sys.executable,
                   SDK_RETRY_CLIENT=str(SDK / "tests/contracts/supplier_confirmation_client.py"),
                   SDK_RETRY_LEGACY_OPENAPI=str(legacy_schema),
                   SDK_RETRY_CODEC=str(target / "debug/examples/supplier_confirmation_codec"))
        subprocess.run(["cargo", "build", "--locked", "-p", "erp4us-messaging",
                        "--example", "supplier_confirmation_codec"], cwd=SDK, env=env, check=True)
        cargo = ["cargo", "test", "--locked", "-p", "procurement", "--bin", "procurement"]
        ignored = subprocess.check_output(
            [*cargo, "--", "--ignored", "--list"], cwd=owner, env=env, text=True,
        )
        if f"{OWNER_TEST}: test" not in ignored.splitlines():
            raise RuntimeError(f"missing owner proof: {OWNER_TEST}")

        sys.path.insert(0, str(owner / "tests/integration"))
        from fixture_mongo import fixture_replica_set

        with chdir(owner):
            subprocess.run([sys.executable, "-B", "tests/integration/identity_fixture.py"],
                           env=env, check=True, timeout=15)
            database = "sdk_procurement_retry"
            with fixture_replica_set(database) as (uri, _, _):
                env["SDK_RETRY_MONGO_URI"] = urlsplit(uri)._replace(path=f"/{database}").geturl()
                subprocess.run([*cargo, "--", "--ignored", "--exact", OWNER_TEST, "--nocapture"],
                               env=env, check=True, timeout=120)
        if (owner / "Cargo.lock").read_bytes() != lock:
            raise RuntimeError("Pinned owner lock changed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "backend", type=Path,
        help=f"Backend Git checkout containing {OWNER_REVISION} and {LEGACY_REVISION}",
    )
    run(parser.parse_args().backend.resolve())
