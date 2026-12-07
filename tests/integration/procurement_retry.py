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


OWNER_REVISION = "9ffac06ca50790e3a2464873dfccc564ce50099b"
SDK = Path(__file__).resolve().parents[2]
OWNER_TEST = "query::sdk_retry_adapter::pinned_supplier_confirmation_retry"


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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"Backend Git checkout containing {OWNER_REVISION}")
    run(parser.parse_args().backend.resolve())
