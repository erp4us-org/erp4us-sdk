"""Rehearse Procurement v2.2 using the locked Backend #338 Compose fixture."""

import argparse
from contextlib import chdir, contextmanager
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory

from purchase_line_evidence import SDK, insert_before

sys.path.insert(0, str(SDK / "tests/contracts"))
from joined_receipt_timing_reader import OWNER, verify
from pinned_owner import verified_blobs

INTEGRATION = "tests/integration"
PINNED = {
    "Cargo.lock": "a4584664dc2c6c56b110f3e5f487c0d551b4bfff94e1f184b9bbedcb2251ba6b",
    f"{INTEGRATION}/purchase_receipt_timing.py":
        "3505602168085f21af2d3bea202c00af076c123b01341de976fd452061377aeb",
    f"{INTEGRATION}/smoke.py":
        "774a268e4996ce5d0bcea741b2106a12bfb54110c5ef4cd7e54ba6dd2ac83d6a",
    f"{INTEGRATION}/novamotion_scenario.py":
        "8ca21419f4892cfccd78ea7e7238f3d32e79a9b0636d731764dfd174f876fd66",
}
COMPOSE = (
    "compose.yaml", "compose.delivery.yaml", "compose.manufacturing.yaml",
    "compose.sales.yaml", "compose.sales-events.yaml", "compose.inventory.yaml",
    "compose.procurement.yaml", "compose.procurement-approvals.yaml",
    f"{INTEGRATION}/compose.receiving-proof.yaml",
)


def instrument(directory):
    support = SDK / INTEGRATION / "joined_receipt_timing_capture.py"
    (directory / "sdk_timing_capture.py").write_bytes(support.read_bytes())
    insert_before(directory / "smoke.py", "        return response.status, response.headers",
                  "        if data is None and method in (None, 'GET'):\n"
                  "            from sdk_timing_capture import save\n"
                  "            save(path, response.status, response.headers, body)\n")
    fixture = directory / "purchase_receipt_timing.py"
    insert_before(fixture, "    order = seed_order", """
    from sdk_timing_capture import expand_spindle_fixture, verify_unavailable
    expand_spindle_fixture()
""")
    insert_before(fixture, '    print("Both owners', """
    verify_unavailable(READER, legacy_line, legacy_receipts, plan["id"], po,
                       lines["NM-SPINDLE"]["purchase_line_id"], legacy_id, prepare, confirm)
""")
    # Only the expected totals in the disposable owner test change to make room
    # for 51 genuine one-piece postings. The service sources stay untouched.
    scenario = directory / "novamotion_scenario.py"
    original = scenario.read_text()
    assert original.count('"1882.40"') == 1
    scenario.write_text(original.replace('"1882.40"', '"4142.40"'))


def archive_owner(backend, revision, scratch):
    owner = scratch / "owner"
    owner.mkdir()
    archive = scratch / "owner.tar"
    subprocess.run(["git", "-C", backend, "archive", "-o", archive, revision],
                   check=True, timeout=60)
    with tarfile.open(archive) as source:
        source.extractall(owner, filter="data")
    return owner


@contextmanager
def receiving_stack(owner, override, **settings):
    override.write_text(
        "services:\n  inventory:\n"
        "    image: ${COMPOSE_PROJECT_NAME}-inventory-receiving-proof\n"
        "    build:\n      args:\n        ERP4US_INVENTORY_RECEIVING_PROOF_BUILD: '1'\n"
        "    environment:\n      ERP4US_INVENTORY_RECEIVING_PROOF: ${SDK_TEST_RECEIVING_ENABLED:-1}\n"
        + "".join(f"  {service}:\n    image: ${{COMPOSE_PROJECT_NAME}}-inventory-receiving-proof\n"
                  for service in ("inventory-seed", "inventory-consumer-init",
                                  "inventory-worker", "inventory-plan-relay"))
    )
    env = dict(os.environ, COMPOSE_FILE=os.pathsep.join((*COMPOSE, str(override))),
               ERP4US_TEST_RECEIPT_TIMING="1",
               SDK_TEST_RECEIVING_ENABLED="1",
               ERP4US_PROCUREMENT_BUDGET_POLICY_FILE="./contracts/examples/procurement/budget-policy-v1.json",
               **settings)

    def command(*args, timeout=120, **overrides):
        subprocess.run(args, env={**env, **overrides}, check=True, timeout=timeout)

    with chdir(owner):
        command("sh", "scripts/init-dev.sh")
        command(sys.executable, "-B", f"{INTEGRATION}/identity_fixture.py")
        try:
            # The Inventory workers use the same locked build as the HTTP
            # owner; only the HTTP service enables the proof at runtime.
            command("docker", "compose", "build", "master-data", "manufacturing",
                    "sales", "delivery-init", "inventory", "procurement", timeout=1800)
            command("docker", "compose", "up", "--no-build", "-d", "master-data",
                    "manufacturing", "sales", "sales-relay", "inventory",
                    "inventory-worker", "inventory-plan-relay", "procurement",
                    "procurement-worker")
            for seed in ("manufacturing-seed", "master-data-seed", "inventory-seed"):
                command("docker", "compose", "run", "--rm", "-T", seed)
            yield command
        finally:
            command("docker", "compose", "down", "--volumes")


def run(backend):
    project = os.environ.get("COMPOSE_PROJECT_NAME", "")
    if not project or project in {"erp4us", "erp4us-preview"} or not __debug__:
        raise SystemExit("Set COMPOSE_PROJECT_NAME to your assigned disposable project")
    pinned = verified_blobs(backend, OWNER, PINNED)
    with TemporaryDirectory(prefix="sdk-joined-timing-") as directory:
        scratch = Path(directory)
        owner = archive_owner(backend, OWNER, scratch)
        for path, blob in pinned.items():
            assert (owner / path).read_bytes() == blob, path
        instrument(owner / INTEGRATION)
        with receiving_stack(owner, scratch / "sdk-compose.yaml",
                             ERP4US_PROCUREMENT_RECEIPT_TIMING_PROOF="1",
                             SDK_JOINED_CAPTURE=str(scratch)) as command:
            command(sys.executable, "-B", f"{INTEGRATION}/purchase_receipt_timing.py", timeout=300)
        assert (owner / "Cargo.lock").read_bytes() == pinned["Cargo.lock"]
        verify(backend, scratch)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"Local Backend Git repo with {OWNER}")
    run(parser.parse_args().backend.resolve())
