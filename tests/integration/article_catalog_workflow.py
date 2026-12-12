"""Drive the SDK catalog example against a disposable loopback Master Data #523."""

import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import sys
from tempfile import TemporaryFile
from urllib.parse import urlencode
from uuid import uuid4

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

OWNER = "a1530dae840a4179a56f95d75068d1a50d22074a"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
BASE = "https://example.invalid/"
TEXT = "/v1/articles:search-page"
CLASSIFIED = "/v1/classification/classes/{id}/revisions/{revision}/articles:search"
REGISTER = "/v1/articles:register"
DETAIL = "/v1/articles/{id}"


class Contract:
    def __init__(self, owner_root):
        def blob(path):
            return subprocess.check_output(
                ["git", "-C", owner_root, "show", f"{OWNER}:{path}"], timeout=10,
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


def run_example(args, send):
    command = [
        "cargo", "run", "--quiet", "--locked", "-p", "erp4us-article-catalog",
        "--example", "catalog_workflow", "--", *args,
    ]
    # Keep display output separate from the protocol without pipe backpressure.
    with TemporaryFile(mode="w+") as display, subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=display, text=True,
    ) as consumer:
        try:
            for _ in range(20):
                ready, _, _ = select.select([consumer.stdout], [], [], 90)
                assert ready, "Rust workflow did not produce its next request"
                line = consumer.stdout.readline()
                if not line:
                    break
                status, body = send(json.loads(line))
                consumer.stdin.write(json.dumps({"status": status, "body": body}) + "\n")
                consumer.stdin.flush()
            else:
                raise AssertionError("Rust workflow did not finish")
            remaining, _ = consumer.communicate(timeout=10)
            assert not remaining
            display.seek(0)
            return consumer.returncode, display.read()
        finally:
            if consumer.poll() is None:
                consumer.kill()


def verify(owner_root, request, exercise, token, reader_subject, foreign_scope, *, mongo=None):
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
    exercise(seed, mongo=mongo)
    class_path, first = class_search
    segments = class_path.split("/")
    thread, material, _ = first["criteria"]
    reader = token(subject=reader_subject)
    writer = token()
    contract = Contract(owner_root)
    text = sorted((row for row in articles.values() if row["name"].endswith(" bolt")),
                  key=lambda row: (row["name"], row["sku"]))
    facets = [row for row in text if row["name"] == "Standard brass bolt" or row["sku"].endswith("-BRASS")]
    assert len(text) > 128 and len(facets) == 129
    collision, = (row for row in articles.values() if row["name"] in articles)
    exact = articles[collision["name"]]
    sku = f"SDK-{uuid4().hex[:12].upper()}"

    def workflow(query, expected_text, expected_facets, edit=(), *, failure=None):
        paging = {TEXT: [], class_path: []}
        cursors = {}
        detail_reads = []
        created = None
        renamed = None

        def send(outgoing):
            nonlocal created, renamed
            path, method = outgoing["path"], outgoing["method"]
            query_string = urlencode(outgoing.get("query", {}))
            payload = outgoing.get("body")
            data = json.dumps(payload).encode() if payload is not None else None
            options = {}
            expected_status = 201 if path == REGISTER else 200
            if failure and path == TEXT:
                expected_status = failure[0]
            if expected_status == 403:
                options["scope"] = foreign_scope
            opt_in = outgoing.get("opt_in_header")
            if opt_in:
                options["extra_headers"] = dict([opt_in])
            write = path == REGISTER or path.endswith("/rename")
            status, headers, body = request(
                path + (f"?{query_string}" if query_string else ""), data, method=method,
                bearer=writer if write else reader, **options,
            )
            routes = {class_path: CLASSIFIED, TEXT: TEXT, REGISTER: REGISTER, "/v1/articles": "/v1/articles"}
            route = routes.get(path, DETAIL + "/rename" if write else DETAIL)
            contract.exchange(route, outgoing, status, headers, body)
            assert status == expected_status
            if path in paging and status == 200:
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
                assert headers["Location"] == f"/v1/articles/{body['id']}"
            elif write:
                assert path == f"/v1/articles/{created['id']}/rename"
                assert detail_reads[-1] == created
                assert payload == {"expectedRevision": detail_reads[-1]["revision"], "name": edit[2]}
                renamed = body
                stale_status, stale_headers, stale = request(path, data, method="POST", bearer=writer)
                assert stale_status == 409
                contract.exchange(route, outgoing, stale_status, stale_headers, stale)
            return status, body

        code, displayed = run_example(
            [segments[4], segments[6], query, thread["attribute_id"], thread["value"],
             material["attribute_id"], "Brass", *edit], send,
        )
        if failure:
            assert code == 1 and failure[1] in displayed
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
            assert created["sku"] == sku and created["name"] == edit[1] and created["revision"] == 1
            assert detail_reads[-1] == renamed
            assert renamed["sku"] == sku and renamed["name"] == edit[2] and renamed["revision"] == 2
            assert f"Readback: {sku} r2" in displayed

    workflow("bol", text, facets, (sku, "Synthetic conveyor motor", "Synthetic roller motor"))
    workflow(exact["sku"].lower(), [exact, collision], [exact, collision])
    workflow("hydraulic pump", [], [])
    workflow("bol", [], [], failure=(403, "denied the request in the selected scope"))
    workflow("one two three four five six seven eight nine", [], [],
             failure=(422, "rejected the request values"))
    print(f"Rust workflow: {len(text)} text and {len(facets)} classified matches; "
          "exact SKU first, empty result, scope denial, validation, detail and create/rename/readback passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner_root", type=Path)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--fixture-identity-dir", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")

    os.environ["ERP4US_TEST_ENV_FILE"] = os.devnull
    os.environ["ERP4US_PORT"] = str(args.port)
    os.environ["ERP4US_TEST_IDENTITY_DIR"] = str(args.fixture_identity_dir.resolve())
    sys.path.insert(0, str(root / "tests/integration"))
    from classified_article_search import exercise
    from article_classification import CATALOG_READER
    from identity_fixture import EXTERNAL_ORGANIZATION, TENANT, token
    from smoke import request, wait_until_ready

    wait_until_ready()
    verify(root, request, exercise, token, CATALOG_READER, (TENANT, EXTERNAL_ORGANIZATION))


if __name__ == "__main__":
    main()
