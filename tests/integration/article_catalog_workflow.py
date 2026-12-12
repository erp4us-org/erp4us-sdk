"""Drive the SDK catalog example against a disposable loopback Master Data #523."""

import argparse
from hashlib import sha256
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory, TemporaryFile
from urllib.parse import urlencode
from uuid import UUID, uuid4

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

from warehouse_workflow import owner_http, replica_set

OWNER = "a1530dae840a4179a56f95d75068d1a50d22074a"
OWNER_LOCK = "ad8c820068378d5e02a0aac4ba12552bdee7e9d63064ca891c81462d41e0759b"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
BASE = "https://example.invalid/"
BROWSE = "/v1/articles"
TEXT = "/v1/articles:search-page"
CLASSIFIED = "/v1/classification/classes/{id}/revisions/{revision}/articles:search"
REGISTER = "/v1/articles:register"
DETAIL = "/v1/articles/{id}"


class Contract:
    def __init__(self, owner_root, revision=OWNER):
        def blob(path):
            return subprocess.check_output(
                ["git", "-C", owner_root, "show", f"{revision}:{path}"], timeout=10,
            )

        self.spec = yaml.safe_load(blob(OPENAPI))
        resources = {OPENAPI: self.spec}
        for schema in ("article-v1", "article-page-v1", "article-name-matches-v1",
                       "register-article-v1", "rename-article-v1"):
            path = f"contracts/schemas/{schema}.json"
            resources[path] = json.loads(blob(path))
        self.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(schema)) for path, schema in resources.items()
        )

    def validate(self, pointer, value):
        Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}#{pointer}"},
            registry=self.registry, format_checker=FormatChecker(),
        ).validate(value)

    def exchange(self, route, outgoing, status, headers, body):
        method = outgoing["method"].lower()
        operation = self.spec["paths"][route][method]
        pointer = f"/paths/{route.replace('/', '~1')}/{method}"
        if "body" in outgoing:
            self.validate(f"{pointer}/requestBody/content/application~1json/schema", outgoing["body"])
        for name, value in outgoing.get("query", {}).items():
            index, = (i for i, parameter in enumerate(operation["parameters"])
                      if parameter.get("name") == name and parameter["in"] == "query")
            self.validate(f"{pointer}/parameters/{index}/schema", value)
        response = operation["responses"][str(status)]
        response_pointer = response.get("$ref", f"#{pointer}/responses/{status}").removeprefix("#")
        media = headers.get_content_type().replace("/", "~1").replace("+", "%2B")
        self.validate(f"{response_pointer}/content/{media}/schema", body)


def run_example(example, scope, args, send, *, initial=None, max_exchanges=20):
    command = [example, *args] if example else [
        "cargo", "run", "--quiet", "--locked", "-p", "erp4us-article-catalog",
        "--example", "catalog_workflow", "--", *args,
    ]
    # Keep display output separate from the protocol without pipe backpressure.
    with TemporaryFile(mode="w+") as display, subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=display, text=True,
    ) as consumer:
        try:
            selectors = dict(zip(("tenant_id", "organization_id"), scope))
            consumer.stdin.write(json.dumps({**(initial or {}), **selectors}) + "\n")
            consumer.stdin.flush()
            for _ in range(max_exchanges):
                ready, _, _ = select.select([consumer.stdout], [], [], 90)
                assert ready, "Rust workflow did not produce its next request"
                line = consumer.stdout.readline()
                if not line:
                    break
                reply = send(json.loads(line))
                if reply is None:
                    # The owner committed but the adapter lost its reply.
                    consumer.stdin.close()
                    assert consumer.wait(timeout=10) == 1
                    assert not consumer.stdout.read()
                    break
                consumer.stdin.write(json.dumps(reply) + "\n")
                consumer.stdin.flush()
            else:
                raise AssertionError("Rust workflow did not finish")
            code = consumer.wait(timeout=10)
            display.seek(0)
            message = display.read()
            assert code in (0, 1), message
            return code, message
        finally:
            if consumer.poll() is None:
                consumer.kill()


def loopback_request(port, path, data, method, bearer, headers):
    headers = {"Accept": "application/json", **headers, "Authorization": f"Bearer {bearer}"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    conn = HTTPConnection("127.0.0.1", port, timeout=12)
    try:
        conn.request(method, path, data, headers)
        reply = conn.getresponse()
        raw = reply.read(1024 * 1024 + 1)
        assert len(raw) <= 1024 * 1024
        assert reply.getheader("Cache-Control") == "no-store"
        return reply.status, reply.headers, json.loads(raw)
    finally:
        conn.close()


def verify(owner_root, port, example, request, exercise, identity, reader_subject, revision=OWNER):
    articles = {}
    classified = {}
    class_search = None

    def seed(target, data=None, **options):
        nonlocal class_search
        status, headers, body = request(target, data, **options)
        if (target == REGISTER and status == 201) or (target.endswith("/rename") and status == 200):
            articles[body["sku"]] = body
        if status == 200 and target.startswith("/v1/classification/") and target.endswith("/articles:search"):
            if class_search is None:
                class_search = (target, json.loads(data))
            classified.update((row["sku"], row) for row in body["items"])
        return status, headers, body

    # Reuse the pinned owner's live fixture: multiple sorts, ties, exact SKU,
    # mixed typed criteria, denial, and 129 registered/assigned bulk Articles.
    exercise(seed)
    class_path, first = class_search
    segments = class_path.split("/")
    thread, material, _ = first["criteria"]
    scope = identity.TENANT, identity.ORGANIZATION
    reader = identity.token(subject=reader_subject)
    writer = identity.token()
    no_article_read = identity.token(subject="synthetic-classification-reader")
    contract = Contract(owner_root, revision)
    text = sorted((row for row in articles.values() if row["name"].endswith(" bolt")),
                  key=lambda row: (row["name"], row["sku"]))
    facets = [row for row in text if row["name"] == "Standard brass bolt" or row["sku"].endswith("-BRASS")]
    assert len(text) > 128 and len(facets) == 129
    collision, = (row for row in articles.values() if row["name"] in articles)
    exact = articles[collision["name"]]
    def edit_arguments():
        return f"SDK-{uuid4().hex[:12].upper()}", "Synthetic conveyor motor", "Synthetic roller motor"

    def workflow(query, expected_text, expected_facets, edit=(), *,
                 selected=scope, failure=None, lost_reply=False):
        paging = {TEXT: [], class_path: []}
        cursors = {}
        detail_reads = []
        requests = []
        created = None
        renamed = None
        competing = None

        def send(message):
            nonlocal created, renamed, competing
            headers = dict(message["headers"])
            assert len(message["headers"]) == 2 and headers == dict(zip(
                ("X-Erp4us-Tenant", "X-Erp4us-Organization"), selected,
            ))
            outgoing = message["request"]
            path, method = outgoing["path"], outgoing["method"]
            requests.append((method, path))
            write = path == REGISTER or path.endswith("/rename")
            routes = {class_path: CLASSIFIED, TEXT: TEXT, REGISTER: REGISTER, BROWSE: BROWSE}
            route = routes.get(path, DETAIL + "/rename" if write else DETAIL)
            if route.startswith(DETAIL):
                article_id = path.removeprefix(BROWSE + "/").removesuffix("/rename")
                assert str(UUID(article_id)) == article_id
            query_string = urlencode(outgoing.get("query", {}))
            payload = outgoing.get("body")
            data = json.dumps(payload).encode() if payload is not None else None

            expected_status = 201 if path == REGISTER else 200
            bearer = writer if write else reader
            readback = route == DETAIL and renamed is not None
            if failure:
                target, denied, _ = failure
                if target == ("readback" if readback else route):
                    expected_status = denied
                    if write and denied == 403:
                        bearer = reader
                    if readback and denied == 403:
                        bearer = no_article_read
                    if route == DETAIL + "/rename" and denied == 409:
                        # Commit a competing edit after the SDK read its revision.
                        other_write = json.dumps({**payload, "name": "Concurrent edit"}).encode()
                        other_status, _, competing = request(path, other_write, bearer=writer)
                        assert other_status == 200 and competing["revision"] == payload["expectedRevision"] + 1

            assert "opt_in_header" not in outgoing  # These facets do not opt in.
            status, response_headers, body = loopback_request(
                port, path + (f"?{query_string}" if query_string else ""), data, method, bearer, headers,
            )
            assert status == expected_status, (route, status, expected_status)
            contract.exchange(route, outgoing, status, response_headers, body)
            reply = {"status": status, "body": body, "location": response_headers.get("Location")}
            if status not in (200, 201):
                return reply
            if path in paging:
                expected_request = {"query": query, "sort": "name", "limit": 50}
                if path == class_path:
                    expected_request["criteria"] = [thread, {**material, "value": "Brass"}]
                if path in cursors:
                    assert cursors[path] is not None
                    expected_request["after"] = cursors[path]
                assert payload == expected_request
                assert body["truncated"] is False
                cursors[path] = body["next_after"]
                paging[path].extend(body["items"])
            elif route == DETAIL:
                detail_reads.append(body)
            elif path == REGISTER:
                created = body
                assert reply["location"] == f"/v1/articles/{body['id']}"
            elif write:
                assert path == f"/v1/articles/{created['id']}/rename"
                assert detail_reads[-1] == created
                assert payload == {"expectedRevision": detail_reads[-1]["revision"], "name": edit[2]}
                renamed = body
                if lost_reply:
                    return None
            return reply

        code, displayed = run_example(
            example, selected, [segments[4], segments[6], query, thread["attribute_id"], thread["value"],
             material["attribute_id"], "Brass", *edit], send,
        )
        if failure or lost_reply:
            message = "Article write outcome uncertain: Article transport failed" if lost_reply else failure[2]
            assert code == 1 and message in displayed, displayed
            if edit:
                sku = edit[0]
                lookup = f"/v1/articles:find-by-sku?{urlencode({'sku': sku})}"
                status, _, saved = request(lookup, bearer=reader, scope=scope)
                if created is None:
                    assert status == 404 and requests.count(("POST", REGISTER)) == 1
                else:
                    assert status == 200 and saved == (renamed or competing or created)
                    rename_path = f"{BROWSE}/{saved['id']}/rename"
                    assert requests.count(("POST", rename_path)) == 1
                    for foreign in ((scope[0], identity.OTHER_ORGANIZATION),
                                    (identity.OTHER_TENANT, scope[1])):
                        assert request(f"{BROWSE}/{saved['id']}", bearer=reader, scope=foreign)[0] == 404
            elif failure[0] in (BROWSE, TEXT):
                assert "No text matches" not in displayed and not cursors
            return
        assert code == 0, displayed
        assert cursors == {TEXT: None, class_path: None}
        for actual, expected in ((paging[TEXT], expected_text), (paging[class_path], expected_facets)):
            keys = ("id", "sku", "name", "revision")
            assert [tuple(row[k] for k in keys) for row in actual] == [
                tuple(row[k] for k in keys) for row in expected
            ]
        assert all(row["assignment_revision"] == classified[row["sku"]]["assignment_revision"]
                   for row in paging[class_path])
        first_result = next(iter(expected_facets or expected_text), None)
        if first_result:
            assert detail_reads[0]["id"] == first_result["id"]
        else:
            assert not detail_reads and "No text matches." in displayed and "No combined facet matches." in displayed
        if edit:
            sku = edit[0]
            assert created["sku"] == sku and created["name"] == edit[1] and created["revision"] == 1
            assert detail_reads[-1] == renamed
            assert renamed["sku"] == sku and renamed["name"] == edit[2] and renamed["revision"] == 2
            assert f"Readback: {sku} r2" in displayed

    workflow("bol", text, facets, edit_arguments())
    workflow(exact["sku"].lower(), [exact, collision], [exact, collision])
    workflow("hydraulic pump", [], [])
    workflow("bol", [], [], selected=(scope[0], identity.EXTERNAL_ORGANIZATION),
             failure=(BROWSE, 403, "denied the request in the selected scope"))
    workflow("bol", [], [], selected=(identity.OTHER_TENANT, scope[1]),
             failure=(CLASSIFIED, 404, "was not found in the selected scope"))
    workflow("one two three four five six seven eight nine", [], [],
             failure=(TEXT, 422, "rejected the request values"))
    for route, status, message in (
        (REGISTER, 403, "denied the request in the selected scope"),
        (DETAIL + "/rename", 403, "denied the request in the selected scope"),
        (DETAIL + "/rename", 409, "write conflicted; read back"),
        ("readback", 403, "Rename acknowledged; readback failed"),
    ):
        workflow("bol", text, facets, edit_arguments(), failure=(route, status, message))
    workflow("bol", text, facets, edit_arguments(), lost_reply=True)
    print(f"Rust workflow: {len(text)} text and {len(facets)} classified matches; "
          "pagination, exact SKU first, empty result, role/scope denials, validation, "
          "stale rename, lost write reply and readback passed")


def test_owner(root, port, example, revision=OWNER):
    # The pinned fixture only talks to loopback. Prevent it loading .env.
    os.environ["ERP4US_TEST_ENV_FILE"] = os.devnull
    os.environ["ERP4US_PORT"] = str(port)
    from classified_article_search import exercise
    from article_classification import CATALOG_READER
    import identity_fixture
    from smoke import request, wait_until_ready

    wait_until_ready()
    verify(root, port, example, request, exercise, identity_fixture, CATALOG_READER, revision)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner_root", type=Path)
    parser.add_argument("--port", type=int)
    parser.add_argument("--fixture-identity-dir", type=Path)
    parser.add_argument("--master-data", type=Path, help="start this locked build with disposable MongoDB")
    parser.add_argument("--example", type=Path, help="use a prebuilt locked catalog_workflow example")
    args = parser.parse_args()
    if args.master_data:
        if args.port is not None or args.fixture_identity_dir:
            parser.error("--master-data manages its own port and synthetic identity")
    elif args.port is None or not args.fixture_identity_dir:
        parser.error("supply --master-data or both --port and --fixture-identity-dir")

    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    assert sha256((root / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK
    sys.path.insert(0, str(root / "tests/integration"))
    example = args.example.resolve() if args.example else None
    if args.master_data is None:
        os.environ["ERP4US_TEST_IDENTITY_DIR"] = str(args.fixture_identity_dir.resolve())
        test_owner(root, args.port, example)
        return

    with TemporaryDirectory() as directory:
        identity = Path(directory) / "identity"
        os.environ["ERP4US_TEST_IDENTITY_DIR"] = str(identity)
        from identity_fixture import initialize

        initialize()
        with replica_set() as (mongo_port, uris, _):
            try:
                with socket.create_connection(("127.0.0.1", mongo_port), timeout=3):
                    pass
            except OSError:
                parser.error("the Docker-published Mongo fixture port is unreachable on the runner's loopback")
            env = {
                **os.environ,
                "ERP4US_IDENTITY_POLICY": str(identity / "identity-policy.json"),
                "ERP4US_ISSUER_JWKS": str(identity / "issuer-jwks.json"),
                "MASTER_DATA_MONGODB_URI": uris["master_data"],
            }
            with owner_http([args.master_data.resolve()], env) as port:
                test_owner(root, port, example)


if __name__ == "__main__":
    main()
