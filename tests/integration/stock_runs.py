"""Rehearse an exact Git-pinned SDK through standalone whole-EA stock runs."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir
from hashlib import sha256
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4

from jsonschema import Draft202012Validator
import yaml

from consumer import backend_blob, command, require
from locked_http_consumer import SDK, build_http_consumer
from warehouse_workflow import replica_set

OWNER = "96a72d3513296801d413fc08d0e83414b1d00db9"
OWNER_LOCK = "a0ca6514c72f6f607e5d07e872620a221da85d318edc8a62d7e1b4e5275f383b"
OPENAPI = {
    "manufacturing": "3e023323df068b95dd148772ef81c462dd35d3b4b830a0de1f0459e69bb65704",
    "inventory": "fe97c774dc26f6d01162eaca7619e277d2a1957b0b582d7781600a728061e6c1",
}


def contracts(owner):
    validators = {}
    for service, digest in OPENAPI.items():
        blob = backend_blob(owner, OWNER, f"contracts/openapi/{service}-v1.yaml")
        require(sha256(blob).hexdigest() == digest, f"Pinned {service} OpenAPI differs")
        spec = yaml.safe_load(blob)
        resource, read, write, response = {
            "manufacturing": ("completion", "getStockRunCompletion", "recordStockRunCompletion", "StockRunCompletion"),
            "inventory": ("posting", "getStockRunPosting", "postStockRun", "StockRunPosting"),
        }[service]
        route = spec["paths"][f"/v1/{service}/stock-runs/{{run_id}}/{resource}"]
        require(route["get"]["operationId"] == read and route["post"]["operationId"] == write,
                f"Unexpected {service} operations")
        schema = spec["components"]["responses"][response]["content"]["application/json"]["schema"]
        validators[resource] = Draft202012Validator(
            {**schema, "components": spec["components"]},
            format_checker=Draft202012Validator.FORMAT_CHECKER,
        )
        if service == "manufacturing":
            schema = route["post"]["requestBody"]["content"]["application/json"]["schema"]
            validators["actuals"] = Draft202012Validator({**schema, "components": spec["components"]})
        else:
            require("requestBody" not in route["post"], "Inventory posting must be bodyless")
    return validators


def journey(owner_root, target, executable, schemas):
    sys.path.insert(0, str(owner_root / "tests/integration"))
    import article_pim
    import bom_structure as owner
    import stock_run_workflow as fixture

    owner.BINARY = target / "debug/manufacturing"
    article_pim.BINARY = target / "debug/master-data"
    identity = owner.identity
    scope = identity.TENANT, identity.ORGANIZATION
    foreign = [(identity.OTHER_TENANT, scope[1]), (scope[0], identity.OTHER_ORGANIZATION)]

    def run(port, action, expected, subject, selected=scope, **params):
        bearer = identity.token(subject=subject) if subject else "synthetic-invalid-token"
        result = subprocess.run([executable], input=json.dumps({
            "scope": dict(zip(("tenant_id", "organization_id"), selected)),
            "address": f"127.0.0.1:{port}", "bearer": f"Bearer {bearer}", "action": action,
            **params,
        }), text=True, capture_output=True, timeout=16)
        assert result.returncode == 0, (action, result.stderr)
        reply = json.loads(result.stdout)
        assert reply["status"] in expected, (action, reply["status"], expected)
        if action in ("completion", "record", "posting", "post") and reply["status"] in (200, 201):
            schemas["completion" if action in ("completion", "record") else "posting"].validate(reply["body"])
        return reply

    with chdir(owner_root), TemporaryDirectory(prefix="stock-run-identities-") as directory, \
            replica_set(extra_owners=("manufacturing",)) as (_, uris, db):
        root = Path(directory)
        identity.DIRECTORY = root / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.initialize()
        owner.manufacturing_policy(root)
        inventory, inv_env = fixture.inventory_settings(uris["inventory"], fixture.grants(root))
        require(inventory == target / "debug/inventory", "Unexpected Inventory binary")
        subprocess.run([inventory, "provision-warehouse"], env=inv_env, check=True, timeout=30)
        with owner.master_data(uris["master_data"], root) as md_port:
            md = owner.Client(md_port)
            md.ok(201, "POST", "/v1/units:register", {"code": "EA"}, subject="synthetic-writer")
            articles = {}
            for sku in ("RAW-BAR", "Z-CAP", "CUT-BLANK", "FINISHED-SHAFT"):
                article = owner.register(md, sku, sku)["id"]
                md.ok(201, "POST", f"/v1/articles/{article}/unit-roles",
                      {"expected_revision": 0, "stock": {"unit": "EA", "increment": "1"}},
                      subject="synthetic-writer")
                articles[sku] = article
            with owner.manufacturing(uris["manufacturing"], md_port, root) as mfg_port:
                call = owner.Client(mfg_port)
                blank = owner.author(call, "CUT-BLANK", "A", [("RAW-BAR", 1, None), ("Z-CAP", 1, None)])
                shaft = owner.author(call, "FINISHED-SHAFT", "B", [("CUT-BLANK", 1, "A")])
                with fixture.inventory_http(
                    inventory, inv_env | {"INVENTORY_STOCK_RUN_MANUFACTURING_PEER": f"127.0.0.1:{mfg_port}"},
                    shutdown_signal=signal.SIGTERM,
                ) as inv_port:
                    runs = exercise(fixture, mfg_port, inv_port, run, db, schemas, blank, shaft, articles, foreign)

        # Inventory restart without the peer; committed replay and readback
        # are independent of Manufacturing and preserve the original effects.
        with fixture.inventory_http(inventory, inv_env, shutdown_signal=signal.SIGTERM) as port:
            for run_id, _, posting in runs:
                for action in ("posting", "post"):
                    assert run(port, action, (200,), fixture.POSTER, run=run_id)["body"] == posting
        with owner.master_data(uris["master_data"], root, log="master-data-restart.log") as md_port:
            with owner.manufacturing(uris["manufacturing"], md_port, root, "restart.log") as port:
                for run_id, completion, _ in runs:
                    assert run(port, "completion", (200,), fixture.POSTER, run=run_id)["body"] == completion


def exercise(fixture, mfg_port, inv_port, run, db, schemas, blank, shaft, articles, foreign):
    identity = fixture.identity

    def inv(path, status, **request):
        return fixture.request(inv_port, path, status, subject=fixture.POSTER, **request)[1]

    warehouse = inv("/warehouses", 201, method="POST",
                    body={"code": "STOCK-RUN", "name": "Stock-run proof"})["id"]
    root = f"/warehouses/{warehouse}"
    location = inv(root + "/locations", 200)["rows"][0]["id"]

    def put_away(sku, quantity):
        inv(root + "/stock-placements", 201, method="POST", body={
            "movement_id": str(uuid4()), "location_id": location, "expected_revision": 1,
            "sku": sku, "revision": None, "direction": "put_away", "quantity": quantity,
        })

    for sku, quantity in (("RAW-BAR", "10"), ("Z-CAP", "8")):
        key = dict(tenantId=identity.TENANT, organizationId=identity.ORGANIZATION,
                   warehouseId=warehouse, catalogSku=sku, productRevision=None, unit="EA")
        db(f'dbi.balances.insertOne({{_id:{json.dumps(key)},available:NumberInt(10),'
           'onHand:NumberInt(10),schemaVersion:NumberInt(1)});')
        put_away(sku, quantity)

    def balance(sku, revision=None):
        query = f'?sku={sku}&location_id={location}' + (f"&revision={revision}" if revision else "")
        return inv(root + "/stock" + query, 200)["total"]

    def quantities(count):
        return {"physical": count, "available": count, "reserved": "0"}

    def record(run_id, actuals, status, subject=fixture.SUPERVISOR):
        schemas["actuals"].validate(actuals)
        return run(mfg_port, "record", (status,), subject, run=run_id, actuals=actuals)

    def post(run_id, *statuses, subject=fixture.POSTER):
        return run(inv_port, "post", statuses, subject, run=run_id)

    def production_journal():
        rows = run(inv_port, "journal", (200,), fixture.POSTER, warehouse=warehouse)["body"]
        return [row for row in rows if row["kind"] == "production-posting"]

    first, second = str(uuid4()), str(uuid4())
    actuals = dict(sku="CUT-BLANK", revision="A", bom_version=blank["version"],
                   warehouse_id=warehouse, location_id=location, unit="EA",
                   planned_output="10", good_output="7", unexplained_shortfall="3",
                   inputs=[dict(sku=sku, revision=None, quantity="10") for sku in ("Z-CAP", "RAW-BAR")])
    next_stage = dict(actuals, sku="FINISHED-SHAFT", revision="B", bom_version=shaft["version"],
                      planned_output="7", unexplained_shortfall="0",
                      inputs=[dict(sku="CUT-BLANK", revision="A", quantity="7")])

    post(first, 404)
    record(first, actuals, 403, subject=fixture.POSTER)
    stale = record(first, dict(actuals, bom_version=blank["version"] + 1), 409)
    assert stale["conflict"] == "Some(BomChanged)"
    first_completion = record(first, actuals, 201)["body"]
    assert first_completion["unexplained_shortfall"] == "3"
    assert [(pin["sku"], pin["article_id"], pin["unit_roles_revision"])
            for pin in first_completion["unit_role_pins"]] == [
        (sku, articles[sku], 1) for sku in ("RAW-BAR", "Z-CAP", "CUT-BLANK")
    ]
    assert record(first, dict(actuals, inputs=actuals["inputs"][::-1]), 200)["body"] == first_completion
    conflict = record(first, dict(actuals, good_output="8", unexplained_shortfall="2"), 409)
    assert conflict["conflict"] == "Some(StockRunAlreadyCompleted)"
    wrong_pin = dict(next_stage, inputs=[dict(sku="CUT-BLANK", revision="B", quantity="7")])
    record(second, wrong_pin, 422)
    second_completion = record(second, next_stage, 201)["body"]
    assert second_completion["inputs"] == next_stage["inputs"]

    post(first, 401, subject=None)
    post(first, 403, subject=fixture.SUPERVISOR)
    post(first, 403, subject=fixture.PEER_DENIED)
    post(second, 409)  # The intermediate has been measured, not stocked.
    post(first, 409)  # Insufficient Z-CAP after the earlier RAW-BAR debit.
    run(inv_port, "posting", (404,), fixture.POSTER, run=first)
    assert balance("RAW-BAR") == quantities("10")
    assert balance("Z-CAP") == quantities("8")
    assert balance("CUT-BLANK", "A") is None
    assert not production_journal()

    put_away("Z-CAP", "2")
    with ThreadPoolExecutor(max_workers=2) as pool:
        competing = list(pool.map(lambda _: post(first, 200, 201), range(2)))
    assert sorted(result["status"] for result in competing) == [200, 201]
    first_posting = competing[0]["body"]
    assert competing[1]["body"] == first_posting
    assert balance("CUT-BLANK", "A") == quantities("7")
    post(first, 409, subject=fixture.PEER_DENIED)  # Granted poster, different verified actor.
    for selected in foreign:
        run(mfg_port, "completion", (404,), fixture.POSTER, selected, run=first)
        run(inv_port, "posting", (404,), fixture.POSTER, selected, run=first)
        run(inv_port, "post", (403,), fixture.POSTER, selected, run=first)
    second_posting = post(second, 201)["body"]
    assert post(first, 200)["body"] == first_posting
    for sku, revision in (("RAW-BAR", None), ("Z-CAP", None), ("CUT-BLANK", "A")):
        assert balance(sku, revision) == quantities("0")
    assert balance("FINISHED-SHAFT", "B") == quantities("7")

    journal = production_journal()
    assert len(journal) == 5
    for posting, expected in (
        (first_posting, {("RAW-BAR", None): "-10", ("Z-CAP", None): "-10", ("CUT-BLANK", "A"): "7"}),
        (second_posting, {("CUT-BLANK", "A"): "-7", ("FINISHED-SHAFT", "B"): "7"}),
    ):
        assert posting["warehouse_id"] == warehouse and posting["location_id"] == location
        assert {(m["sku"], m["revision"]): m["quantity"] for m in posting["movements"]} == expected
        for movement in posting["movements"]:
            row, = [row for row in journal if row["references"] == {
                "movement_id": movement["movement_id"], "posting_id": posting["posting_id"],
            }]
            assert row["item"] == {key: movement[key] for key in ("sku", "revision")}
            assert row["actor"] == posting["posted_by"]
            assert row["warehouse_delta"] == row["quantity"] == movement["quantity"]
            debit = movement["quantity"].startswith("-")
            assert row["source" if debit else "destination"] == {"location_id": location}
            assert row["destination" if debit else "source"] is None
    return ((first, first_completion, first_posting), (second, second_completion, second_posting))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help=f"Clean owner checkout at {OWNER}")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--consumer-build-only", action="store_true")
    args = parser.parse_args()
    owner = args.owner.resolve()
    owner_status = command("git", "status", "--porcelain", cwd=owner, capture=True)
    require(not owner_status and command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER,
            f"The owner checkout must be clean at {OWNER}")
    target = Path(os.environ.get("CARGO_TARGET_DIR", ""))
    schemas = contracts(owner)
    with TemporaryDirectory(prefix="stock-run-consumer-") as directory:
        root = Path(directory)
        executable, lock = build_http_consumer(
            owner, OWNER, OWNER_LOCK, args.sdk_revision, root, Path(__file__).with_name("stock_run_client.rs"),
            "stock-run-proof", ("erp4us-manufacturing", "erp4us-warehouse"),
        )
        if not args.consumer_build_only:
            require(target.is_absolute(), "Set CARGO_TARGET_DIR to the absolute owner build directory")
            for service in ("manufacturing", "master-data", "inventory"):
                require((target / "debug" / service).is_file(), f"Build the locked {service} owner first")
            journey(owner, target, executable, schemas)
        require((root / "Cargo.lock").read_bytes() == lock, "Stock-run consumer lock changed")
    require((SDK / "Cargo.lock").read_bytes() == backend_blob(SDK, args.sdk_revision, "Cargo.lock"),
            "SDK lock changed during verification")
    require((owner / "Cargo.lock").read_bytes() == backend_blob(owner, OWNER, "Cargo.lock"),
            "Pinned owner lock changed during verification")
    require(command("git", "status", "--porcelain", cwd=owner, capture=True) == owner_status,
            "Original owner working tree changed")
    if not args.consumer_build_only:
        print("Exact Git SDK: two stock runs, scoped denials, rollback, replay, journal and owner restart passed.")


if __name__ == "__main__":
    main()
