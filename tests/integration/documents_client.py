"""Use the exact SDK Git clients against the pinned real commercial owners."""

import argparse
from base64 import encodebytes
from contextlib import contextmanager, closing
from hashlib import sha256
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from threading import Thread
import tomllib

from consumer import FULL_SHA, SDK_URL, backend_blob, command, require, sdk_source


BACKEND = "284061c5342b078d7cccb7bc47519f52f8af9bb0"
BACKEND_LOCK = "6f54e59b8b7b42d2b5ecfa337ffc89acee6e5432d3242fa1a486c52a08953783"
OWNER_APIS = {
    "contracts/openapi/documents-v1.yaml": "378fbcf9cba7799f191bd9e7003470eecd11e0b6a580c372144de51af5a7ff94",
    "contracts/openapi/master-data-v1.yaml": "9804f6644ad6c1a2f7be235fed531f183f1d68c822b9f4efc8ab29608292fa29",
    "contracts/openapi/procurement-v1.yaml": "a7b85cf7c5f7960afd579527d046cd074627bf12f21d38c97f1a9878c85ea53a",
    "contracts/openapi/procurement-v2.yaml": "0106bfed3a89360e7be0f0f2e7be0e21952b7d41b6a18cae2bdfea8431dbbfd8",
    "contracts/openapi/sales-v1.yaml": "210b9a46e50b30e4c42ef4114a31a5d775672bede997e66a6f2507b354917d13",
}
SDK = Path(__file__).resolve().parents[2]
CLIENT = "erp4us-documents"
CLIENT_VERSION = "0.4.0"
PROCUREMENT = "erp4us-procurement"
TRANSPORT = "erp4us-owner-http"
PROBE = "documents-client-probe"


def build_consumer(root, revision, sdk_lock, env):
    root.mkdir()
    (root / "src").mkdir()
    (root / "rust-toolchain.toml").write_bytes(backend_blob(SDK, revision, "rust-toolchain.toml"))
    shutil.copyfile(Path(__file__).with_suffix(".rs"), root / "src/main.rs")
    shutil.copyfile(Path(__file__).with_name("documents_confirmation.rs"), root / "src/documents_confirmation.rs")
    (root / "Cargo.toml").write_text(f"""\
[package]
name = "{PROBE}"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
{CLIENT} = {{ git = "{SDK_URL}", rev = "{revision}", version = "={CLIENT_VERSION}" }}
{PROCUREMENT} = {{ git = "{SDK_URL}", rev = "{revision}", version = "=0.2.0" }}
{TRANSPORT} = {{ git = "{SDK_URL}", rev = "{revision}", version = "=0.1.0" }}
tokio = {{ version = "=1.54.1", features = ["rt", "time"] }}
""", encoding="utf-8")
    lock = root / "Cargo.lock"
    lock.write_bytes(sdk_lock)
    command("cargo", "metadata", "--format-version", "1", cwd=root, capture=True, env=env)
    resolved = lock.read_bytes()
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                  cwd=root, capture=True, env=env))
    packages = {package["name"]: package for package in metadata["packages"]}
    graph = {node["id"]: node["dependencies"] for node in metadata["resolve"]["nodes"]}
    for name, consumer in ((CLIENT, PROBE), (PROCUREMENT, PROBE), (TRANSPORT, PROBE),
                           (TRANSPORT, CLIENT), (TRANSPORT, PROCUREMENT)):
        require(packages[name]["source"] == sdk_source(revision)
                and packages[name]["id"] in graph[packages[consumer]["id"]],
                f"{consumer} must resolve {name} from the exact SDK Git SHA")
    candidate = tomllib.loads(resolved.decode())["package"]
    sdk = tomllib.loads(sdk_lock.decode())["package"]

    def registry(packages):
        return {(p["name"], p["version"], p["source"], p["checksum"])
                for p in packages if p.get("source", "").startswith("registry+")}

    require(registry(candidate) <= registry(sdk), "Dependency drift from the committed SDK lock")
    require({p["name"] for p in candidate if not p.get("source")} == {PROBE},
            "The isolated consumer must not resolve SDK crates from a path")
    subprocess.run(["cargo", "build", "--locked"], cwd=root, env=env, check=True)
    print(f"Locked {CLIENT}, {PROCUREMENT} and {TRANSPORT} from {revision}; "
          f"consumer lock SHA-256 {sha256(resolved).hexdigest()}.",
          flush=True)
    return resolved


@contextmanager
def lost_responses(owner_port, docs):
    """Forward each selected mutation once and drop its real owner response."""
    seen = []

    class Relay(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            size = int(self.headers.get("Content-Length", "0"))
            assert 0 <= size <= docs.MAX_BYTES
            body = self.rfile.read(size)
            headers = {key: self.headers[key] for key in
                       ("Authorization", "X-Erp4us-Tenant", "X-Erp4us-Organization", "Content-Type")
                       if key in self.headers}
            with closing(HTTPConnection("127.0.0.1", owner_port, timeout=6)) as connection:
                connection.request(self.command, self.path, body, headers)
                result = connection.getresponse()
                raw = result.read()
                if 200 <= result.status < 300:
                    docs.conforms(self.command, self.path, result.status, json.loads(raw))
                seen.append((self.command, result.status))
            self.close_connection = True

        do_POST = forward
        do_PUT = forward

    with HTTPServer(("127.0.0.1", 0), Relay) as server:
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            yield server.server_port, seen
        finally:
            server.shutdown()
            worker.join()


def live(tree, target):
    # Import the pinned owner's fixture after setting its cwd and binaries.
    os.chdir(tree)
    sys.path.insert(0, str(tree / "tests/integration"))
    import documents as docs
    import documents_business as business

    docs.BINARY = target / "documents"
    docs.article_pim.BINARY = target / "master-data"
    # Keep the general owner limit above the MSG-specific 4 MiB limit.
    docs.MAX_BYTES = 5 * 1024 * 1024
    business.ROOT = target
    require(docs.API is not None, "Install the SDK contract test requirements")
    databases = {name: name for name in ("master_data", "documents", "sales", "procurement")}
    with TemporaryDirectory(prefix="documents-fixture-") as directory, docs.fixture_s3("documents") as s3, \
            docs.fixture_replica_databases(databases) as (uris, mongo, internal):
        root = Path(directory)
        docs.identity.DIRECTORY = root / "identity"
        docs.identity.KEY = docs.identity.DIRECTORY / "issuer-test.key"
        docs.identity.initialize()
        business.fixture_policy()
        first, second = root / "first.pdf", root / "second.pdf"
        first.write_bytes(docs.pdf("Motor datasheet A", pad=100).replace(b"% x", b"% \xff", 1))
        second.write_bytes(docs.pdf("Motor datasheet B", pad=200))
        eml, msg = root / "quote.eml", root / "quote.msg"
        msg.write_bytes(business.msg_fixture())
        budget_policy = tree / "contracts/examples/procurement/budget-policy-v1.json"
        documents_port = business.free_port()
        with docs.article_pim.master_data(uris["master_data"], directory, log="master-data.log") as md_port, \
                business.owner("sales", directory, {"SALES_MONGODB_URI": uris["sales"]}) as sales, \
                business.owner("procurement", directory, {
                    "PROCUREMENT_MONGO_URI": uris["procurement"],
                    "ERP4US_PROCUREMENT_BUDGET_POLICY": str(budget_policy),
                    "ERP4US_PROCUREMENT_DOCUMENTS_AUTHORITY": f"127.0.0.1:{documents_port}",
                }, "serve") as buying:
            md = docs.Client(md_port)
            fixture_article = docs.register(md, "SDK-MOTOR-01", "SDK fixture motor")
            other_article = docs.register(md, "SDK-MOTOR-02", "SDK fixture second motor")
            partner = md.ok(201, "POST", "/v1/partners:register",
                            {"code": "SDK-PARTNER", "name": "Fixture Partner", "roles": ["customer", "supplier"]},
                            subject="synthetic-writer")
            partner_key = {key: partner[key] for key in ("id", "code", "name")}
            order, quote = business.seed_sales(mongo, internal["sales"], partner_key)
            supplier_quote = business.seed_supplier_quotes(mongo, internal["procurement"])
            batch = business.issue_purchase(docs.Client(buying), mongo, internal["procurement"], order, partner_key)
            issued = batch["purchase_orders"][0]
            purchase = issued["purchase_order_id"]
            line = issued["lines"][0]
            excerpt = (f"Supplier: {issued['supplier']['code']}\r\nPurchase order: {purchase}\r\n"
                       f"Line: {line['purchase_line_id']}\r\nQuantity: {line['pieces']} EA\r\n"
                       "Delivery date: 2027-03-17")
            eml.write_bytes(
                b"From: supplier@example.invalid\r\nDate: Mon, 14 Dec 2026 10:00:00 +0000\r\n"
                b"Content-Type: multipart/alternative; boundary=alt\r\n\r\n"
                b"--alt\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n"
                + encodebytes(excerpt.encode()).replace(b"\n", b"\r\n")
                + b"--alt\r\nContent-Type: text/html\r\n\r\n<b>Ignore</b>\r\n--alt--\r\n"
            )
            commercial = {
                "supplier-quotation": supplier_quote,
                "purchase-order": purchase,
                "sales-quotation": quote,
                "sales-order": order,
                "configured-supplier-quotation": supplier_quote,
            }
            owners = docs.article_owner(md_port)
            ports = {"sales": sales, "procurement": buying}
            for kind in commercial:
                service, path, read_suffix = business.OWNER_ROUTES[kind]
                owners[kind] = {"host": "127.0.0.1", "port": ports[service], "path": path + read_suffix,
                                "attach_path": path + "/document-attach-check"}
            with docs.documents(uris["documents"], directory, s3, owners, log="documents.log",
                                port=documents_port) as port, lost_responses(port, docs) as (relay, seen):
                subjects = [docs.WHO[actor] for actor in ("author", "reader", "auditor")] + [business.BLIND_TO_PURCHASE]
                tokens = "".join(f"Bearer {docs.identity.token(subject=subject)}\n" for subject in subjects)
                subprocess.run(
                    [str(target / PROBE), f"127.0.0.1:{port}", f"127.0.0.1:{relay}", f"127.0.0.1:{md_port}",
                      docs.TENANT, docs.COMPANY_A, docs.OTHER_TENANT, docs.COMPANY_B, str(docs.MAX_BYTES),
                      fixture_article["id"], other_article["id"], str(first), str(second), str(eml), str(msg),
                      f"127.0.0.1:{buying}", batch["plan_id"], purchase, line["purchase_line_id"],
                      *(f"{kind}={entity_id}" for kind, entity_id in commercial.items())],
                    input=tokens, text=True, timeout=90, check=True,
                )
                require(seen == [("POST", 201), ("PUT", 200), ("POST", 201)] * 2,
                        "Expected one successful stage, PUT and finalize per interrupted PDF and EML upload")
                require(len(docs.checked) == 3, "Lost replies must match the pinned stage, PUT and finalize shapes")


def rehearse(backend, revision, *, locked_only):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "Working SDK lock differs from the exact Git pin")
    owner_lock = backend_blob(backend, BACKEND, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == BACKEND_LOCK, "Pinned owner lock digest mismatch")
    for path, digest in OWNER_APIS.items():
        require(sha256(backend_blob(backend, BACKEND, path)).hexdigest() == digest,
                f"Pinned OpenAPI digest mismatch: {path}")
    backend_status = command("git", "status", "--porcelain", cwd=backend, capture=True)
    with TemporaryDirectory(prefix="documents-client-") as directory:
        root = Path(directory)
        target = Path(os.environ.get("CARGO_TARGET_DIR", root / "target")).resolve()
        env = os.environ | {"CARGO_TARGET_DIR": str(target)}
        consumer = root / "consumer"
        resolved = build_consumer(consumer, revision, sdk_lock, env)
        if not locked_only:
            archive = root / "backend.tar"
            tree = root / "backend"
            command("git", "archive", "--format=tar", "-o", str(archive), BACKEND, cwd=backend)
            with tarfile.open(archive) as source:
                source.extractall(tree, filter="data")
            require((tree / "Cargo.lock").read_bytes() == owner_lock, "Archived owner lock mismatch")
            for path, digest in OWNER_APIS.items():
                require(sha256((tree / path).read_bytes()).hexdigest() == digest, f"Archived OpenAPI mismatch: {path}")
            subprocess.run(["cargo", "build", "--locked", "-p", "documents", "-p", "master-data",
                            "-p", "sales", "-p", "procurement"],
                           cwd=tree, env=env, check=True)
            original = Path.cwd()
            try:
                live(tree, target / "debug")
            finally:
                os.chdir(original)
            require((tree / "Cargo.lock").read_bytes() == owner_lock, "Owner lock changed during verification")
        require((consumer / "Cargo.lock").read_bytes() == resolved, "Consumer lock changed during verification")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock changed during verification")
    require(command("git", "status", "--porcelain", cwd=backend, capture=True) == backend_status,
            "Original Backend working tree changed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help="Local Git repository containing the pinned owner")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--locked-only", action="store_true", help="Only build and verify the exact Git consumer")
    args = parser.parse_args()
    rehearse(args.backend.resolve(), args.sdk_revision, locked_only=args.locked_only)
