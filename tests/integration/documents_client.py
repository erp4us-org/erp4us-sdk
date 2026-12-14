"""Use the exact SDK Git consumer against the pinned real Documents owner."""

import argparse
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


BACKEND = "26952a23262d92d67656ea38068caabd3ad3fc39"
BACKEND_LOCK = "33ad00fe97c814f62d212623ed5aef22855ef063298e6c282d218b5591a3766e"
OPENAPI = Path("contracts/openapi/documents-v1.yaml")
OPENAPI_SHA = "07516af5e90e81477e7e32c311bea71a187e85d4abfc29f4384abee2ad6395fd"
MASTER_DATA_API = Path("contracts/openapi/master-data-v1.yaml")
MASTER_DATA_API_SHA = "452bac8962abb51de2b4fbbedf547e10afe87e6526d6fc083fa9726a7be586de"
SDK = Path(__file__).resolve().parents[2]
CLIENT = "erp4us-documents"
CLIENT_VERSION = "0.2.0"
TRANSPORT = "erp4us-owner-http"
PROBE = "documents-client-probe"


def build_consumer(root, revision, sdk_lock, env):
    root.mkdir()
    (root / "src").mkdir()
    (root / "rust-toolchain.toml").write_bytes(backend_blob(SDK, revision, "rust-toolchain.toml"))
    shutil.copyfile(Path(__file__).with_suffix(".rs"), root / "src/main.rs")
    (root / "Cargo.toml").write_text(f"""\
[package]
name = "{PROBE}"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
{CLIENT} = {{ git = "{SDK_URL}", rev = "{revision}", version = "={CLIENT_VERSION}" }}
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
    for name, consumer in ((CLIENT, PROBE), (TRANSPORT, CLIENT)):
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
    print(f"Locked {CLIENT} and {TRANSPORT} from {revision}; consumer lock SHA-256 {sha256(resolved).hexdigest()}.",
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
                seen.append((self.command, result.status))
                raw = result.read()
                if 200 <= result.status < 300:
                    docs.conforms(self.command, self.path, result.status, json.loads(raw))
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

    docs.BINARY = target / "documents"
    docs.article_pim.BINARY = target / "master-data"
    require(docs.API is not None, "Install the SDK contract test requirements")
    with TemporaryDirectory(prefix="documents-fixture-") as directory, docs.fixture_s3("documents") as s3, \
            docs.fixture_replica_databases({"master_data": "master_data", "documents": "documents"}) as (uris, _, _):
        root = Path(directory)
        docs.identity.DIRECTORY = root / "identity"
        docs.identity.KEY = docs.identity.DIRECTORY / "issuer-test.key"
        docs.identity.initialize()
        first, second = root / "first.pdf", root / "second.pdf"
        first.write_bytes(docs.pdf("Motor datasheet A", pad=100).replace(b"% x", b"% \xff", 1))
        second.write_bytes(docs.pdf("Motor datasheet B", pad=200))
        with docs.article_pim.master_data(uris["master_data"], directory, log="master-data.log") as md_port:
            md = docs.Client(md_port)
            fixture_article = docs.register(md, "SDK-MOTOR-01", "SDK fixture motor")
            other_article = docs.register(md, "SDK-MOTOR-02", "SDK fixture second motor")
            with docs.documents(uris["documents"], directory, s3, docs.article_owner(md_port),
                                log="documents.log") as port, lost_responses(port, docs) as (relay, seen):
                tokens = "".join(f"Bearer {docs.identity.token(subject=docs.WHO[actor])}\n"
                                 for actor in ("author", "reader", "auditor"))
                subprocess.run([str(target / PROBE), f"127.0.0.1:{port}", f"127.0.0.1:{relay}", f"127.0.0.1:{md_port}",
                                 docs.TENANT, docs.COMPANY_A, docs.OTHER_TENANT, docs.COMPANY_B,
                                 fixture_article["id"], other_article["id"], str(first), str(second)],
                                input=tokens, text=True, timeout=90, check=True)
                require(seen == [("POST", 201), ("PUT", 200), ("POST", 201)],
                        "Expected exactly one successful owner mutation per lost response")
                require(len(docs.checked) == 3, "The three lost replies must match the pinned OpenAPI")


def rehearse(backend, revision, *, locked_only):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "Working SDK lock differs from the exact Git pin")
    owner_lock = backend_blob(backend, BACKEND, "Cargo.lock")
    require(sha256(owner_lock).hexdigest() == BACKEND_LOCK, "Pinned owner lock digest mismatch")
    require(sha256(backend_blob(backend, BACKEND, OPENAPI.as_posix())).hexdigest() == OPENAPI_SHA,
             "Pinned owner OpenAPI digest mismatch")
    require(sha256(backend_blob(backend, BACKEND, MASTER_DATA_API.as_posix())).hexdigest() == MASTER_DATA_API_SHA,
            "Pinned Master Data OpenAPI digest mismatch")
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
            require(sha256((tree / OPENAPI).read_bytes()).hexdigest() == OPENAPI_SHA, "Archived OpenAPI mismatch")
            require(sha256((tree / MASTER_DATA_API).read_bytes()).hexdigest() == MASTER_DATA_API_SHA,
                    "Archived Master Data OpenAPI mismatch")
            subprocess.run(["cargo", "build", "--locked", "-p", "documents", "-p", "master-data"],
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
