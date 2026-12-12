"""Verify the Rust workflow against a disposable loopback Master Data #525."""

import argparse
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys
from tempfile import TemporaryFile
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import HTTPRedirectHandler, Request, build_opener

import yaml
from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "contracts"))
from pinned_owner import verified_blobs

OWNER = "8b5351a7900d542a41fc4c6503615ba8a8aa1f6e"
OPENAPI = "contracts/openapi/master-data-v1.yaml"
DIGESTS = {
    OPENAPI: "0b28b85cee1530f78494c59ac9c6951afef2ee8f761cc90dde8d0db8afa49025",
    "contracts/schemas/assign-partner-role-v1.json": "061c836a22cd332fba5255733ddcb2d45a44df6c495600c58445451df0a86ae0",
    "contracts/schemas/partner-addresses-v1.json": "a11f159f9ef06bfb3206c7b5aa6e1066301d0c6a656be8bf31361bb1740a9ca9",
    "contracts/schemas/partner-profile-v1.json": "f66f4183291afc57c2f560e6b0942bb065906e54f6b2ffe9aa9c4e13cb99e6a8",
    "contracts/schemas/partner-v1.json": "e8475018a42848bdafe500e783bc8fc923d4c71569b70e3c038767d717a28938",
    "contracts/schemas/register-partner-v1.json": "b4ef532c90958e2b4f099e9bc35d711bd99b5509f665b95c0165024eb64d5520",
    "contracts/schemas/set-partner-addresses-v1.json": "05ef27d24fb89f413c4a6b6642f8299254387b03d4eb7faa43367596f318e066",
    "contracts/schemas/update-partner-details-v1.json": "18687ae51dca177b67530d2125a257f7f6e28064ad129386766809a7d322546d",
}
BASE = "https://example.invalid/"
LIST = "/v1/partners"
REGISTER = "/v1/partners:register"
PATH_ID = re.compile(r"(?<=/v1/partners/)[0-9a-f-]{36}(?=/|$)")


class Contract:
    def __init__(self, owner_root):
        blobs = verified_blobs(owner_root, OWNER, DIGESTS)
        self.spec = yaml.safe_load(blobs.pop(OPENAPI))
        resources = {OPENAPI: self.spec, **{path: json.loads(raw) for path, raw in blobs.items()}}
        self.registry = Registry().with_resources(
            (BASE + path, DRAFT202012.create_resource(schema)) for path, schema in resources.items()
        )

    def validate(self, pointer, value):
        Draft202012Validator(
            {"$ref": f"{BASE}{OPENAPI}#{pointer}"},
            registry=self.registry, format_checker=FormatChecker(),
        ).validate(value)

    def check_request(self, outgoing, headers):
        route = PATH_ID.sub("{id}", outgoing["path"])
        method = outgoing["method"].lower()
        path_pointer = f"/paths/{route.replace('/', '~1')}"
        operation_pointer = f"{path_pointer}/{method}"
        path = self.spec["paths"][route]
        operation = path[method]
        query = dict(outgoing.get("query", {}))
        for definition, pointer in ((path, path_pointer), (operation, operation_pointer)):
            for index, parameter in enumerate(definition.get("parameters", [])):
                schema_pointer = f"{pointer}/parameters/{index}"
                if "$ref" in parameter:
                    schema_pointer = parameter["$ref"].removeprefix("#")
                    parameter = self.spec["components"]["parameters"][schema_pointer.rsplit("/", 1)[1]]
                name = parameter["name"]
                if parameter["in"] == "query":
                    if name not in query:
                        assert not parameter.get("required")
                        continue
                    value = query.pop(name)
                elif parameter["in"] == "header":
                    value = headers[name]
                else:
                    value = PATH_ID.search(outgoing["path"]).group()
                self.validate(f"{schema_pointer}/schema", value)
        assert not query
        if "requestBody" in operation:
            self.validate(f"{operation_pointer}/requestBody/content/application~1json/schema", outgoing["body"])
        else:
            assert "body" not in outgoing
        return operation, operation_pointer

    def check_response(self, operation, pointer, status, headers, body):
        response = operation["responses"][str(status)]
        pointer = response.get("$ref", f"#{pointer}/responses/{status}").removeprefix("#")
        if "$ref" in response:
            response = self.spec["components"]["responses"][pointer.rsplit("/", 1)[1]]
        for name in response.get("headers", {}):
            self.validate(f"{pointer}/headers/{name}/schema", headers[name])
        if "content" in response:
            media = headers.get_content_type().replace("/", "~1").replace("+", "%2B")
            self.validate(f"{pointer}/content/{media}/schema", body)
        elif status == 204:
            assert body is None


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, message, headers, url):
        return None


def adapter(port, contract):
    # This fixture can only connect to a caller-supplied loopback port.
    opener = build_opener(NoRedirect())

    def exchange(outgoing, scope_headers, bearer):
        operation, pointer = contract.check_request(outgoing, scope_headers)
        target = f"http://127.0.0.1:{port}{outgoing['path']}"
        if outgoing.get("query"):
            target += "?" + urlencode(outgoing["query"])
        headers = {"Accept": "application/json", **scope_headers}
        data = None
        if bearer is not None:
            headers["Authorization"] = f"Bearer {bearer}"
        if "body" in outgoing:
            data = json.dumps(outgoing["body"]).encode()
            headers["Content-Type"] = "application/json"
        request = Request(target, data=data, headers=headers, method=outgoing["method"])
        try:
            response = opener.open(request, timeout=9)
        except HTTPError as error:
            response = error
        with response:
            raw = response.read()
            body = json.loads(raw) if raw else None
            contract.check_response(operation, pointer, response.status, response.headers, body)
            return {"status": response.status, "body": body, "location": response.headers.get("Location")}

    return exchange


def run_example(example, intent, scope, bearer, exchange, *, error=None, before=None):
    tenant, organization = scope
    expected_headers = {"X-Erp4us-Tenant": tenant, "X-Erp4us-Organization": organization}
    operation = {"scope": {"tenant_id": tenant, "organization_id": organization}, **intent}
    log = []
    with TemporaryFile(mode="w+") as display, subprocess.Popen(
        [example, json.dumps(operation)],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=display, text=True,
    ) as process:
        try:
            for _ in range(25):
                ready, _, _ = select.select([process.stdout], [], [], 12)
                assert ready, "Rust workflow did not produce its next request"
                line = process.stdout.readline()
                if not line:
                    break
                message = json.loads(line)
                headers, outgoing = dict(message["headers"]), message["request"]
                assert headers == expected_headers
                if before:
                    before(outgoing, headers)
                reply = exchange(outgoing, headers, bearer)
                log.append((outgoing, reply))
                process.stdin.write(json.dumps(reply) + "\n")
                process.stdin.flush()
            else:
                raise AssertionError("Rust workflow did not finish")
            exit_code = process.wait(timeout=5)
            display.seek(0)
            output = display.read()
            assert exit_code == (1 if error else 0), output
            if error:
                assert f"partner owner: {error}\n" == output, output
            return log, output
        finally:
            if process.poll() is None:
                process.kill()


def verify(example, send, fixture, unavailable):
    scope = fixture.TENANT, fixture.ORGANIZATION
    writer = fixture.token()
    foreign = fixture.token(subject="synthetic-foreign-master-data-steward")
    steward = fixture.token(subject="synthetic-partner-steward")

    def run(intent, *, in_scope=scope, token=writer, **checks):
        return run_example(example, intent, in_scope, token, send, **checks)

    if unavailable:
        log, _ = run({"action": "browse", "options": {}}, error="Unavailable")
        assert [reply["status"] for _, reply in log] == [503]
        print("Genuine owner 503 surfaced as unavailable.")
        return

    def register(code, name, roles, profile=None, **options):
        return run({"action": "register", "code": code, "name": name, "roles": roles, "profile": profile}, **options)

    def browse(expected, *, sort="code", **filters):
        options = {"limit": 2, "sort": sort, **filters}
        log, display = run({"action": "browse", "options": options})
        actual = []
        cursor = {}
        for outgoing, reply in log:
            assert outgoing["query"] == {**options, **cursor}
            page = reply["body"]
            actual.extend(page["items"])
            cursor = {}
            if page["next_after"] is not None:
                cursor["after"] = page["next_after"]
                if sort == "name":
                    cursor["after_name"] = actual[-1]["name"]
        ordered = sorted(expected, key=lambda row: (row["name"] if sort == "name" else "", row["code"]))
        assert actual == ordered and not cursor and len(log) == max(1, (len(expected) + 1) // 2)
        assert ("No partners found." in display) == (not expected)

    billing = {"street": "10 Fixture Road", "postal_code": "12345", "city": "Example", "country": "DE"}
    delivery = {**billing, "street": "20 Fixture Road"}
    profile = {"contact": "Receiving", "payment_days": 0, "currency": "EUR", "language": "de",
               "address": billing, "delivery_address": delivery}

    rows = []
    for code, name, roles in (
        ("SDK-01", "Große Werke", ["supplier"]),
        ("SDK-02", "Große Werke", ["supplier", "customer"]),
        ("SDK-03", "Große Werke", ["supplier"]),
        ("SDK-04", "Große Werkstatt", ["supplier"]),
        ("SDK-05", "GROSSE WERK", ["supplier"]),
        ("SDK-06", "Große Werke", ["customer"]),
        ("SDK-07", "Aardvark", ["customer"]),
    ):
        log, output = register(code, name, roles, profile if code == "SDK-01" else None)
        (_, created), (read, detail) = log
        row = created["body"]
        assert created["status"] == 201 and row["revision"] == 1
        assert created["location"] == read["path"] == f"{LIST}/{row['id']}"
        assert detail["body"] == row and f"{code}\tr1\t{name}" in output
        rows.append(row)

    browse(rows)
    browse(rows, sort="name", query=" sdk-0 ")
    browse(rows[:5], sort="name", role="supplier", query="große werk")
    browse([rows[1], rows[5]], sort="name", role="customer", query="große werk")
    # Empty search, not an access error.
    browse([], query="missing synthetic partner")

    original = rows[0]
    partner_id = original["id"]
    detail = {"action": "detail", "id": partner_id}

    def edit(changes, *, id=partner_id, **options):
        return run({"action": "edit", "id": id, "changes": changes}, **options)[0]

    def successful_edit(changes, previous, suffix):
        (read, before), (post, edited), (_, after) = edit(changes)
        assert read["path"] == f"{LIST}/{partner_id}"
        assert before["body"] == previous
        assert post["path"] == f"{read['path']}/{suffix}"
        assert post["body"] == {"expected_revision": previous["revision"], **changes}
        assert edited["status"] == 204 and edited["body"] is None
        updated = after["body"]
        assert updated["revision"] == previous["revision"] + 1
        assert all(updated[key] == original[key] for key in ("id", "code", "created_by", "schema_version"))
        return updated

    fields = {"contact": "Dispatch", "payment_days": 365, "currency": "USD", "language": "en"}
    changes = {"name": "Synthetic Renamed", "profile_details": fields}
    updated = successful_edit(changes, original, "update-details")
    assert updated["name"] == changes["name"] and updated["roles"] == original["roles"]
    assert updated["profile"] == {**profile, **fields} and updated["addresses"] == original["addresses"]
    browse([updated], query="synthetic rena")

    addresses = {"billing": delivery, "delivery": billing}
    addressed = successful_edit({"addresses": addresses}, updated, "set-addresses")
    assert addressed["addresses"] == addresses
    assert addressed["profile"] == {**fields, "address": delivery, "delivery_address": billing}
    assigned = successful_edit({"role": "customer"}, addressed, "assign-role")
    assert set(assigned["roles"]) == {"supplier", "customer"} and assigned["profile"] == addressed["profile"]

    def concurrent_write(outgoing, headers):
        if outgoing["method"] == "POST":
            other = {**outgoing, "body": {**outgoing["body"], "name": "Concurrent update"}}
            assert send(other, headers, writer)["status"] == 204

    stale = edit({"name": "Rejected stale write"}, before=concurrent_write, error="Conflict")
    assert [reply["status"] for _, reply in stale] == [200, 409]
    confirmed = run(detail)[0][0][1]["body"]
    assert confirmed["name"] == "Concurrent update" and confirmed["revision"] == assigned["revision"] + 1
    assert confirmed["profile"] == assigned["profile"] and confirmed["addresses"] == addresses
    duplicate, _ = register("SDK-01", "Duplicate", ["supplier"], error="Conflict")
    assert len(duplicate) == 1
    no_profile = edit(changes, id=rows[1]["id"], error="Conflict")
    assert [reply["status"] for _, reply in no_profile] == [200, 409]
    assert run({"action": "detail", "id": rows[1]["id"]})[0][0][1]["body"] == rows[1]

    for other in ((fixture.TENANT, fixture.OTHER_ORGANIZATION), (fixture.OTHER_TENANT, fixture.ORGANIZATION)):
        run(detail, in_scope=other, error="Forbidden")
        run(detail, in_scope=other, token=foreign, error="NotFound")
        isolated, _ = run({"action": "browse", "options": {}}, in_scope=other, token=foreign)
        assert isolated[0][1]["body"] == {"items": [], "next_after": None}
    run(detail, token=None, error="Unauthorized")
    run({"action": "browse", "options": {}}, token=steward, error="Forbidden")
    # Give the adapter read authority only for detail; the owner still denies the write.
    def denied_write(outgoing, headers, bearer):
        return send(outgoing, headers, steward if outgoing["method"] == "POST" else bearer)
    denied, _ = run_example(
        example, {"action": "edit", "id": partner_id, "changes": {"name": "Denied"}},
        scope, writer, denied_write, error="Forbidden",
    )
    assert [reply["status"] for _, reply in denied] == [200, 403]
    assert run(detail)[0][0][1]["body"] == confirmed
    print("Genuine owner: global code/name order, duplicate-name cursor, role and Unicode search, "
          "create/detail/all edits, stale/duplicate conflicts and tenant/organization/grant denials passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner_root", type=Path)
    parser.add_argument("--example", type=Path, required=True)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--fixture-identity-dir", type=Path, required=True)
    parser.add_argument("--expect-unavailable", action="store_true")
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"]).returncode:
        parser.error(f"the owner checkout must be clean at {OWNER}")
    os.environ["ERP4US_TEST_IDENTITY_DIR"] = str(args.fixture_identity_dir.resolve())
    sys.path.insert(0, str(root / "tests/integration"))
    import identity_fixture
    verify(args.example.resolve(), adapter(args.port, Contract(root)), identity_fixture, args.expect_unavailable)


if __name__ == "__main__":
    main()
