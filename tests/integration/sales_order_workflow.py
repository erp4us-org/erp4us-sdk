"""Verify the typed Sales SDK against the immutable #537 HTTP owners."""

import argparse
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4

from warehouse_workflow import exchange, exercise_admission, owner_http, replica_set

OWNER = "0936a48a2cb0768558880343340fa1006be3b109"
NUMBER_HEADER = "Sales-Order-Number"
ERRORS = {
    401: "Sales requires authentication",
    403: "Sales denied the operation",
    404: "Sales resource not found in the selected scope",
    409: "Sales command conflicts with saved state",
    422: "Sales rejected the command input",
    503: "Sales or its dependency is unavailable",
}


def run_example(example, port, scope, bearer, operation, statuses, *, lose_reply=False):
    """Return the last HTTP status and the SDK result, or the lost exchange."""
    headers = dict(zip(("X-Erp4us-Tenant", "X-Erp4us-Organization"), scope))
    command = {"scope": dict(zip(("tenant_id", "organization_id"), scope)), **operation}
    with subprocess.Popen([example], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as process:
        try:
            process.stdin.write(json.dumps(command) + "\n")
            process.stdin.flush()
            last_request = None
            for expected in statuses:
                assert select.select([process.stdout], [], [], 17)[0], "Sales SDK fixture stalled"
                outgoing = json.loads(process.stdout.readline())
                assert len(outgoing["headers"]) == 2 and dict(outgoing["headers"]) == headers
                last_request = outgoing["request"]
                reply = exchange(port, last_request, headers, bearer, raw_body=True,
                                 response_headers=(NUMBER_HEADER,))
                status = reply["status"]
                allowed = (expected,) if isinstance(expected, int) else expected
                assert status in allowed, (operation["action"], allowed, status)
                reply["order_number_headers"] = reply.pop("headers")[NUMBER_HEADER]
                if not lose_reply:
                    process.stdin.write(json.dumps(reply) + "\n")
                    process.stdin.flush()
            stdout, stderr = process.communicate(timeout=5)
            error = "Sales transport failed" if lose_reply else ERRORS.get(status)
            if error:
                assert process.returncode == 1 and not stdout and stderr == error + "\n"
                if lose_reply:
                    # The owner answered; the SDK saw EOF and did not send a second request.
                    return status, (last_request, json.loads(reply["body"]), reply["order_number_headers"])
                return status, None
            assert process.returncode == 0 and not stderr
            return status, json.loads(stdout)["result"]
        finally:
            if process.poll() is None:
                process.kill()


def catalog_environment(identity, uris, scratch):
    scope = identity.TENANT, identity.ORGANIZATION
    aliases = scratch / "catalog-hosts"
    # The pinned Sales binary uses the owner's Compose names and ports.
    # Resolve both to loopback in this process only, without modifying system hosts.
    aliases.write_text("master-data localhost\nmanufacturing localhost\n")
    return {
        **os.environ,
        "HOSTALIASES": str(aliases),
        "ERP4US_IDENTITY_POLICY": str(identity.DIRECTORY / "identity-policy.json"),
        "ERP4US_ISSUER_JWKS": str(identity.DIRECTORY / "issuer-jwks.json"),
        "SALES_MONGODB_URI": uris["sales"],
        "MASTER_DATA_MONGODB_URI": uris["master_data"],
        "MANUFACTURING_MONGODB_URI": uris["manufacturing"],
        "ERP4US_SEED_TENANT": scope[0], "ERP4US_SEED_ORGANIZATION": scope[1],
        "ERP4US_SEED_ACTOR": identity.ACTOR,
    }


def seed_catalogs(master_data, manufacturing, env):
    for binary, action in [(master_data, "seed-preview-partners"), (manufacturing, "seed-preview")]:
        run = subprocess.run([binary, action], env=env, capture_output=True, timeout=35)
        assert run.returncode == 0, f"Pinned owner seed failed: {action}"


def exercise(identity, example, sales, master_data, manufacturing, uris, db, scratch):
    scope = identity.TENANT, identity.ORGANIZATION
    identity.DIRECTORY = scratch / "identity"
    identity.KEY = identity.DIRECTORY / "issuer-test.key"
    identity.initialize()
    policy_path = identity.DIRECTORY / "identity-policy.json"
    policy = json.loads(policy_path.read_text())
    for grant in policy["principals"]["synthetic-admission-operator"]["grants"]:
        grant["permissions"].append("sales.order.confirm")
    policy_path.write_text(json.dumps(policy))
    env = catalog_environment(identity, uris, scratch)
    seed_catalogs(master_data, manufacturing, env)

    writer = identity.token()
    observer = identity.token(subject="synthetic-sales-observer")
    other_operator = identity.token(subject="synthetic-admission-operator")
    headers = dict(zip(("X-Erp4us-Tenant", "X-Erp4us-Organization"), scope))

    def run(action, *statuses, selected=scope, actor=writer, lose_reply=False, **fields):
        _, result = run_example(example, sales_port, selected, actor, {"action": action, **fields},
                                statuses, lose_reply=lose_reply)
        return result

    def directory(filter=None, *, limit=50, statuses=(200,), **context):
        return run("directory", *statuses, filter=filter, limit=limit, **context)

    with owner_http([sales], env) as sales_port:
        with owner_http([master_data], env, port=8080) as mdm_port, \
             owner_http([manufacturing], env, port=8090):
            customers = exchange(mdm_port, {"method": "GET", "path": "/v1/partners",
                                          "query": {"role": "customer", "limit": 50}},
                                 headers, writer)
            assert customers["status"] == 200
            atlas = next(item for item in customers["body"]["items"] if item["code"] == "CUS-ATLAS")
            create = {"id": str(uuid4()), "customer_id": atlas["id"], "sku": "NM-1000",
                      "product_revision": "A", "pieces": "10"}
            run("create", 401, command=create, actor=None)
            run("create", 403, command=create, actor=observer)
            run("create", 422, command={**create, "product_revision": "MISSING"})
            sent, draft, number_headers = run("create", 201, command=create, lose_reply=True)
            assert sent["body"] == create and not number_headers
            assert run("create", 200, command=create) == draft
            assert draft["customer"]["id"] == atlas["id"]
            assert draft["customer"]["revision"] == atlas["revision"]
            assert draft["customer"]["profile"] == atlas["profile"]
            assert draft["line"]["unit_price"] == "2490.00" and draft["total"] == "24900.00"
            run("create", 409, command={**create, "pieces": "9"})
            second = run("create", 201, command={**create, "id": str(uuid4()), "pieces": "1"})
            legacy_draft = run("create", 201, command={**create, "id": str(uuid4()), "pieces": "2"})

        # Replay reads the original snapshots even with both catalog owners offline.
        assert run("create", 200, command=create) == draft
        run("create", 503, command={**create, "id": str(uuid4())})
        order_id = draft["id"]
        assert run("read", 200, id=order_id, actor=observer) == draft
        expected_draft = {"order": draft, "order_number": None}
        assert directory({"order_id": order_id}) == [expected_draft]
        expected_ids = sorted([order_id, second["id"], legacy_draft["id"]])
        for filter in (None, {"customer_id": atlas["id"]}, {"customer_code": "CUS-ATLAS"}, {"sku": "NM-1000"}):
            entries = directory(filter, limit=1, statuses=(200, 200, 200))
            assert [entry["order"]["id"] for entry in entries] == expected_ids
            assert all(entry["order_number"] is None for entry in entries)
        directory({"order_id": order_id}, statuses=(401,), actor=None)
        directory({"order_id": order_id}, statuses=(403,), actor=identity.token(subject="synthetic-reader"))

        command = {"command_id": str(uuid4()), "expected_revision": 1}
        run("confirm", 401, id=order_id, command=command, actor=None)
        run("confirm", 403, id=order_id, command=command, actor=observer)
        run("confirm", 409, id=order_id, command={**command, "expected_revision": 2})
        assert directory({"order_id": order_id}) == [expected_draft]
        sent, confirmed, number_headers = run("confirm", 200, id=order_id, command=command, lose_reply=True)
        assert sent["body"] == command and sent["path"] == f"/v1/sales/orders/{order_id}/confirmation"
        assert len(number_headers) == 1 and number_headers[0] == "SO-00000001"
        assert confirmed["status"] == "confirmed" and confirmed["revision"] == 2
        assert confirmed["customer"] == draft["customer"] and confirmed["line"] == draft["line"]
        assert confirmed["total"] == "24900.00" and "order_number" not in confirmed
        expected = {"order": confirmed, "order_number": number_headers[0]}
        assert run("confirm", 200, id=order_id, command=command) == expected
        run("confirm", 409, id=order_id, command=command, actor=other_operator)
        run("confirm", 409, id=order_id, command={**command, "command_id": str(uuid4())})

        # Reproduce the pre-numbering document shape with the fixture's own Mongo user.
        legacy_id = legacy_draft["id"]
        legacy_command = {**command, "command_id": str(uuid4())}
        legacy = run("confirm", 200, id=legacy_id, command=legacy_command)
        assert legacy["order_number"] == "SO-00000002", "replay must not allocate another number"
        assert db(f'''print(dbi.orders.updateOne({{"draft.id": {json.dumps(legacy_id)}}},
            {{$unset: {{"confirmation.order_number": ""}}}}).modifiedCount);''', owner="sales") == "1"
        legacy["order_number"] = None

    with owner_http([sales], env) as sales_port:
        assert run("create", 200, command=create) == draft
        assert run("read", 200, id=order_id) == confirmed
        assert run("confirm", 200, id=order_id, command=command) == expected
        assert run("confirm", 200, id=legacy_id, command=legacy_command) == legacy
        assert directory({"order_id": legacy_id}) == [legacy]
        assert directory({"order_id": order_id}) == [expected]
        assert directory({"order_number": expected["order_number"]}, actor=observer) == [expected]
        for foreign in ((scope[0], identity.OTHER_ORGANIZATION), (identity.OTHER_TENANT, scope[1])):
            assert directory({"order_id": order_id}, selected=foreign, actor=other_operator) == []
            assert directory({"order_number": expected["order_number"]}, selected=foreign, actor=other_operator) == []
            run("read", 404, id=order_id, selected=foreign, actor=other_operator)
            run("confirm", 404, id=order_id, command=command, selected=foreign, actor=other_operator)
            run("confirm", 403, id=order_id, command=command, selected=foreign)

    print("Sales SDK: live catalog snapshots, lost replies, exact replay, directory, scope and restart passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ("owner-root", "sales", "master-data", "manufacturing", "inventory", "example", "warehouse-example"):
        parser.add_argument(f"--{path}", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    sys.path.insert(0, str(root / "tests/integration"))
    import identity_fixture

    with TemporaryDirectory() as scratch, replica_set(("manufacturing",)) as (mongo_port, uris, db):
        try:
            with socket.create_connection(("127.0.0.1", mongo_port), timeout=3):
                pass
        except OSError:
            parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
        exercise(identity_fixture, args.example.resolve(), args.sales.resolve(), args.master_data.resolve(),
                 args.manufacturing.resolve(), uris, db, Path(scratch))
        exercise_admission(args.warehouse_example.resolve(), args.inventory.resolve(), args.sales.resolve(),
                           identity_fixture, uris, db, settlement=True)


if __name__ == "__main__":
    main()
