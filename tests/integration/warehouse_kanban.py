"""Verify the Warehouse SDK's 1000 EA refill against pinned Inventory #582."""

import argparse
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import tomllib
from urllib.parse import parse_qs, urlsplit

from async_owner_reads import registry_packages
from consumer import FULL_SHA, SDK_URL, SDK_VERSION, backend_blob, command, require, sdk_source
from warehouse_reconciliation import OwnerContract
from warehouse_workflow import ERRORS, exchange, owner_http, replica_set, run_example

OWNER = "944cc33be3d5e45296bea782d0167e95354b8818"
OWNER_LOCK = "76d43016f755f8889fe1a5126c591b8e76a18909072206ea132fe43fbe233a4b"
OPENAPI_SHA256 = "bafc8ab3d574748ddaba38fd1d5910aabd48b9d22784dec19a6e7739a65dff52"
OWNER_FIXTURE = "contracts/examples/inventory/managed-kanban-v1.json"
SDK = Path(__file__).resolve().parents[2]
SDK_FIXTURE = SDK / "crates/erp4us-warehouse/tests/fixtures/managed-kanban-v1.json"
POINTS = "/v1/inventory/kanban/replenishment-points"
REQUESTS = "/v1/inventory/kanban/requests"
WRITER = "synthetic-writer"


class KanbanContract(OwnerContract):
    def __init__(self, owner_root):
        super().__init__(owner_root, revision=OWNER, digest=OPENAPI_SHA256)
        original = subprocess.check_output(["git", "-C", owner_root, "show", f"{OWNER}:{OWNER_FIXTURE}"])
        assert SDK_FIXTURE.read_bytes() == original, "SDK fixture differs from owner's pinned example"
        fixture = json.loads(original)
        for field, schema in (("setup", "KanbanSetup"), ("signal", "KanbanSignal"),
                              ("fulfill", "KanbanFulfill"), ("completed", "KanbanRequest")):
            self.validate(fixture[field], {"$ref": f"#/components/schemas/{schema}"})
        self.terms = fixture["setup"]["terms"]

    def exchange(self, request, reply):
        path = request["path"]
        if path.startswith(POINTS + "/"):
            route, identifier = POINTS + "/{point_id}", path.split("/")[-1]
        elif path.startswith(REQUESTS + "/"):
            identifier, *suffix = path.removeprefix(REQUESTS + "/").split("/")
            route = "/".join([REQUESTS, "{request_id}", *suffix])
        else:
            assert path == REQUESTS
            route, identifier = path, None
        if identifier is not None:
            self.validate(identifier, {"$ref": "#/components/schemas/CanonicalId"})
        operation = self.spec["paths"][route][request["method"].lower()]
        if "requestBody" in operation:
            self.validate(request["body"], operation["requestBody"]["content"]["application/json"]["schema"])
        else:
            assert "body" not in request
        query_schemas = {p["name"]: p["schema"] for p in operation.get("parameters", []) if p.get("in") == "query"}
        for name, value in request.get("query", {}).items():
            self.validate(value, query_schemas[name])
        self.validate_response(operation, reply)
        if reply["status"] in (401, 403, 404, 409):
            assert not reply["body"], "Kanban owner failure carries no problem code"


def build_consumer(owner, revision, root):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock differs from the Git pin")
    owner_lock = backend_blob(owner, OWNER, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == OWNER_LOCK, "Inventory lock digest mismatch")
    before = tomllib.loads(owner_lock.decode())
    versions = {pkg["name"]: pkg["version"] for pkg in before["package"]}
    (root / "Cargo.toml").write_text(f"""
[package]
name = "warehouse-kanban-proof"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
erp4us-owner-http = {{ git = "{SDK_URL}", rev = "{revision}", version = "{SDK_VERSION}", features = ["hyper-transport"] }}
erp4us-warehouse = {{ git = "{SDK_URL}", rev = "{revision}", version = "{SDK_VERSION}" }}
serde = {{ version = "={versions['serde']}", features = ["derive"] }}
serde_json = "={versions['serde_json']}"
tokio = {{ version = "={versions['tokio']}", features = ["rt", "net", "time"] }}
uuid = "={versions['uuid']}"
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(owner_lock)
    (root / "rust-toolchain.toml").write_bytes(backend_blob(owner, OWNER, "rust-toolchain.toml"))
    (root / "src").mkdir()
    shutil.copyfile(Path(__file__).with_name("warehouse_kanban_client.rs"), root / "src/main.rs")
    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True)
    reconciled = lock.read_bytes()
    after = tomllib.loads(reconciled.decode())
    require(registry_packages(after) <= registry_packages(before), "Unexpected owner registry lock drift")
    pins = {(name, sdk_source(revision)) for name in ("erp4us-warehouse", "erp4us-owner-http")}
    require({(p["name"], p["source"]) for p in after["package"] if p.get("source", "").startswith("git+")}
            == pins, "Unexpected Git packages in Kanban consumer lock")
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1", cwd=root, capture=True))
    require({(p["name"], p["source"]) for p in metadata["packages"] if p["name"].startswith("erp4us-")}
            == pins, "Locked metadata did not resolve the exact SDK revision")
    output = command("cargo", "build", "--locked", "--message-format", "json", cwd=root, capture=True)
    executable, = (message["executable"] for message in map(json.loads, output.splitlines())
                   if message.get("reason") == "compiler-artifact" and message.get("executable"))
    print(f"Built Kanban consumer from SDK {revision}; lock SHA-256 {sha256(reconciled).hexdigest()}.", flush=True)
    return Path(executable), reconciled


def run_async(example, port, scope, bearer, action, *, expected, drop_commit=False, observe=None, **options):
    """Observe actual Hyper requests and optionally lose a committed owner reply."""
    tenant, organization = scope
    bearer = bearer or "synthetic-invalid-token"
    selectors = {"X-Erp4us-Tenant": tenant, "X-Erp4us-Organization": organization}
    replies = []

    class Relay(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            for name, value in (selectors | {"Authorization": f"Bearer {bearer}"}).items():
                assert self.headers.get_all(name) == [value], f"unexpected {name} framing"
            target = urlsplit(self.path)
            parameters = parse_qs(target.query, keep_blank_values=True, strict_parsing=True)
            assert all(len(values) == 1 for values in parameters.values())
            query = {key: values[0] for key, values in parameters.items()}
            outgoing = {"method": self.command, "path": target.path}
            if query:
                if "limit" in query:
                    query["limit"] = int(query["limit"])
                outgoing["query"] = query
            size = int(self.headers.get("Content-Length", "0"))
            assert 0 <= size <= 1024
            if self.command != "GET":
                assert self.headers.get_all("Content-Type") == ["application/json"] and size > 0
                outgoing["body"] = json.loads(self.rfile.read(size))
            else:
                assert size == 0
            reply = exchange(port, outgoing, selectors, bearer, raw_body=True,
                             response_headers=("Content-Type", "Cache-Control"))
            replies.append(reply)
            if observe is not None:
                observe(outgoing, reply)
            if drop_commit:
                return
            self.send_response(reply["status"])
            for name, values in reply["headers"].items():
                for value in values:
                    self.send_header(name, value)
            body = reply["body"].encode("utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        do_GET = do_POST = do_PUT = forward

    with HTTPServer(("127.0.0.1", 0), Relay) as relay:
        worker = Thread(target=relay.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        try:
            result = subprocess.run([example], input=json.dumps({
                "scope": {"tenant_id": tenant, "organization_id": organization},
                "address": f"127.0.0.1:{relay.server_port}",
                "bearer": f"Bearer {bearer}",
                "action": action,
                **options,
            }), text=True, capture_output=True, timeout=30)
        finally:
            relay.shutdown()
            worker.join()
    assert [reply["status"] for reply in replies] == expected, action
    if drop_commit:
        assert expected == [201] and result.returncode == 1 and not result.stdout
        assert result.stderr == "warehouse Kanban outcome uncertain: warehouse transport failed\n"
        return json.loads(replies[0]["body"])
    if error := ERRORS.get(expected[-1]):
        assert result.returncode == 1 and not result.stdout
        assert result.stderr == f"warehouse owner: {error}\n"
        return None
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout)


def exercise(example, inventory, owner, contract, uris, db, async_example=None):
    identity = owner.identity
    scope = identity.TENANT, identity.ORGANIZATION
    foreign_scopes = [(identity.TENANT, identity.OTHER_ORGANIZATION),
                      (identity.OTHER_TENANT, identity.ORGANIZATION)]
    with TemporaryDirectory() as directory:
        env, fulfiller = owner.configure_auth(directory, {
            **os.environ, "INVENTORY_MONGO_URI": uris["inventory"],
            "INVENTORY_WAREHOUSE_ID": owner.new_id(),
        })
        subprocess.run([inventory, "provision-warehouse"], env=env, check=True, timeout=35)
        wire = []

        def observe(request, reply):
            contract.exchange(request, reply)
            wire.append(request)

        def run(action, *expected, subject=owner.OPERATOR, selected=scope, kanban=True, **options):
            bearer = identity.token(subject=subject) if subject else None
            # The movement journal continues to use the existing synchronous
            # client; the async slice returns its linked movement ID.
            runner, executable = ((run_async, async_example)
                                  if async_example and action != "extended_journal" else (run_example, example))
            return runner(executable, port, selected, bearer, action, expected=list(expected or (200,)),
                          observe=observe if kanban else None, **options)

        def setup(command, *expected, subject=WRITER):
            return run("setup_kanban_point", *expected, subject=subject, point_id=point, command=command)

        def signal(command, *expected, subject=WRITER, **options):
            return run("signal_kanban_empty", *expected, subject=subject, command=command, **options)

        def fulfill(command, *expected, **options):
            return run("fulfill_kanban_request", *expected, request_id=request_id, command=command, **options)

        def stock(position):
            return run("stock_for_count", warehouse_id=position["warehouse_id"], kanban=False,
                       position={"sku": terms["sku"], "revision": terms["revision"],
                                 "location_id": position["location_id"]})

        with owner_http([inventory, "serve"], env) as port:
            central = owner.warehouse(port, "KANBAN-CENTRAL")
            source = owner.bin_at(port, central, "BULK", 1)
            owner.bin_at(port, central, "SECOND", 2)  # Make source and destination layout revisions distinct.
            destination = owner.bin_at(port, owner.warehouse(port, "KANBAN-LINE"), "LINE", 1)
            owner.seed_stock(port, source, db, "")
            owner.hold(port, source, "200")
            terms = contract.terms | {"source": source, "destination": destination}
            point, request_id = owner.new_id(), owner.new_id()
            configuration = {"expected_revision": 0, "active": True, "terms": terms}
            setup(configuration, 403, subject=owner.READER)
            created = setup(configuration, 201)
            assert wire[-1] == {"method": "PUT", "path": f"{POINTS}/{point}", "body": configuration}
            assert created["revision"] == 1 and created["terms"] == terms and created["configured_by"] == identity.ACTOR
            assert run("kanban_point", point_id=point) == created
            setup(configuration, 409)

            first = {"point_id": point, "request_id": request_id, "expected_point_revision": created["revision"]}
            second = first | {"request_id": owner.new_id()}
            before = stock(source)
            signal(first, 401, subject=None)
            signal(first, 403, subject=owner.READER)
            outstanding = signal(first, 201, drop_commit=True)
            assert wire[-1] == {"method": "POST", "path": REQUESTS, "body": first}
            assert run("kanban_request", request_id=request_id) == outstanding
            assert signal(first, 200) == {"outcome": "replayed", "result": outstanding}
            assert outstanding["terms"] == terms and outstanding["signaled_by"] == identity.ACTOR
            assert outstanding["status"] == "outstanding" and outstanding["completion"] is None
            assert stock(source) == before
            signal(first | {"expected_point_revision": 2}, 409)
            assert signal(second, 201)["outcome"] == "committed"
            for other_scope in foreign_scopes:
                run("kanban_request", 404, selected=other_scope, request_id=request_id)
                run("kanban_request", 403, subject=owner.READER, selected=other_scope, request_id=request_id)

            filters = {"point_id": point, "status": "outstanding", "limit": 1}
            listing = run("kanban_requests", 200, 200, **filters)
            assert listing["has_more"] is False
            assert [row["request_id"] for row in listing["rows"]] == sorted([request_id, second["request_id"]])
            assert wire[-2:] == [
                {"method": "GET", "path": REQUESTS, "query": filters},
                {"method": "GET", "path": REQUESTS, "query": filters | {"after": listing["rows"][0]["request_id"]}},
            ]

            empty = stock(destination)
            assert empty["total"] is None and "count_snapshot" not in empty
            location = run("location", kanban=False, subject="synthetic-admission-operator", **destination)
            assert location["active"]
            snapshots = {
                "source_snapshot": before["count_snapshot"],
                "destination_snapshot": {"warehouse_revision": location["warehouse_revision"], "stock_revision": 0},
            }
            for other_scope in foreign_scopes:
                fulfill(snapshots, 404, selected=other_scope)
            fulfill(snapshots, 403, subject=WRITER)
            stale = snapshots | {"source_snapshot": snapshots["source_snapshot"] | {"stock_revision": 0}}
            fulfill(stale, 409)
            assert run("kanban_request", request_id=request_id) == outstanding
            disabled = configuration | {"expected_revision": 1, "active": False}
            assert not setup(disabled, 200)["active"]
            fulfill(snapshots, 409)
            edited = configuration | {"expected_revision": 2, "terms": terms | {"container_quantity": "700"}}
            assert setup(edited, 200)["revision"] == 3

            completed = fulfill(snapshots, 201, drop_commit=True)
            assert wire[-1] == {"method": "PUT", "path": f"{REQUESTS}/{request_id}/fulfillment", "body": snapshots}
            assert completed["terms"] == terms and completed["point_revision"] == 1
            assert completed["completion"]["fulfilled_by"] == fulfiller
            assert run("kanban_request", request_id=request_id) == completed

        with owner_http([inventory, "serve"], env) as port:
            assert fulfill(snapshots) == {"outcome": "replayed", "result": completed}
            assert signal(first, 200) == {"outcome": "replayed", "result": completed}
            fulfill(snapshots, 409, subject=owner.OTHER_ACTOR)
            fulfill(stale, 409)
            assert run("kanban_request", request_id=request_id) == completed
            assert run("kanban_requests", point_id=point, status="completed") == {
                "rows": [completed], "has_more": False,
            }
            movement = completed["completion"]["movement_id"]
            reference = f"kanban:{request_id}"
            for position, kind, delta in (
                (source, "location-transfer", "-1000"),
                (destination, "location-transfer-receipt", "1000"),
            ):
                journal = run("extended_journal", warehouse_id=position["warehouse_id"], kanban=False)
                row, = [entry for entry in journal if entry["references"].get("business_reference") == reference]
                assert row["references"]["movement_id"] == movement and row["actor"] == fulfiller
                assert (row["kind"], row["warehouse_delta"], row["quantity"]) == (kind, delta, "1000")
                assert row["source"] == source and row["destination"] == destination
                assert row["item"] == {"sku": terms["sku"], "revision": terms["revision"]}
            assert stock(source)["total"] == owner.quantities(800, 200)
            assert stock(destination)["total"] == owner.quantities(1000)
    print(f"{'Async' if async_example else 'Synchronous'} Kanban SDK refill passed: "
          "pinned wire, denied/stale/conflicting writes, scoped paging, "
          "1000 EA transfer, exact retries and linked journal pair after restart.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--inventory", type=Path)
    parser.add_argument("--example", type=Path)
    parser.add_argument("--fixtures-only", action="store_true")
    parser.add_argument("--sdk-revision", help="Build and exercise the async consumer at this exact SDK Git SHA")
    parser.add_argument("--consumer-build-only", action="store_true")
    args = parser.parse_args()
    root = args.owner_root.resolve()
    contract = KanbanContract(root)
    print(f"Verified Kanban example and OpenAPI at {OWNER}.")
    if args.fixtures_only:
        return
    if args.consumer_build_only and not args.sdk_revision:
        parser.error("--consumer-build-only requires --sdk-revision")
    if not args.consumer_build_only and (args.inventory is None or args.example is None):
        parser.error("--inventory and --example are required for the live rehearsal")
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    sys.path.insert(0, str(root / "tests/integration"))
    import inventory_kanban as owner

    with TemporaryDirectory(prefix="warehouse-kanban-proof-") as directory:
        consumer = Path(directory)
        if args.sdk_revision:
            async_example, lock = build_consumer(root, args.sdk_revision, consumer)
        else:
            async_example = None
        if not args.consumer_build_only:
            with replica_set() as (port, uris, db):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=3):
                        pass
                except OSError:
                    parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
                exercise(args.example.resolve(), args.inventory.resolve(), owner, contract, uris, db, async_example)
        if args.sdk_revision:
            require((consumer / "Cargo.lock").read_bytes() == lock, "Kanban consumer lock changed")
            require((SDK / "Cargo.lock").read_bytes() == backend_blob(SDK, args.sdk_revision, "Cargo.lock"),
                    "SDK lock changed during verification")


if __name__ == "__main__":
    main()
