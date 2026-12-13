"""Rehearse the exact SDK Git consumer in Manufacturing's real router and store."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from uuid import uuid4

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry
from referencing.jsonschema import DRAFT202012
import yaml

from consumer import FULL_SHA, backend_blob, command, require, sdk_source
from warehouse_workflow import replica_set


SDK = Path(__file__).resolve().parents[2]
BACKEND = "167fd072d1d9a66a45126f02c9aa65ccb6281b2d"
SDK_BASE = "93fa8298c4cf6ef27f7d9200e773cb92b4dcfebd"
LOCK_SHA = "2eb3e830f2677f37249bcc224010f1361111c71067def25c271bc764c9c2dd5d"
OPENAPI = "contracts/openapi/manufacturing-v1.yaml"
OPENAPI_SHA = "97b819bbcc5de71e880ac0f7b801ac9a68c6413964a58d078e91b21ed61ae8e6"
OWNER_FIXTURE = Path("services/manufacturing/src/run_release/http/tests.rs")
OWNER_FIXTURE_SHA = "9cd5a66503c084575f0823adb072b0406288c14560d4e248a8d09d39f2c3d2e5"
TEST = "run_release::http::tests::sdk_production_runs::exact_sdk_recovers_writes_over_http"
PATH_PREFIX = "/v1/manufacturing/orders/{order_id}/lines/{line_id}/production-runs/{sku}/{revision}/"
JSON_SUFFIX = "/content/application~1json/schema"


def verify_wire(raw, spec):
    uri = "https://example.invalid/" + OPENAPI
    registry = Registry().with_resource(uri, DRAFT202012.create_resource(spec))

    def validate(pointer, data):
        Draft202012Validator(
            {"$ref": uri + pointer}, registry=registry, format_checker=FormatChecker(),
        ).validate(data)

    require(spec["info"]["version"] == "1.1.0", "Unexpected Manufacturing contract version")
    success = set()
    lost = []
    for row in json.loads(raw):
        resource, method, status = row["resource"], row["method"].lower(), row["status"]
        path = PATH_PREFIX + resource
        operation = spec["paths"][path][method]
        pointer = f"#/paths/{path.replace('/', '~1')}/{method}"
        if method == "post":
            validate(pointer + "/requestBody" + JSON_SUFFIX, row["request"])
        else:
            require(row["request"] is None, "Readback must not have a command body")
        response = operation["responses"][str(status)]
        if "$ref" in response or "content" in response:
            ref = response.get("$ref", f"{pointer}/responses/{status}")
            validate(ref + JSON_SUFFIX, row["response"])
        if 200 <= status < 300:
            success.add((resource, method, status))
        if row["lost"]:
            lost.append((resource, method, status))
    require(lost == [("release", "post", 201), ("completion", "post", 202)],
            "Expected one real owner mutation per lost reply")
    expected = lost + [(resource, method, 200) for resource in ("release", "completion")
                       for method in ("get", "post")]
    require(success == set(expected), "Missing one or more live command or recovery responses")


def prove_resolution(tree, revision):
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                  cwd=tree, capture=True))
    owner = next(package for package in metadata["packages"] if package["name"] == "manufacturing")
    graph = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    packages = {package["id"]: package for package in metadata["packages"]}
    dependencies = graph[owner["id"]]["dependencies"]
    for name in ("erp4us-manufacturing", "erp4us-owner-http"):
        matches = [dep for dep in dependencies if packages[dep]["name"] == name]
        require(len(matches) == 1 and packages[matches[0]]["source"] == sdk_source(revision),
                f"Manufacturing must directly resolve {name} from the exact SDK Git SHA")
        if name == "erp4us-manufacturing":
            manufacturing = matches[0]
        else:
            transport = matches[0]
    require(transport in graph[manufacturing]["dependencies"],
            "Manufacturing SDK must share the exact owner HTTP transport")


def rehearse(backend, revision, build_only):
    require(FULL_SHA.fullmatch(revision), "Expected an exact SDK Git SHA")
    sdk_lock = backend_blob(SDK, revision, "Cargo.lock")
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock differs from the Git pin")
    owner_status = command("git", "status", "--porcelain", cwd=backend, capture=True)
    with TemporaryDirectory(prefix="manufacturing-runs-") as directory:
        root = Path(directory)
        archive = root / "backend.tar"
        tree = root / "backend"
        command("git", "archive", "--format=tar", "-o", str(archive), BACKEND, cwd=backend)
        with tarfile.open(archive) as source:
            source.extractall(tree, filter="data")
        archive.unlink()
        lock = tree / "Cargo.lock"
        openapi = (tree / OPENAPI).read_bytes()
        for raw, digest in ((lock.read_bytes(), LOCK_SHA), (openapi, OPENAPI_SHA),
                            ((tree / OWNER_FIXTURE).read_bytes(), OWNER_FIXTURE_SHA)):
            require(sha256(raw).hexdigest() == digest, "Pinned owner input digest mismatch")

        manifest = tree / "Cargo.toml"
        original = manifest.read_text(encoding="utf-8")
        require(original.count(f'rev = "{SDK_BASE}"') == 10, "Unexpected owner SDK declarations")
        manifest.write_text(original.replace(f'rev = "{SDK_BASE}"', f'rev = "{revision}"'),
                            encoding="utf-8")
        before = lock.read_bytes()
        reconciled = before.replace(sdk_source(SDK_BASE).encode(), sdk_source(revision).encode())
        require(reconciled != before, "Missing owner SDK lock sources")
        lock.write_bytes(reconciled)
        prove_resolution(tree, revision)

        tests = tree / OWNER_FIXTURE
        shutil.copyfile(Path(__file__).with_name("manufacturing_runs_adapter.rs"),
                        tests.parent / "sdk_production_runs.rs")
        with tests.open("a", encoding="utf-8") as file:
            file.write('\n#[path = "sdk_production_runs.rs"]\nmod sdk_production_runs;\n')
        cargo = ["cargo", "test", "--locked", "-p", "manufacturing"]
        subprocess.run(cargo + ["--no-run"], cwd=tree, check=True, timeout=900)
        if not build_only:
            database = f"manufacturing_release_test_{uuid4().hex}"
            wire = root / "wire.json"
            with replica_set(extra_owners=(database,)) as (_, uris, _):
                uri = urlsplit(uris[database])._replace(path=f"/{database}").geturl()
                env = os.environ | {"MANUFACTURING_RELEASE_TEST_MONGO_URI": uri,
                                    "SDK_MANUFACTURING_WIRE": str(wire)}
                subprocess.run(cargo + ["--", "--ignored", "--exact", TEST],
                               cwd=tree, env=env, check=True, timeout=120)
                require(wire.is_file(), "The exact owner test did not run")
            verify_wire(wire.read_bytes(), yaml.safe_load(openapi))
        require(lock.read_bytes() == reconciled, "Consumer lock changed after verification")
        print(f"Locked Manufacturing at SDK {revision}; consumer lock SHA-256 "
              f"{sha256(reconciled).hexdigest()}.", flush=True)
    require((SDK / "Cargo.lock").read_bytes() == sdk_lock, "SDK lock changed during verification")
    require(command("git", "status", "--porcelain", cwd=backend, capture=True) == owner_status,
            "Original Backend working tree changed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help="Local Git repository containing the pinned owner")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--build-only", action="store_true", help="Only compile the locked consumer and owner")
    args = parser.parse_args()
    rehearse(args.backend.resolve(), args.sdk_revision, args.build_only)
