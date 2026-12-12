"""Verify the quotation SDK against the immutable #541 Sales HTTP owner."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import monotonic, sleep
from uuid import uuid4

from sales_order_workflow import catalog_environment, run_example, seed_catalogs
from warehouse_workflow import QUOTATIONS, exchange, owner_http, replica_set

OWNER = "29ceaf5fad9fc18873546e66048e29fcd62c872e"
OWNER_LOCK_SHA256 = "ad8c820068378d5e02a0aac4ba12552bdee7e9d63064ca891c81462d41e0759b"


def deadline(seconds):
    return (datetime.now(timezone.utc) + timedelta(seconds=seconds)).isoformat()


def exercise(identity, args, uris, db, scratch):
    scope = identity.TENANT, identity.ORGANIZATION
    identity.DIRECTORY = scratch / "identity"
    identity.KEY = identity.DIRECTORY / "issuer-test.key"
    identity.initialize()
    env = catalog_environment(identity, uris, scratch)
    seed_catalogs(args.master_data, args.manufacturing, env)

    writer = identity.token()
    observer = identity.token(subject="synthetic-quotation-observer")
    order_observer = identity.token(subject="synthetic-sales-observer")
    operator = identity.token(subject="synthetic-quotation-operator")
    headers = dict(zip(("X-Erp4us-Tenant", "X-Erp4us-Organization"), scope))

    def attempt(action, *statuses, actor=writer, selected=scope, lose_reply=False, **fields):
        return run_example(args.example, sales_port, selected, actor,
                           {"action": action, **fields}, statuses, lose_reply=lose_reply)

    def run(action, *statuses, **fields):
        return attempt(action, *statuses, **fields)[1]

    def reprice():
        selector = {
            "_id": {"tenant": scope[0], "organization": scope[1]},
            "catalog.products": {"$elemMatch": {
                "sku": "NM-1000", "revision": "A", "price_eur": "2490.00",
            }},
        }
        update = {"$set": {"catalog.products.$.price_eur": "2500.07"}}
        assert db(f"print(dbi.catalogs.updateOne({json.dumps(selector)}, "
                  f"{json.dumps(update)}).modifiedCount);", owner="manufacturing") == "1"

    with owner_http([args.sales], env) as sales_port, \
         owner_http([args.master_data], env, port=8080) as mdm_port, \
         owner_http([args.manufacturing], env, port=8090):
        customers = exchange(mdm_port, {"method": "GET", "path": "/v1/partners",
                                        "query": {"role": "customer", "limit": 50}}, headers, writer)
        assert customers["status"] == 200
        atlas = next(item for item in customers["body"]["items"] if item["code"] == "CUS-ATLAS")
        quote_id = str(uuid4())
        offer = {"customer_id": atlas["id"], "sku": "NM-1000", "product_revision": "A", "pieces": "3"}
        create = {"id": quote_id, "offer": offer}
        run("create_quotation", 401, command=create, actor=None)
        run("create_quotation", 403, command=create, actor=observer)
        original = run("create_quotation", 201, command=create)
        assert original["status"] == "draft" and original["offer"]["total"] == "7470.00"
        assert original["offer"]["customer"]["profile"] == atlas["profile"]

        edit = {"expected_revision": 1, "offer": {**offer, "pieces": "10"}}
        sent, saved, _ = run("update_quotation", 200, id=quote_id, command=edit, lose_reply=True)
        assert sent == {"method": "PUT", "path": f"{QUOTATIONS}/{quote_id}", "body": edit}
        revised = run("read_quotation", 200, id=quote_id, actor=observer)
        assert revised == saved and revised["revision"] == 2 and revised["offer"]["total"] == "24900.00"
        run("update_quotation", 409, id=quote_id, command=edit)
        assert run("create_quotation", 200, command=create) == original
        run("read_quotation", 403, id=quote_id, actor=order_observer)

        def issue(id, revision, seconds):
            return run("issue_quotation", 200, id=id, command={
                "expected_revision": revision, "valid_until": deadline(seconds),
            })

        def decide(id, revision, decision, status=200, **options):
            return run("record_decision", status, id=id, expected_revision=revision,
                       decision=decision, **options)

        issued = issue(quote_id, 2, 120)
        assert issued["status"] == "issued" and issued["quotation_number"] == "SQ-00000001"
        assert issued["issued_by"] == identity.ACTOR and issued["offer"] == revised["offer"]
        decide(quote_id, 2, "accepted", 409)
        decide(quote_id, 3, "accepted", 403, actor=observer)

        command = {"expected_revision": 4, "command_id": str(uuid4()), "order_id": str(uuid4())}
        run("convert_quotation", 409, id=quote_id, command=command)
        for foreign in ((scope[0], identity.OTHER_ORGANIZATION), (identity.OTHER_TENANT, scope[1])):
            run("read_quotation", 403, id=quote_id, selected=foreign)
            run("read_quotation", 404, id=quote_id, selected=foreign, actor=operator)
            run("convert_quotation", 404, id=quote_id, command=command, selected=foreign, actor=operator)
            assert run("quotations", 200, selected=foreign, actor=operator) == []

        reprice()
        declined = run("create_quotation", 201, command={**create, "id": str(uuid4())})
        assert declined["offer"]["line"]["unit_price"] == "2500.07"
        declined_id = declined["id"]
        issue(declined_id, 1, 120)
        declined = decide(declined_id, 2, "declined")
        assert declined["status"] == "declined" and declined["decision"]["outcome"] == "declined"
        run("convert_quotation", 409, id=declined_id, command={**command, "expected_revision": 3})

        expiring_id = str(uuid4())
        run("create_quotation", 201, command={**create, "id": expiring_id})
        expiring = issue(expiring_id, 1, 3)
        until = monotonic() + 10
        while True:
            expired = run("read_quotation", 200, id=expiring_id)
            if expired["status"] == "expired":
                break
            assert monotonic() < until, "quotation never expired"
            sleep(0.2)
        assert expired == {**expiring, "status": "expired"}
        decide(expiring_id, 2, "accepted", 409)
        run("convert_quotation", 409, id=expiring_id, command={**command, "expected_revision": 2})

        accepted = decide(quote_id, 3, "accepted")
        assert accepted["revision"] == 4 and accepted["status"] == "accepted"
        assert accepted["offer"] == issued["offer"] and accepted["decision"]["recorded_by"] == identity.ACTOR
        # The observer also has quotation.convert, but lacks order.draft.create.
        run("convert_quotation", 403, id=quote_id, command=command, actor=observer)
        run("convert_quotation", 409, id=quote_id, command={**command, "expected_revision": 3})

        occupied = str(uuid4())
        ordinary = run("create", 201, command={"id": occupied, **offer})
        assert "source_quotation" not in ordinary
        run("convert_quotation", 409, id=quote_id, command={**command, "order_id": occupied})
        assert run("read_quotation", 200, id=quote_id) == accepted

        start = Barrier(2, timeout=5)

        def convert(lose_reply):
            start.wait()
            return attempt("convert_quotation", (201, 200), id=quote_id, command=command,
                           lose_reply=lose_reply)

        with ThreadPoolExecutor(max_workers=2) as pool:
            (lost_status, lost), (received_status, draft) = list(pool.map(convert, (True, False)))
        assert {lost_status, received_status} == {200, 201}
        sent, lost_body, number_headers = lost
        assert sent == {"method": "POST", "path": f"{QUOTATIONS}/{quote_id}/conversion", "body": command}
        assert lost_body == draft and not number_headers

        alternate_id = str(uuid4())
        run("convert_quotation", 409, id=quote_id,
            command={**command, "command_id": str(uuid4()), "order_id": alternate_id})
        run("read", 404, id=alternate_id)
        run("convert_quotation", 409, id=quote_id, command=command, actor=operator)
        quote = run("read_quotation", 200, id=quote_id)
        order_id = quote["conversion"]["order_id"]
        assert order_id == command["order_id"] and quote["revision"] == 5
        assert quote["offer"] == issued["offer"] and quote["decision"] == accepted["decision"]
        assert run("read", 200, id=order_id, actor=order_observer) == draft
        assert draft["status"] == "draft" and draft["revision"] == 1
        assert draft["line"]["id"] != accepted["offer"]["line"]["id"]
        assert draft["line"] == {**accepted["offer"]["line"], "id": draft["line"]["id"]}
        assert draft["customer"] == accepted["offer"]["customer"] and draft["total"] == "24900.00"
        assert draft["source_quotation"] == {
            "id": quote_id, "quotation_number": issued["quotation_number"], "accepted_revision": 4,
        }
        assert run("directory", 200, filter={"order_id": order_id}) == [
            {"order": draft, "order_number": None},
        ]
        confirmation = {"expected_revision": 1, "command_id": str(uuid4())}
        confirmed = run("confirm", 200, id=order_id, command=confirmation)
        assert confirmed["order_number"] == "SO-00000001"
        assert confirmed["order"]["status"] == "confirmed"
        assert confirmed["order"]["source_quotation"] == draft["source_quotation"]
        assert run("convert_quotation", 200, id=quote_id, command=command) == draft

    # Restart Sales on the same Mongo replica set, with both catalog owners offline.
    with owner_http([args.sales], env) as sales_port:
        assert run("read_quotation", 200, id=quote_id) == quote
        assert run("create_quotation", 200, command=create) == original
        assert run("convert_quotation", 200, id=quote_id, command=command) == draft
        assert run("read", 200, id=order_id) == confirmed["order"]
        assert run("confirm", 200, id=order_id, command=confirmation) == confirmed
        assert run("directory", 200, filter={"order_number": confirmed["order_number"]}) == [confirmed]
        assert run("quotations", 200, 200, 200, actor=observer, limit=1) == sorted(
            [quote, declined, expired], key=lambda item: item["id"],
        )

    print("Sales quotation SDK: snapshots, grants, expiry, concurrent replay, numbered readback and restart passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for path in ("owner-root", "sales", "master-data", "manufacturing", "example"):
        parser.add_argument(f"--{path}", type=lambda value: Path(value).resolve(), required=True)
    args = parser.parse_args()
    root = args.owner_root
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    if hashlib.sha256((root / "Cargo.lock").read_bytes()).hexdigest() != OWNER_LOCK_SHA256:
        parser.error("the pinned owner Cargo.lock does not match")
    sys.path.insert(0, str(root / "tests/integration"))
    import identity_fixture

    with TemporaryDirectory() as scratch, replica_set(("manufacturing",)) as (port, uris, db):
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=3):
                pass
        except OSError:
            parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
        exercise(identity_fixture, args, uris, db, Path(scratch))


if __name__ == "__main__":
    main()
