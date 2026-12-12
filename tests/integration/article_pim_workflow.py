"""Verify the scoped Rust Article clients with Backend #539, MongoDB and private Garage."""

import argparse
from hashlib import sha256
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.parse import urlencode
from uuid import UUID

from article_catalog_workflow import Contract, OPENAPI, run_example, test_owner
from warehouse_workflow import replica_set

OWNER = "429dc7a0f373a97023bf438a94647bad9e1c77c7"
OWNER_LOCK = "947cb1521d7618b9807f2c3417c45126d0fe8abd3499dc71fd1634637cafd4b8"
OWNER_OPENAPI = "b09c94c610d16f14048458c9ed46e6728111aff76935af0a29987874cd9e637e"
STEWARD = "synthetic-article-steward"
CATALOG_READER = "synthetic-article-catalog-reader"
LIMIT = 1024 * 1024


def contract_route(path):
    parts = path.split("/")
    assert parts[:2] == ["", "v1"] and "?" not in path
    if parts[2] == "articles":
        assert str(UUID(parts[3])) == parts[3]
        parts[3] = "{id}"
        if len(parts) >= 6:
            assert str(UUID(parts[5])) == parts[5]
            parts[5] = "{imageId}" if parts[4] == "images" else "{replacementId}"
    return "/".join(parts)


def run_pim(example, scope, contract, port, bearer, **fixture):
    def send(message):
        headers = dict(message["headers"])
        assert len(message["headers"]) == 2 and headers == dict(zip(
            ("X-Erp4us-Tenant", "X-Erp4us-Organization"), scope,
        ))
        headers["Authorization"] = f"Bearer {bearer}"
        if message["opt_in"]:
            name, value = message["opt_in"]
            assert (name, value) == ("X-Erp4us-Classification-Types", "boolean")
            headers[name] = value
        method, path = message["method"], message["path"]
        route = contract_route(path)
        operation = contract.spec["paths"][route][method.lower()]
        query = message["query"] or {}
        payload = message["json"]
        transfer = message["transfer"] or {}
        accept = transfer.get("accept")
        data = None
        if "bytes" in transfer:
            data = bytes(transfer["bytes"])
            headers["Content-Type"] = transfer["content_type"]
            assert payload is None and headers["Content-Type"] in operation["requestBody"]["content"]
            assert len(data) <= LIMIT
        elif payload is not None:
            data = json.dumps(payload).encode()
            headers["Content-Type"] = "application/json"
        headers["Accept"] = ", ".join(accept) if accept else "application/json"
        if query:
            encoded = urlencode({key: json.dumps(val) if isinstance(val, bool) else val
                                 for key, val in query.items()})
            path = f"{path}?{encoded}"
        conn = HTTPConnection("127.0.0.1", port, timeout=15)
        try:
            conn.request(method, path, data, headers)
            response = conn.getresponse()
            status, received = response.status, response.headers
            assert str(status) in operation["responses"], (method, route, status)
            raw = b""
            if status in (200, 201):
                assert received.get("Cache-Control") == "no-store"
                cap = min(LIMIT, transfer.get("max_bytes", LIMIT))
                raw = response.read(cap + 1)
                assert 0 < len(raw) <= cap
                if accept:
                    assert received.get_content_type() in accept
                    assert received.get_content_type() in operation["responses"]["200"]["content"]
                    assert received.get("X-Content-Type-Options") == "nosniff"
                else:
                    outgoing = {"method": method, "query": query}
                    if payload is not None:
                        outgoing["body"] = payload
                    contract.exchange(route, outgoing, status, received, json.loads(raw))
            return {"status": status, "location": received.get("Location"), "bytes": list(raw)}
        finally:
            conn.close()

    code, display = run_example(example, scope, [], send, initial=fixture, max_exchanges=50)
    assert code == 0, display


def classified_seed(owner, call):
    attribute = None

    class Capture:
        def ok(self, status, method, path, body=None, **options):
            nonlocal attribute
            if path.startswith("/v1/classification/attributes/"):
                attribute = path.rsplit("/", 1)[-1]
            return call.ok(status, method, path, body, **options)

        def __call__(self, *args, **options):
            return call(*args, **options)

    return owner.classified_checks(Capture()), attribute


def exercise(root, master_data, example, catalog_example):
    sys.path.insert(0, str(root / "tests/integration"))
    import article_pim as owner
    import identity_fixture as identity
    from fixture_s3 import fixture_s3

    owner.BINARY = master_data
    contract = Contract(root, OWNER)
    with TemporaryDirectory() as directory:
        identity.DIRECTORY = Path(directory) / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.initialize()
        scope = identity.TENANT, identity.ORGANIZATION
        steward = identity.token(subject=STEWARD)
        png = list(owner.png())
        with replica_set() as (_, uris, db):
            uri = uris["master_data"]
            with fixture_s3() as s3, owner.master_data(uri, directory, s3) as port:
                call = owner.Client(port)
                class_id, attribute_id = classified_seed(owner, call)
                run_pim(example, scope, contract, port, steward, scenario="write",
                        class_id=class_id, attribute_id=attribute_id, png=png)
                article = call.ok(200, "GET", "/v1/articles:find-by-sku?sku=SDK-PIM-OLD")["id"]
                images = call.ok(200, "GET", f"/v1/articles/{article}/images")
                image, = (row["id"] for row in images["items"])
                for selected, subject, foreign in (
                    (scope, CATALOG_READER, False),
                    ((scope[0], identity.OTHER_ORGANIZATION), STEWARD, True),
                    ((identity.OTHER_TENANT, scope[1]), STEWARD, False),
                ):
                    run_pim(example, selected, contract, port, identity.token(subject=subject),
                            scenario="denied", article=article, image=image,
                            foreign=foreign, policy_only=subject == CATALOG_READER)

            # Reproduce the persisted shape of an original uploaded before
            # thumbnails existed; the original image metadata is retained.
            selector = json.dumps({"_id": image, "article_id": article,
                                   "tenant_id": scope[0], "organization_id": scope[1]})
            db(f'const result = dbi.article_images.updateOne({selector}, {{$unset: {{thumbnail: ""}}}});'
               'if (result.modifiedCount !== 1) throw Error("missing legacy image fixture");',
               "master_data")
            with owner.master_data(uri, directory, log="no-storage.log") as port:
                run_pim(example, scope, contract, port, steward, scenario="no_storage", png=png)
                test_owner(root, port, catalog_example, revision=OWNER)

    print("Pinned Rust PIM and legacy catalog workflows passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--master-data", type=Path, required=True)
    parser.add_argument("--example", type=Path, required=True)
    parser.add_argument("--catalog-example", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    assert head == OWNER, f"expected Backend at {OWNER}"
    subprocess.run(["git", "-C", root, "diff", "--exit-code", "HEAD"], check=True, stdout=subprocess.DEVNULL)
    assert sha256((root / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK
    assert sha256((root / OPENAPI).read_bytes()).hexdigest() == OWNER_OPENAPI
    exercise(root, args.master_data.resolve(), args.example.resolve(), args.catalog_example.resolve())


if __name__ == "__main__":
    main()
