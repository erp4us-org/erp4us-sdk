"""Rehearse the Sales HTTP boundary migration in a disposable Backend archive."""

import argparse
from hashlib import sha256
from http.client import HTTPConnection
import json
from pathlib import Path
import tarfile
from tempfile import TemporaryDirectory

from consumer import FULL_SHA, command, require, sdk_source
from warehouse_workflow import owner_http, replica_set
from workspace_session import identity_fixture

BACKEND = "07e99fe3e85ebaf24c81ee58265b744976e9b30e"
BACKEND_LOCK = "3dacdd6697d4f05181c59fb06ab057f035a1f53d49a79f8cdddf2d15f22f88a5"
BASE_SDK = "11de7a72378a92d60af9a603c0a82e2d14eac6e9"
ORDERS = "/v1/sales/orders"


def replace_once(text, old, new):
    require(text.count(old) == 1, f"Expected one occurrence of {old!r} in the pinned Sales source")
    return text.replace(old, new)


def migrate_sales(owner, revision):
    root = owner / "Cargo.toml"
    manifest = root.read_text()
    old_pin = f'rev = "{BASE_SDK}"'
    require(manifest.count(old_pin) == 10, "Expected the ten coupled SDK pins in Backend")
    root.write_text(manifest.replace(old_pin, f'rev = "{revision}"'))

    sales = owner / "services/sales"
    manifest = sales / "Cargo.toml"
    manifest.write_text(replace_once(manifest.read_text(), '["hyper-transport"]',
                                     '["hyper-transport", "response-headers"]'))
    path = sales / "src/main.rs"
    source = replace_once(path.read_text(), "StatusCode, header", "StatusCode")
    source = replace_once(source, "response::{IntoResponse, Response}", "response::Response")
    source = replace_once(source, """        .map_err(|denied| match denied {
            Denial::Unauthenticated => StatusCode::UNAUTHORIZED,
            Denial::InvalidScope => StatusCode::BAD_REQUEST,
            Denial::Forbidden => StatusCode::FORBIDDEN,
        })""", "        .map_err(Denial::scoped_http_status)")
    source = replace_once(source, """                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                if response.status() == StatusCode::UNAUTHORIZED {
                    response
                        .headers_mut()
                        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
                }
                response.into_response()""", """                erp4us_owner_http::set_no_store_bearer_headers(&mut response);
                response""")
    path.write_text(source)

    lock = owner / "Cargo.lock"
    original = lock.read_bytes()
    require(sha256(original).hexdigest() == BACKEND_LOCK, "Pinned Backend lock digest mismatch")
    old_source = sdk_source(BASE_SDK)
    require(original.count(old_source.encode()) == 10, "Expected the ten coupled SDK lock entries")
    updated = original.decode().replace(old_source, sdk_source(revision))
    owner_http_package = f'name = "erp4us-owner-http"\nversion = "0.1.0"\nsource = "{sdk_source(revision)}"'
    before = f'{owner_http_package}\ndependencies = [\n "form_urlencoded",\n'
    candidate = replace_once(updated, before, before + ' "http",\n').encode()
    lock.write_bytes(candidate)
    return candidate


def verify_resolution(owner, revision):
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                  cwd=owner, capture=True))
    packages = metadata["packages"]
    sales, = (package for package in packages
              if package["name"] == "sales" and package["id"] in metadata["workspace_members"])
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    sales_dependencies = {dep["pkg"] for dep in nodes[sales["id"]]["deps"]}
    for name in ("erp4us-identity", "erp4us-owner-http"):
        package, = (package for package in packages if package["name"] == name)
        require(package["source"] == sdk_source(revision) and package["id"] in sales_dependencies,
                f"Sales did not resolve exactly one directly pinned {name} at {revision}")


def check_http(port, identity, auth):
    reader = identity.token(subject="synthetic-sales-observer", key=auth / "issuer-test.key")
    writer = identity.token(subject="synthetic-sales-without-partner-read", key=auth / "issuer-test.key")
    bearer = ("Authorization", f"Bearer {reader}")
    tenant = ("X-Erp4us-Tenant", identity.TENANT)
    organization = ("X-Erp4us-Organization", identity.ORGANIZATION)
    valid = [bearer, tenant, organization]
    for case, path, headers, status in [
        ("authorized", ORDERS, valid, 200),
        ("missing authentication wins over missing scope", ORDERS, [], 401),
        ("malformed bearer", ORDERS, [("Authorization", "Bearer invalid"), tenant, organization], 401),
        ("duplicate bearer", ORDERS, valid + [bearer], 401),
        ("missing selector", ORDERS, [bearer, tenant], 400),
        ("malformed selector", ORDERS, [bearer, tenant, (organization[0], "invalid")], 400),
        ("duplicate selector", ORDERS, valid + [organization], 400),
        ("wrong permission", ORDERS, [("Authorization", f"Bearer {writer}"), tenant, organization], 403),
        ("ungranted tenant", ORDERS, [bearer, (tenant[0], identity.OTHER_TENANT), organization], 403),
        ("ungranted organization", ORDERS, [bearer, tenant, (organization[0], identity.OTHER_ORGANIZATION)], 403),
        ("owner query validation", ORDERS + "?limit=0", valid, 400),
        ("owner not found", ORDERS + "/00000000-0000-0000-0000-000000000001", valid, 404),
    ]:
        conn = HTTPConnection("127.0.0.1", port, timeout=12)
        try:
            conn.putrequest("GET", path)
            for name, value in headers:
                conn.putheader(name, value)
            conn.endheaders()
            reply = conn.getresponse()
            assert reply.status == status, (case, reply.status, status)
            assert reply.headers.get_all("Cache-Control") == ["no-store"], case
            assert reply.headers.get_all("WWW-Authenticate", []) == (["Bearer"] if status == 401 else []), case
            body = reply.read(1025)
            assert len(body) <= 1024, case
            if status == 200:
                assert reply.headers.get_all("Content-Type") == ["application/json"], case
                assert json.loads(body) == {"items": [], "next_after": None}, case
            else:
                assert body == b"", case
        finally:
            conn.close()
    print("Sales HTTP status, header and body cases passed.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend_repository", type=Path, help=f"Git repository containing {BACKEND}")
    parser.add_argument("sdk_revision", help="Full published SDK candidate commit SHA")
    parser.add_argument("--live", action="store_true", help="Also exercise Sales HTTP with disposable MongoDB")
    args = parser.parse_args()
    require(FULL_SHA.fullmatch(args.sdk_revision), "Expected a full SDK Git SHA")
    with TemporaryDirectory(prefix="scoped-http-boundary-") as directory:
        scratch = Path(directory)
        owner = scratch / "owner"
        archive = scratch / "backend.tar"
        command("git", "archive", "-o", str(archive), BACKEND, cwd=args.backend_repository)
        with tarfile.open(archive) as source:
            source.extractall(owner, filter="data")
        lock = migrate_sales(owner, args.sdk_revision)
        verify_resolution(owner, args.sdk_revision)
        command("cargo", "test", "--locked", "-p", "sales", cwd=owner)
        if args.live:
            output = command("cargo", "build", "--locked", "-p", "sales", "--message-format", "json",
                             cwd=owner, capture=True)
            binary, = (message["executable"] for message in map(json.loads, output.splitlines())
                       if message.get("reason") == "compiler-artifact" and message.get("executable"))
            identity, auth = identity_fixture(owner, scratch)
            with replica_set() as (_, uris, _):
                settings = {
                    "SALES_MONGODB_URI": uris["sales"],
                    "ERP4US_IDENTITY_POLICY": str(auth / "identity-policy.json"),
                    "ERP4US_ISSUER_JWKS": str(auth / "issuer-jwks.json"),
                }
                with owner_http([binary], settings) as port:
                    check_http(port, identity, auth)
        require((owner / "Cargo.lock").read_bytes() == lock, "Sales candidate lock changed during verification")


if __name__ == "__main__":
    main()
