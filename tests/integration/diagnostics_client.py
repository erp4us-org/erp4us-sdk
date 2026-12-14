"""Rehearse the exact SDK Git client against merged Diagnostics and disposable JetStream."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from secrets import token_hex
from select import select
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import time_ns
import tomllib
from uuid import uuid4

from consumer import backend_blob, command, require
from diagnostics_collector import CollectorFixture, POLICY
from diagnostics_restart import rehearse_restart_wire
from locked_http_consumer import SDK, build_http_consumer

OWNER = "bd097bb415b6e44165221bdb46ba24018afc2d5d"  # Backend #619 merge
OWNER_LOCK = "e8eead1bfd5df547d4646ab6174c1c67f8b428171a6d008efe85643095136df7"
OWNER_SPECS = {
    "diagnostics-v1.yaml": "06e6da4f0f0b94700866efdf3f3b3cb4eefcfda030bd0294db03a7a62fcfcb5e",
    "diagnostics-runtime-preview-v1.yaml": "8d2ccc48d2793af9aa0ff3d5297c58e82d025883dfd73cac9654e633c23bcab4",
    "diagnostics-restart-preview-v1.yaml": "f6b78633b81f4c8f7afed39adcdac0ece4f146a52ebb34bd568b69d9cacfbeea",
    "diagnostics-runtime-v2.yaml": "744248e25472a16782fb2bfa62ad99a7f66df0a28632592f0ba703b55b4eab97",
}
HERE = Path(__file__).resolve().parent
COMPOSE = ["docker", "compose", "-f", str(HERE / "compose.diagnostics.yaml")]
EXEC = ["exec", "-T", "--user", "10001:10001"]
ARTIFACT = "/run/erp4us/diagnostics/observation-v1.json"
V2_ARTIFACT = "/run/erp4us/runtime-observation/observation-v2.json"
CONSUMER = "diagnostics-client-proof"
EXAMPLES = SDK / "crates/erp4us-service-runtime/examples"
PROVENANCE = EXAMPLES / "sdk_provenance.py"
METADATA_INPUTS = ("ERP4US_SDK_PROVENANCE_JSON", "ERP4US_BUILD_GIT_SHA", "ERP4US_BUILD_UNIX_MS")


def write_json(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")
    path.chmod(0o644)


def identity_fixture(owner, root):
    sys.path.insert(0, str(owner / "tests/integration"))
    from identity_fixture import (
        AUDIENCE, ISSUER, ORGANIZATION, SCOPED_DEMO_SUBJECT, TENANT, create_issuer,
        scoped_demo_principal, token,
    )

    permissions = ["platform.health.read", "platform.runtime.read", "platform.logs.read", "platform.nats.read"]
    subjects = ["fixture-health", "fixture-runtime", "fixture-logs", "fixture-nats", "fixture-other-logs"]
    principals = {
        subject: {"actor_id": str(uuid4()), "grants": [], "platform_permissions": [permission]}
        for subject, permission in zip(subjects, [*permissions, "platform.logs.read"], strict=True)
    }
    principals["fixture-tenant"] = {
        "actor_id": str(uuid4()),
        "grants": [{"tenant_id": TENANT, "organization_id": ORGANIZATION,
                     "permissions": ["tenant.admin", "platform.service.restart", *permissions]}],
    }
    principals["fixture-restart"] = {
        "actor_id": str(uuid4()), "grants": [], "platform_permissions": ["platform.service.restart"],
    }
    for subject, grant in [("fixture-services", "platform.services.read"),
                           ("fixture-databases", "platform.database.read")]:
        principals[subject] = {
            "actor_id": str(uuid4()), "grants": [], "platform_permissions": [grant],
        }
    principals["fixture-configured-runtime"] = {
        "actor_id": str(uuid4()), "grants": [],
        "platform_permissions": ["platform.services.read", "platform.runtime.read"],
    }
    principals[SCOPED_DEMO_SUBJECT] = scoped_demo_principal()
    key = root / "synthetic-signing.key"
    write_json(root / "issuer-jwks.json", create_issuer(key))
    write_json(root / "identity-policy.json", {"issuer": ISSUER, "audience": AUDIENCE, "principals": principals})
    return [
        *(token(subject=subject, key=key) for subject in subjects),
        token(subject="fixture-tenant", key=key, platform_permissions=[*permissions, "platform.service.restart"]),
        token(subject="fixture-health", key=key, exp=1),
        token(subject="fixture-restart", key=key),
        token(subject="fixture-services", key=key),
        token(subject="fixture-databases", key=key),
        token(subject="fixture-configured-runtime", key=key),
        token(subject=SCOPED_DEMO_SUBJECT, key=key),
    ]


def configure_catalog(root, environment):
    mongo_password = token_hex(24)
    result = subprocess.run(
        [*COMPOSE, "exec", "-T", "mongo", "mongosh", "--nodb", "--norc", "--quiet",
         "--file", "/dev/stdin"],
        env=environment, text=True, capture_output=True, timeout=30, input=f"""
        const password = process.env.MONGO_INITDB_ROOT_PASSWORD;
        const admin = new Mongo("mongodb://fixture_root:" + password + "@mongo:27017/admin").getDB("admin");
        const metrics = admin.getSiblingDB("fixture_metrics");
        metrics.createCollection("empty");
        metrics.empty.createIndex({{kind: 1}}, {{name: "synthetic-withheld-index"}});
        admin.createRole({{
            role: "fixtureMetadata",
            privileges: ["empty", "missing"].map(collection => ({{
                resource: {{db: "fixture_metrics", collection}}, actions: ["collStats", "listIndexes"]
            }})),
            roles: [],
        }});
        admin.createUser({{user: "fixture_metadata", pwd: "{mongo_password}", roles: ["fixtureMetadata"]}});
        print("ready");
        """,
    )
    require(result.returncode == 0 and result.stdout.strip() == "ready", "Could not provision MongoDB fixture")
    write_json(root / "service-catalog.json", {"services": [
        {"id": "diagnostics", "display_name": "Diagnostics", "probe": {"kind": "diagnostics"}},
        {"id": "mongo", "display_name": "MongoDB", "probe": {"kind": "mongodb"}},
        {"id": "worker", "display_name": "Fixture worker", "probe": {"kind": "none"},
         "runtime_service": "worker-process"},
    ]})
    write_json(root / "mongo-allowlist.json", {"databases": [
        {"name": "fixture_metrics", "owner_service": "worker",
         "collections": [{"name": "empty"}, {"name": "missing"}]},
    ]})
    uri_file = root / "mongo-observer-uri"
    uri_file.write_text(f"mongodb://fixture_metadata:{mongo_password}@mongo:27017/admin", encoding="utf-8")
    uri_file.chmod(0o600)


def rehearse(owner, root, owner_exe, client_exe, collector):
    project = os.environ.get("COMPOSE_PROJECT_NAME", "")
    require(re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,62}", project)
            and project not in {"erp4us", "erp4us-preview"}, "Set an isolated COMPOSE_PROJECT_NAME")
    # NATS parses environment values as config tokens; use an alphabetic prefix.
    environment = dict(os.environ, DIAGNOSTICS_TEST_NATS_PASSWORD=f"fixture-{token_hex(24)}",
                       DIAGNOSTICS_TEST_MONGO_ROOT_PASSWORD=token_hex(24))

    def compose(*args):
        subprocess.run([*COMPOSE, *args], env=environment, check=True, timeout=90)

    def start_owner(*, configured=True):
        settings = [
            "-e", f"ERP4US_DIAGNOSTICS_RUNTIME_PROJECT={project}",
            "-e", "ERP4US_DIAGNOSTICS_EVENT_CATALOG_FILE=/proof/event-catalog.json",
        ] if configured else []
        compose(
            *EXEC, "--detach", *settings, "runner", "sh", "-ec",
            'echo "$$" > /tmp/diagnostics.pid; exec /proof/diagnostics >/dev/null 2>&1',
        )

    def stop_owner():
        compose(*EXEC, "runner", "sh", "-ec", 'kill "$(cat /tmp/diagnostics.pid)"')

    def publish(path, destination):
        compose("cp", str(path), f"runner:{destination}.next")
        compose("exec", "-T", "runner", "mv", f"{destination}.next", destination)

    def fixture(*, stale=False, invalid=False, recovered=False):
        now = time_ns() // 1_000_000 - (31_000 if stale else 5)
        records = [
            {"observed_at_unix_ms": now - 1000 + index,
             "service": "manufacturing", "severity": "info", "code": "manufacturing_listening"}
            for index in range(105)
        ]
        if invalid:
            records[0]["raw_message"] = "synthetic-payload-canary"
        path = root / "observation-v1.json"
        write_json(path, {
            "version": 1, "project": project, "observed_at_unix_ms": now,
            "services": {"master-data": "present_running", "article-relay": "absent",
                         "manufacturing": "present_running" if recovered else "present_exited"},
            "logs": {"generation": generation, "first": 101, "records": records},
        })
        publish(path, ARTIFACT)

    observations = CollectorFixture(collector, project)

    def publish_v2(artifact):
        path = root / "observation-v2.json"
        path.write_bytes(observations.payload(artifact))
        path.chmod(0o444)
        publish(path, V2_ARTIFACT)

    generation = str(uuid4())
    credentials = identity_fixture(owner, root)
    try:
        compose("up", "-d", "--wait", "--wait-timeout", "40")
        configure_catalog(root, environment)
        compose("exec", "-T", "runner", "mkdir", "-p", "/proof",
                "/run/erp4us/diagnostics", "/run/erp4us/runtime-observation")
        write_json(root / "event-catalog.json", {"version": 1, "services": POLICY})
        for path, name in [(owner_exe, "diagnostics"), (client_exe, "consumer"),
                           (root / "issuer-jwks.json", "issuer-jwks.json"),
                           (root / "identity-policy.json", "identity-policy.json")]:
            compose("cp", str(path), f"runner:/proof/{name}")
        for name in ("service-catalog.json", "mongo-allowlist.json", "mongo-observer-uri", "event-catalog.json"):
            compose("cp", str(root / name), f"runner:/proof/{name}")
        compose("exec", "-T", "runner", "chown", "10001:10001", "/proof/mongo-observer-uri")
        start_owner(configured=False)
        with subprocess.Popen(
            [*COMPOSE, *EXEC, "runner", "/proof/consumer"], env=environment,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        ) as consumer:
            def step(name):
                consumer.stdin.write(name + "\n")
                consumer.stdin.flush()
                readable, _, _ = select([consumer.stdout], [], [], 40)
                require(readable and consumer.stdout.readline().strip() == name,
                        f"Diagnostics client failed step {name}")

            try:
                # The only bearer input is the client's stdin; outputs are step names.
                consumer.stdin.write("\n".join(credentials) + "\n")
                step("initial")
                stop_owner()
                step("owner-down")
                start_owner()
                step("v2-missing")
                publish_v2(observations.sample())
                step("v2-pending")
                fresh = observations.sample()
                publish_v2(fresh)
                step("v2-fresh")
                publish_v2({**fresh, "project": "foreign-project"})
                step("v2-foreign")
                publish_v2(observations.sample(replacement=True))
                step("v2-reset")
                publish_v2(observations.sample(replacement=True))
                step("v2-recovered")
                stale = observations.sample(replacement=True, expired=True)
                stale["versions"] = {
                    "state": "available", "observed_at_unix_ms": time_ns() // 1_000_000,
                    "installed": {"platform_version": "0.1.0-alpha.1", "manifest_sha256": "1" * 64},
                    "candidate": {"state": "verified", "platform_version": "0.1.0-alpha.2",
                                  "manifest_sha256": "2" * 64, "relation": "newer"},
                }
                publish_v2(stale)
                step("v2-stale")
                fixture()
                step("fresh")
                fixture(stale=True)
                step("stale")
                compose("stop", "-t", "5", "nats")
                step("broker-down")
                compose("start", "nats")
                step("broker-up")
                compose("stop", "-t", "5", "mongo")
                step("mongo-down")
                compose("start", "mongo")
                step("mongo-up")
                fixture(invalid=True)
                step("invalid")
                stop_owner()
                step("owner-down")
                fixture(recovered=True)
                start_owner()
                step("owner-up")
                consumer.stdin.close()
                require(consumer.wait(timeout=10) == 0, "Diagnostics client failed")
            finally:
                if consumer.poll() is None:
                    consumer.kill()
    finally:
        compose("down", "--volumes")
    print("Verified live Diagnostics grants, freshness, catalog, MongoDB metadata, logs and recovery.")


def build_environment(root):
    target, = (line.split()[1] for line in command("rustc", "-vV", cwd=root, capture=True).splitlines()
               if line.startswith("host: "))
    provenance = command(
        sys.executable, "-B", str(PROVENANCE), "--package", CONSUMER, "--target", target,
        cwd=root, capture=True,
    )
    return {**os.environ, "ERP4US_SDK_PROVENANCE_JSON": provenance.strip(),
            "ERP4US_BUILD_GIT_SHA": "1" * 40, "ERP4US_BUILD_UNIX_MS": "1234"}


def check_metadata(executable, root, revision):
    metadata = json.loads(command(str(executable), "--metadata", cwd=root, capture=True))
    require(metadata["service_id"] == CONSUMER and metadata["service_version"] == "0.0.0",
            "Shared metadata should report the caller's package and service ID")
    require(metadata["build_git_sha"] == "1" * 40 and metadata["built_at_unix_ms"] == 1234
            and metadata["started_at_unix_ms"] > 1234,
            "Shared metadata should preserve injected and independently observed times")
    packages = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    expected = {(pkg["name"], pkg["version"], revision)
                for pkg in packages if pkg.get("source", "").endswith(f"#{revision}")}
    crates = metadata["sdk_crates"]
    require(crates is not None and {(p["name"], p["version"], p["git_revision"]) for p in crates} == expected
            and len(crates) == len(expected) == 3, "Shared metadata should contain all exact SDK dependencies")
    env = {key: value for key, value in os.environ.items() if key not in METADATA_INPUTS}
    unknown = json.loads(command("cargo", "run", "--locked", "--quiet", "--", "--metadata",
                                 cwd=root, capture=True, env=env))
    require(unknown["service_version"] == "0.0.0" and unknown["service_id"] == CONSUMER
            and unknown["started_at_unix_ms"] > 1234
            and all(unknown[key] is None for key in ("build_git_sha", "built_at_unix_ms", "sdk_crates")),
            "Optional provenance must be unknown when it is not injected")
    print("Verified executable metadata against the independent per-crate Cargo Git lock entries.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner", type=Path, help=f"Clean Diagnostics owner checkout at {OWNER}")
    parser.add_argument("sdk_revision", help="Full Git SHA of the candidate SDK")
    parser.add_argument("--collector", type=Path, help="Local copy of the exact Platform #244 collector")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--consumer-build-only", action="store_true")
    mode.add_argument("--restart-wire-only", action="store_true")
    args = parser.parse_args()
    if not (args.consumer_build_only or args.restart_wire_only) and not args.collector:
        parser.error("--collector is required for the live rehearsal")
    owner = args.owner.resolve()
    require(command("git", "rev-parse", "HEAD", cwd=owner, capture=True).strip() == OWNER
            and not command("git", "status", "--porcelain", cwd=owner, capture=True),
            f"The owner checkout must be clean at {OWNER}")
    for spec, digest in OWNER_SPECS.items():
        require(sha256(backend_blob(owner, OWNER, f"contracts/openapi/{spec}")).hexdigest() == digest,
                f"Diagnostics OpenAPI digest mismatch: {spec}")
    with TemporaryDirectory(prefix="diagnostics-client-") as directory:
        root = Path(directory)
        exe, consumer_lock = build_http_consumer(
            owner, OWNER, OWNER_LOCK, args.sdk_revision, root, HERE / "diagnostics_client.rs",
            CONSUMER, ("erp4us-diagnostics", "erp4us-service-runtime"),
            features={"erp4us-diagnostics": ["restart"], "erp4us-service-runtime": ["metadata"]},
            build_environment=build_environment,
            additional_sources=(HERE / "configured_diagnostics_client.rs", EXAMPLES / "service_metadata.rs"),
        )
        if not args.consumer_build_only:
            rehearse_restart_wire(exe)
        if not (args.consumer_build_only or args.restart_wire_only):
            target = Path(os.environ["CARGO_TARGET_DIR"])
            require(target.is_absolute() and (target / "debug/diagnostics").is_file(),
                    "Set an absolute CARGO_TARGET_DIR and build the locked Diagnostics owner first")
            rehearse(owner, root, target / "debug/diagnostics", exe, args.collector.resolve())
        check_metadata(exe, root, args.sdk_revision)
        require((root / "Cargo.lock").read_bytes() == consumer_lock, "Standalone consumer lock changed")
    require((SDK / "Cargo.lock").read_bytes() == backend_blob(SDK, args.sdk_revision, "Cargo.lock"),
            "SDK lock changed during verification")
    require(sha256((owner / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK,
            "Owner lock changed during verification")


if __name__ == "__main__":
    main()
