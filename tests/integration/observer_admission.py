"""Rehearse SDK observer admission and durable intent against the pinned Registry."""

import argparse
from contextlib import chdir, nullcontext
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit
from uuid import UUID

from jsonschema import Draft202012Validator
from openapi_spec_validator import validate
from openapi_spec_validator.readers import read_from_filename

ROOT = Path(__file__).resolve().parents[2]
BACKEND_REVISION = "76cd182b8c3c2760bdacae6dc863237ba7b89e9e"
BACKEND_LOCK_SHA256 = "a5000e003ad47f45bba2a75aa3f42ea48526d811f279bc2fb281b78f345b270b"
sys.path.insert(0, str(ROOT / "contracts"))
from verify_observer_bundle import INDEX, MANIFEST, read_document, read_file, verify_bundle


def registration_body(bundle, approval):
    digest = verify_bundle(bundle, expected_digest=approval["bundleSha256"])
    raw_index = read_file(bundle, INDEX)
    return {
        "publisherId": approval["publisherId"],
        "bundleSha256": digest,
        "bundleIndex": raw_index.decode("utf-8"),
        "files": [
            {"path": path, "contents": read_file(bundle, path).decode("utf-8")}
            for path in read_document(raw_index)["files"]
        ],
    }


def validate_json(api, message, value):
    if "$ref" in message:
        _, _, group, name = message["$ref"].split("/")
        message = api["components"][group][name]
    schema = message["content"]["application/json"]["schema"]
    Draft202012Validator({
        **schema,
        # Keep the owner document's local references resolvable.
        "components": api["components"],
    }, format_checker=Draft202012Validator.FORMAT_CHECKER).validate(value)


def assert_grant_plan(plan, scope, manifest):
    stream = "ERP4US_BUSINESS_EVENTS_V1"
    # The reviewed plan reserves a durable for the tenant/organization pair.
    scope_bytes = UUID(scope["tenant"]).bytes + UUID(scope["organization"]).bytes
    durable = "article-observer-" + sha256(scope_bytes).hexdigest()[:40]
    consumer = f"{stream}.{durable}"
    assert plan == {
        "tenantId": scope["tenant"],
        "organizationId": scope["organization"],
        "stream": stream,
        "durable": durable,
        "filterSubject": manifest["messaging"][0]["subject"].replace("{tenantId}", scope["tenant"]),
        "publish": [
            f"$JS.API.CONSUMER.INFO.{consumer}",
            f"$JS.API.CONSUMER.MSG.NEXT.{consumer}",
            f"$JS.ACK.{consumer}.>",
        ],
        "subscribe": ["_INBOX.article-observer.>"],
    }


def exercise(owner, env, api, bundle):
    approval = json.loads(Path(env["ERP4US_OBSERVER_APPROVAL"]).read_bytes())
    body = registration_body(bundle, approval)
    assert body == owner.submission(), "SDK byte submission differs from the reviewed owner fixture"
    path = owner.URL + "/registration"
    activate = owner.URL + "/activate"
    deactivate = owner.URL + "/deactivate"
    paths = api["paths"]
    validate_json(api, paths[path]["post"]["requestBody"], body)
    scope = {"tenant": approval["tenantId"], "organization": approval["organizationId"]}
    manifest = read_document(read_file(bundle, MANIFEST))
    provenance = {
        "publisherId": body["publisherId"], "bundleSha256": body["bundleSha256"], "manifest": manifest,
    }

    def assert_record(record, phase, route, status):
        validate_json(api, paths[route]["post"]["responses"][status], record)
        assert {key: record[key] for key in provenance} == provenance
        assert record["phase"] == phase
        assert record["observedState"] == "unknown"
        assert ("grantPlan" in record) == (phase == "active")

    def assert_recovered(port, record):
        _, recovered = owner.call(port, (200,), path, **scope)
        validate_json(api, paths[path]["get"]["responses"]["200"], recovered)
        assert recovered == record
        _, replayed = owner.call(port, (200,), path, body=body, **scope)
        validate_json(api, paths[path]["post"]["responses"]["200"], replayed)
        assert replayed == record

    # Whitespace is part of the reviewed bytes, even when it leaves JSON unchanged.
    trimmed_index = {**body, "bundleIndex": body["bundleIndex"].rstrip()}
    first, *rest = body["files"]
    changed = {**first, "contents": first["contents"] + "\n"}
    changed_file = {**body, "files": [changed, *rest]}
    with owner.registry(env) as (port, registration_audit):
        owner.invalid_submissions(port, body, path)
        owner.call(port, (422,), path, body=trimmed_index, **scope)
        owner.call(port, (404,), path, **scope)
        _, record = owner.call(port, (201,), path, body=body, **scope)
        assert_record(record, "registered", path, "201")
        assert owner.call(port, (200,), path, body=body, **scope)[1] == record
        owner.call(port, (404,), subject="synthetic-reader", **scope)

    publisher = "synthetic:different"
    replacement = owner.replacement_approval(env, publisherId=publisher)
    with owner.registry(replacement) as (port, conflict_audit):
        owner.call(port, (404,), path, **scope)
        owner.call(port, (409,), path, body={**body, "publisherId": publisher}, **scope)

    with owner.registry(env) as (port, active_audit):
        assert_recovered(port, record)
        owner.call(port, (404,), subject="synthetic-reader", **scope)
        change = {"expectedRevision": record["revision"]}
        validate_json(api, paths[activate]["post"]["requestBody"], change)
        owner.call(port, (403,), activate, body=change, subject="synthetic-reader", **scope)
        owner.call(port, (403,), activate, body=change, tenant=owner.identity.OTHER_TENANT)
        owner.call(port, (403,), activate, body=change, organization=owner.identity.OTHER_ORGANIZATION)
        _, active = owner.call(port, (200,), activate, body=change, **scope)
        assert_record(active, "active", activate, "200")
        assert_grant_plan(active["grantPlan"], scope, manifest)

    with owner.registry(env) as (port, inactive_audit):
        owner.call(port, (422,), path, body=changed_file, **scope)
        assert_recovered(port, active)
        _, discovered = owner.call(port, (200,), subject="synthetic-reader", **scope)
        validate_json(api, paths[owner.URL]["get"]["responses"]["200"], discovered)
        assert discovered == provenance
        owner.call(port, (404,), tenant=owner.identity.OTHER_TENANT)
        owner.call(port, (404,), organization=owner.identity.OTHER_ORGANIZATION)
        owner.call(port, (403,), path, tenant=owner.identity.OTHER_TENANT)
        owner.call(port, (403,), path, organization=owner.identity.OTHER_ORGANIZATION)
        owner.call(port, (409,), deactivate, body=change, **scope)
        deactivation = {"expectedRevision": active["revision"]}
        validate_json(api, paths[deactivate]["post"]["requestBody"], deactivation)
        _, inactive = owner.call(port, (200,), deactivate, body=deactivation, **scope)
        assert_record(inactive, "inactive", deactivate, "200")
        owner.call(port, (404,), subject="synthetic-reader", **scope)

    with owner.registry(env) as (port, recovery_audit):
        assert_recovered(port, inactive)
        owner.call(port, (404,), subject="synthetic-reader", **scope)

    assert len({record["revision"], active["revision"], inactive["revision"]}) == 3
    expected_scope = {
        "actor_id": approval["operatorActorId"], "tenant_id": scope["tenant"],
        "organization_id": scope["organization"],
        "publisher_id": body["publisherId"],
        "bundle_sha256": body["bundleSha256"],
    }
    assert not conflict_audit and not recovery_audit
    for audit, previous, result in (
        (registration_audit, "absent", record),
        (active_audit, "registered", active),
        (inactive_audit, "active", inactive),
    ):
        expected = {
            **expected_scope, "previous": previous, "phase": result["phase"],
            "revision": result["revision"],
        }
        assert [{key: entry[key] for key in expected} for entry in audit] == [expected]


def rehearse(backend, bundle, scratch):
    sys.path.insert(0, str(backend / "tests/integration"))
    import observer_registry as owner

    api, _ = read_from_filename(str(backend / "contracts/openapi/registry-observer-v1.yaml"))
    validate(api)
    # Default to the owner's authenticated Docker fixture. Native fallback is
    # only for a separately started, disposable authenticated loopback replica set.
    uri = os.getenv("OBSERVER_TEST_MONGO_URI")
    if uri:
        endpoint = urlsplit(uri)
        if (endpoint.scheme != "mongodb" or endpoint.hostname != "127.0.0.1"
                or not endpoint.port or not endpoint.username or not endpoint.password):
            raise SystemExit("OBSERVER_TEST_MONGO_URI must use authenticated MongoDB on 127.0.0.1")
    mongo = nullcontext((uri, None, None)) if uri else owner.fixture_replica_set("registry")
    with chdir(backend), mongo as (mongo_uri, _, _):
        exercise(owner, owner.setup(scratch, mongo_uri), api, bundle)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend_repository", type=Path, help="local Git repo with the pinned commit")
    parser.add_argument("--bundle-root", type=Path, default=ROOT / "contracts")
    args = parser.parse_args()
    bundle = args.bundle_root.resolve()
    with TemporaryDirectory(prefix="observer-admission-") as directory:
        scratch = Path(directory)
        backend = scratch / "backend"
        archive = scratch / "backend.tar"
        subprocess.run(
            ["git", "--no-lazy-fetch", "--no-replace-objects", "-C", str(args.backend_repository), "archive",
             "-o", str(archive),
             BACKEND_REVISION],
            check=True,
        )
        with tarfile.open(archive) as source:
            source.extractall(backend, filter="data")
        lock = backend / "Cargo.lock"
        if sha256(lock.read_bytes()).hexdigest() != BACKEND_LOCK_SHA256:
            raise SystemExit("Archived Cargo.lock does not match the reviewed backend lock")
        # Hosted checks can share their disposable target; standalone runs default to scratch.
        target = Path(os.getenv("CARGO_TARGET_DIR", scratch / "target")).resolve()
        env = {**os.environ, "CARGO_TARGET_DIR": str(target)}
        subprocess.run(["cargo", "build", "--locked", "-p", "registry"], cwd=backend,
                        env=env, check=True)
        os.environ["CARGO_TARGET_DIR"] = env["CARGO_TARGET_DIR"]
        rehearse(backend, bundle, scratch)
        if sha256(lock.read_bytes()).hexdigest() != BACKEND_LOCK_SHA256:
            raise SystemExit("Reviewed backend lock changed during rehearsal")
    print(f"Observer admission verified against {BACKEND_REVISION}: "
          "exact SDK bytes, scoped denials, immutable registration and durable desired state.")


if __name__ == "__main__":
    main()
