"""Rehearse exact Git SDK measured planning and actuals against pinned v2 owners."""

import argparse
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
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from consumer import backend_blob, command, require
from locked_http_consumer import SDK, build_http_consumer
from warehouse_workflow import replica_set

OWNER = "d0c4e88069969751f74138737a77c87ec30e4d1d"
OWNER_LOCK = "a0ca6514c72f6f607e5d07e872620a221da85d318edc8a62d7e1b4e5275f383b"
OPENAPI = {
    "manufacturing-v2": "10f9b647a77765cabb0dd04a5ef8033756357bac4974f7432f472812db522586",
    "inventory-v2": "b7d40d58963abbfbbc7814ade6211c701ab7c675a1a2a73de2d3b3e3e5e5521d",
    "manufacturing-v1": "3e023323df068b95dd148772ef81c462dd35d3b4b830a0de1f0459e69bb65704",
    "inventory-v1": "fe97c774dc26f6d01162eaca7619e277d2a1957b0b582d7781600a728061e6c1",
}
BASE = "https://owner-contracts.invalid/openapi/"
SECOND_SUPERVISOR = "synthetic-second-yield-supervisor"


def contracts(owner):
    specs = {}
    registry = Registry()
    for service, digest in OPENAPI.items():
        blob = backend_blob(owner, OWNER, f"contracts/openapi/{service}.yaml")
        require(sha256(blob).hexdigest() == digest, f"Pinned {service} OpenAPI differs")
        specs[service] = yaml.safe_load(blob)
        registry = registry.with_resource(BASE + service + ".yaml", DRAFT202012.create_resource(specs[service]))

    def validator(service, path):
        return Draft202012Validator({"$ref": f"{BASE}{service}.yaml#/{path}"}, registry=registry,
                                    format_checker=Draft202012Validator.FORMAT_CHECKER)

    schemas = {}
    operations = (
        ("manufacturing-v2", "/v2/manufacturing/measured-definitions/{sku}/{revision}", "get",
         "getMeasuredDefinition", "definition"),
        ("manufacturing-v2", "/v2/manufacturing/measured-definitions/{sku}/{revision}", "put",
         "releaseMeasuredDefinition", "release"),
        ("manufacturing-v2", "/v2/manufacturing/measured-definitions/{sku}/{revision}/planned-yield", "put",
         "setMeasuredPlannedYield", "set_yield"),
        ("manufacturing-v2", "/v2/manufacturing/measured-definitions/{sku}/{revision}/requirements:preview", "post",
         "previewMeasuredRequirements", "preview"),
        ("manufacturing-v2", "/v2/manufacturing/measured-runs/{run_id}/completion", "get",
         "getMeasuredRunCompletion", "completion"),
        ("manufacturing-v2", "/v2/manufacturing/measured-runs/{run_id}/completion", "post",
         "recordMeasuredRunCompletion", "record"),
        ("inventory-v2", "/v2/inventory/measured-runs/{run_id}/posting", "get",
         "getMeasuredRunPosting", "posting"),
        ("inventory-v2", "/v2/inventory/measured-runs/{run_id}/posting", "post",
         "postMeasuredRun", "post"),
        ("inventory-v2", "/v2/inventory/warehouses/{warehouse_id}/exact-stock", "get",
         "getExactPoolBalance", "balance"),
    )
    for service, route, verb, operation, action in operations:
        spec = specs[service]["paths"][route][verb]
        require(spec["operationId"] == operation, f"Unexpected {action} operation")
        if action == "post":
            require("requestBody" not in spec, "Exact posting must be bodyless")
        pointer = f"paths/{route.replace('/', '~1')}/{verb}"
        if "requestBody" in spec:
            schemas[action, "request"] = validator(service, f"{pointer}/requestBody/content/application~1json/schema")
        for status in ("200", "201"):
            if status in spec["responses"]:
                response = spec["responses"][status]
                ref = response.get("$ref", f"#/{pointer}/responses/{status}")
                schemas[action, int(status)] = validator(service, f"{ref[2:]}/content/application~1json/schema")
    return schemas


def journey(owner_root, target, executable, schemas):
    sys.path.insert(0, str(owner_root / "tests/integration"))
    import article_pim
    import bom_structure as owner
    import measured_run_workflow as measured
    import stock_run_workflow as fixture

    owner.BINARY = target / "debug/manufacturing"
    article_pim.BINARY = target / "debug/master-data"
    identity = owner.identity
    scope = identity.TENANT, identity.ORGANIZATION
    foreign = [(identity.OTHER_TENANT, scope[1]), (scope[0], identity.OTHER_ORGANIZATION)]

    def run(port, action, expected, subject, selected=scope, *, code=None, **params):
        if expected != "invalid" and (schema := schemas.get((action, "request"))) is not None:
            schema.validate(params["actuals" if action == "record" else "intent"])
        result = subprocess.run([executable], input=json.dumps({
            "scope": dict(zip(("tenant_id", "organization_id"), selected)),
            "address": f"127.0.0.1:{port}", "bearer": f"Bearer {identity.token(subject=subject)}",
            "action": action, **params,
        }), text=True, capture_output=True, timeout=16)
        assert result.returncode == 0, (action, result.stderr)
        reply = json.loads(result.stdout)
        if expected == "invalid":
            assert "invalid" in reply, (action, reply)
            return reply["invalid"]
        if expected == "uncertain":
            assert reply == {"uncertain": True}, (action, reply)
            return None
        assert reply["status"] == expected, (action, reply["status"], expected)
        if code is not None:
            assert reply.get("code") == code, (action, reply, code)
        if schema := schemas.get((action, expected)):
            schema.validate(reply["body"])
        return reply.get("body")

    with chdir(owner_root), TemporaryDirectory(prefix="measured-identities-") as directory, \
            replica_set(extra_owners=("manufacturing",)) as (_, uris, db):
        root = Path(directory)
        identity.DIRECTORY = root / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.initialize()
        owner.manufacturing_policy(root)
        inventory, inv_env = fixture.inventory_settings(uris["inventory"], fixture.grants(root))
        policy_path = root / "manufacturing-policy.json"
        policy = json.loads(policy_path.read_text())
        policy["principals"][SECOND_SUPERVISOR] = dict(
            policy["principals"][fixture.SUPERVISOR], actor_id=str(uuid4()),
        )
        policy_path.write_text(json.dumps(policy))
        require(inventory == target / "debug/inventory", "Unexpected Inventory binary")
        subprocess.run([inventory, "provision-warehouse"], env=inv_env, check=True, timeout=30)
        with owner.master_data(uris["master_data"], root) as md_port:
            md = owner.Client(md_port)
            md.ok(201, "POST", "/v1/units:register", {"code": "KG"}, subject="synthetic-writer")
            articles = {}
            for sku in (measured.RAW_A, measured.RAW_Z, measured.BOARD, measured.RESIDUE, measured.PRODUCT):
                article = owner.register(md, sku, sku)["id"]
                md.ok(201, "POST", f"/v1/articles/{article}/unit-roles",
                      {"expected_revision": 0, "stock": {"unit": "KG", "increment": measured.STEP}},
                      subject="synthetic-writer")
                articles[sku] = article
            with owner.manufacturing(uris["manufacturing"], md_port, root) as mfg_port:
                with fixture.inventory_http(
                    inventory, inv_env | {"INVENTORY_STOCK_RUN_MANUFACTURING_PEER": f"127.0.0.1:{mfg_port}"},
                    shutdown_signal=signal.SIGTERM,
                ) as inv_port:
                    definitions, runs = exercise(measured, fixture, mfg_port, inv_port, run, db, articles, foreign)
                planning, expected = prove_planning(measured, fixture, mfg_port, run, db, md, articles, foreign)

        # A committed posting and its original movement IDs survive owner restart
        # without the Manufacturing peer. No additional stock is created.
        with fixture.inventory_http(inventory, inv_env, shutdown_signal=signal.SIGTERM) as port:
            for completion, posting in runs:
                key = {"run": completion["run_id"]}
                assert run(port, "posting", 200, fixture.POSTER, **key) == posting
                assert run(port, "post", 200, fixture.POSTER, **key, discard_reply=False,
                           completion=completion) == posting
        with owner.master_data(uris["master_data"], root, log="master-data-restart.log") as md_port:
            with owner.manufacturing(uris["manufacturing"], md_port, root, "restart.log") as port:
                for definition in definitions:
                    assert run(port, "definition", 200, fixture.POSTER,
                               sku=definition["sku"], revision=definition["revision"]) == definition
                for completion, _ in runs:
                    assert run(port, "completion", 200, fixture.POSTER, run=completion["run_id"]) == completion
                assert run(port, "preview", 200, fixture.POSTER, definition=planning,
                           intent={"target_output": expected["target_output"]}) == expected


def prove_planning(measured, fixture, port, run, db, md, articles, foreign):
    kg, item = measured.kg, measured.item
    sku = measured.BOARD
    supervisor, poster = fixture.SUPERVISOR, fixture.POSTER

    def release(revision, inputs):
        return run(port, "release", 201, supervisor, sku=sku, revision=revision,
                   intent={"inputs": inputs, "stockable_residues": []})

    planning = release("PLAN", [item(measured.RAW_A)])
    multi = release("MULTI", [item(measured.RAW_A), item(measured.RAW_Z)])

    def configure(status, *, revision="PLAN", rate="0.7", subject=supervisor, **kwargs):
        return run(port, "set_yield", status, subject, sku=sku, revision=revision,
                   intent={"planned_yield": rate}, **kwargs)

    def preview(value, status=200, *, definition=planning, subject=poster, **kwargs):
        return run(port, "preview", status, subject, definition=definition,
                   intent={"target_output": kg(value)}, **kwargs)

    def snapshot(owner, collections):
        return json.loads(db(
            f"const names = {json.dumps(collections)};"
            "print(EJSON.stringify(names.map(name => dbi.getCollection(name).find().sort({_id:1}).toArray())));",
            owner,
        ))

    def stock_and_actuals():
        return (
            snapshot("inventory", ["balances", "stock_movements", "stock_admissions", "measured_run_postings"]),
            snapshot("manufacturing", ["measured_run_definitions", "measured_run_completions"]),
        )

    before = stock_and_actuals()
    preview("70", 409, code="planned_yield_not_configured")
    configure(403, subject=poster)
    configure(404, revision="MISSING")
    configure(422, revision="MULTI", code="unsupported_planned_yield")
    for rate in ("0", "0.70", "0.7000001", "1.01"):
        assert configure("invalid", rate=rate) == "PlannedYield"
    for selected in foreign:
        configure(403, selected=selected)
        preview("70", 404, selected=selected)
    nil = "00000000-0000-0000-0000-000000000000"
    assert configure("invalid", selected=(nil, fixture.identity.ORGANIZATION)) == "Scope"
    assert preview("70", "invalid", selected=(fixture.identity.TENANT, nil)) == "Scope"
    assert snapshot("manufacturing", ["measured_run_planned_yields"]) == [[]]

    configure("uncertain", discard_reply=True)  # Lose a committed 201, then replay explicitly.
    assert configure(200) == {"planned_yield": "0.7"}
    configure(409, rate="0.8")
    configure(409, subject=SECOND_SUPERVISOR)
    [yield_records] = snapshot("manufacturing", ["measured_run_planned_yields"])
    assert len(yield_records) == 1

    # Keep the original plans valid even after the input Article's increment changes.
    md.ok(201, "POST", f"/v1/articles/{articles[measured.RAW_A]}/unit-roles",
          {"expected_revision": 1, "stock": {"unit": "KG", "increment": "0.25"}},
          subject="synthetic-writer")
    pin = next(pin for pin in planning["materials"] if pin["role"] == "input")
    assert pin["stock_increment"] == kg("0.125") and pin["unit_roles_revision"] == 1
    exact = dict(definition_sku=sku, definition_revision="PLAN", planned_yield="0.7",
                 target_output=kg("70"), input=pin, gross_input=kg("100"), rounded_up=False)
    assert preview("70") == exact
    assert preview("71") == dict(exact, target_output=kg("71"), gross_input=kg("101.5"), rounded_up=True)
    # 100.375 is on the released 0.125 increment and off the current 0.25 increment.
    rounded = dict(exact, target_output=kg("70.25"), gross_input=kg("100.375"), rounded_up=True)
    assert preview("70.25") == rounded
    assert preview("0", "invalid") == "Quantity"
    assert preview("70.01", "invalid") == "Quantity"
    preview("999999999999999999.875", 422, code="gross_input_out_of_range")
    preview("70", 403, subject=fixture.PEER_DENIED)
    preview("70", 409, definition=multi, code="planned_yield_not_configured")
    assert run(port, "definition", 200, poster, sku=sku, revision="PLAN") == planning
    assert stock_and_actuals() == before, "Planning changed definitions, actuals, stock or ledger"
    assert snapshot("manufacturing", ["measured_run_planned_yields"]) == [yield_records]
    return planning, rounded


def exercise(measured, fixture, mfg_port, inv_port, run, db, articles, foreign):
    kg, item, measurement = measured.kg, measured.item, measured.measurement
    raw_a, raw_z, board, residue, product = measured.RAW_A, measured.RAW_Z, measured.BOARD, measured.RESIDUE, measured.PRODUCT
    supervisor, poster = fixture.SUPERVISOR, fixture.POSTER

    def release(sku, revision, inputs, residues, status, subject=supervisor):
        return run(mfg_port, "release", status, subject, sku=sku, revision=revision,
                   intent={"inputs": inputs, "stockable_residues": residues})

    raw = [item(raw_z), item(raw_a)]
    release(board, "A", raw, [residue], 403, poster)
    first_def = release(board, "A", raw, [residue], 201)
    assert release(board, "A", raw[::-1], [residue], 200) == first_def
    release(board, "A", raw, [], 409)
    release(product, "B", [item(board, "B")], [], 422)
    second_def = release(product, "B", [item(board, "A"), item(residue)], [], 201)
    assert {pin["item"]["sku"]: pin["article_id"] for pin in first_def["materials"]} == {
        sku: articles[sku] for sku in (raw_a, raw_z, board, residue)
    }
    assert all(pin["stock_increment"] == kg(measured.STEP) and pin["unit_roles_revision"] == 1
               for pin in first_def["materials"] + second_def["materials"])

    warehouse = measured.request(
        inv_port, "/warehouses", 201, method="POST", subject=poster,
        body={"code": "MEASURED", "name": "Exact SDK pool proof"},
    )[1]["id"]

    def seed(sku, on_hand, available):
        # Only opening/held stock is synthetic. Every production movement is
        # committed by the owner from the completion.
        key = dict(tenantId=fixture.identity.TENANT, organizationId=fixture.identity.ORGANIZATION,
                   warehouseId=warehouse, catalogSku=sku, productRevision=None)
        key_ea = dict(key, unit="EA")  # Historical DB address of the exact pool.
        balance = dict(onHand=kg(on_hand), available=kg(available), increment=kg(measured.STEP))
        db(f'dbi.stock_admissions.updateOne({{_id:{json.dumps(key)}}},'
           '{$set:{representation:"exact-v2:KG"}},{upsert:true});'
           f'dbi.balances.replaceOne({{_id:{json.dumps(key_ea)}}},'
           f'{{_id:{json.dumps(key_ea)},schemaVersion:NumberInt(2),exactBalance:{json.dumps(balance)}}},'
           '{upsert:true});')

    def balance(sku, revision=None, status=200):
        return run(inv_port, "balance", status, poster, warehouse=warehouse, item=item(sku, revision))

    def record(run_id, definition, actuals, status, subject=supervisor):
        return run(mfg_port, "record", status, subject, run=run_id, definition=definition, actuals=actuals)

    def post(run_id, status, *, subject=poster, completion=None, discard_reply=False):
        return run(inv_port, "post", status, subject, run=run_id, completion=completion, discard_reply=discard_reply)

    def ledger():
        return json.loads(db('print(JSON.stringify(dbi.stock_movements.find({'
                             f'"_id.stock.warehouseId":"{warehouse}"'
                             '}).toArray()));'))

    seed(raw_a, "64.125", "60.125")
    seed(raw_z, "39.875", "30")
    first, second = str(uuid4()), str(uuid4())
    actuals = dict(definition_sku=board, definition_revision="A", warehouse_id=warehouse,
                   inputs=[measurement(raw_z, "39.875"), measurement(raw_a, "60.125")],
                   good_output=kg("70"), stockable_residues=[measurement(residue, "25")],
                   unexplained_variance=kg("5"))
    # Manufacturing-only write cannot produce Inventory stock, even if a run ID is known.
    post(first, 404)
    record(first, first_def, actuals, 403, poster)
    assert record(first, first_def, dict(actuals, definition_revision="B"), "invalid") == "MeasuredDefinition"
    assert record(first, first_def, dict(actuals, good_output=kg("70.001")), "invalid") == "Quantity"
    first_completion = record(first, first_def, actuals, 201)
    assert record(first, first_def, dict(actuals, inputs=actuals["inputs"][::-1]), 200) == first_completion
    record(first, first_def, dict(actuals, good_output=kg("71"), unexplained_variance=kg("4")), 409)
    next_actuals = dict(actuals, definition_sku=product, definition_revision="B",
                        inputs=[measurement(board, "69.875", "A"), measurement(residue, "25")],
                        good_output=kg("94.75"), stockable_residues=[], unexplained_variance=kg("0.125"))
    wrong_pin = dict(next_actuals, inputs=[measurement(board, "69.875", "B"), measurement(residue, "25")])
    assert record(second, second_def, wrong_pin, "invalid") == "MeasuredMaterials"
    second_completion = record(second, second_def, next_actuals, 201)
    post(second, 409)  # Its inputs have been measured by stage one but are not stocked.
    post(first, 403, subject=supervisor)
    post(first, 403, subject=fixture.PEER_DENIED)
    post(first, 409)  # Sufficient on-hand, insufficient free stock.
    assert balance(raw_a) == measured.balances("64.125", "60.125")
    assert balance(raw_z) == measured.balances("39.875", "30")
    balance(board, "A", 404)
    balance(residue, status=404)
    run(inv_port, "posting", 404, poster, run=first)
    assert not ledger()

    seed(raw_z, "49.875", "40")
    post(first, "uncertain", discard_reply=True)  # Deliberately lose a real 201.
    first_post = run(inv_port, "posting", 200, poster, run=first)
    assert post(first, 200, completion=first_completion) == first_post
    assert first_post["unexplained_variance"] == kg("5")
    for sku, revision, on_hand, available in (
        (raw_a, None, "4", "0"), (raw_z, None, "10", "0.125"),
        (board, "A", "70", "70"), (residue, None, "25", "25"),
    ):
        assert balance(sku, revision) == measured.balances(on_hand, available)
    for selected in foreign:
        run(mfg_port, "definition", 404, poster, selected, sku=board, revision="A")
        run(mfg_port, "completion", 404, poster, selected, run=first)
        run(inv_port, "posting", 404, poster, selected, run=first)
        run(inv_port, "balance", 404, poster, selected, warehouse=warehouse, item=item(board, "A"))
        run(inv_port, "post", 403, poster, selected, run=first, discard_reply=False)
    second_post = post(second, 201, completion=second_completion)
    assert balance(board, "A") == measured.balances("0.125", "0.125")
    assert balance(residue) == measured.balances("0", "0")
    assert balance(product, "B") == measured.balances("94.75", "94.75")
    measured.assert_reconciled(ledger(), (first_post, second_post), (first_completion, second_completion))
    return (first_def, second_def), ((first_completion, first_post), (second_completion, second_post))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help=f"Clean owner checkout at {OWNER}")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--consumer-build-only", action="store_true")
    args = parser.parse_args()
    owner = args.owner.resolve()
    require(not command("git", "status", "--porcelain", cwd=owner, capture=True)
            and command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER,
            f"The owner checkout must be clean at {OWNER}")
    target = Path(os.environ.get("CARGO_TARGET_DIR", ""))
    schemas = contracts(owner)
    with TemporaryDirectory(prefix="measured-run-consumer-") as directory:
        root = Path(directory)
        executable, lock = build_http_consumer(
            owner, OWNER, OWNER_LOCK, args.sdk_revision, root, Path(__file__).with_name("measured_run_client.rs"),
            "measured-run-proof", ("erp4us-manufacturing", "erp4us-warehouse"),
            features={"erp4us-warehouse": ["measured-runs"]},
        )
        if not args.consumer_build_only:
            require(target.is_absolute(), "Set CARGO_TARGET_DIR to the absolute owner build directory")
            for service in ("manufacturing", "master-data", "inventory"):
                require((target / "debug" / service).is_file(), f"Build the locked {service} owner first")
            journey(owner, target, executable, schemas)
        require((root / "Cargo.lock").read_bytes() == lock, "Measured-run consumer lock changed")
    require((SDK / "Cargo.lock").read_bytes() == backend_blob(SDK, args.sdk_revision, "Cargo.lock"),
            "SDK lock changed during verification")
    require(not command("git", "status", "--porcelain", cwd=owner, capture=True),
            "Original owner working tree changed")
    if not args.consumer_build_only:
        print("Exact Git SDK: immutable yield recovery, exact and rounded preview, frozen pins, "
              "zero planning stock writes, scoped denials and two measured KG runs passed.")


if __name__ == "__main__":
    main()
