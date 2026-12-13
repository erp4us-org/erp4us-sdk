"""Rehearse the SDK client against the exact named and unnamed Master Data v1 owner."""

import argparse
from hashlib import sha256
import importlib.util
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from warehouse_workflow import COMPOSE, replica_set


OWNER = "ef5ea2acb43925ca3f4ca595749cb5cd1b4c6aa5"
OWNER_LOCK = "76d43016f755f8889fe1a5126c591b8e76a18909072206ea132fe43fbe233a4b"
EXEC = COMPOSE + ["exec", "-T", "--user", "10001:10001"]
FIXTURE = "/tmp/workspace-session"


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def write(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")
    path.chmod(0o644)


def identity_fixture(backend, directory):
    module = backend / "tests/integration/identity_fixture.py"
    auth = directory / "auth"
    subprocess.run(
        ["python3", "-B", module], check=True, timeout=30,
        env=dict(os.environ, ERP4US_TEST_IDENTITY_DIR=str(auth), ERP4US_TEST_NOVAMOTION_V2="1"),
    )
    spec = importlib.util.spec_from_file_location("owner_identity_fixture", module)
    identity = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(identity)
    return identity, auth


def start_owner(port, uri, *, names):
    settings = {
        "ERP4US_BIND": f"127.0.0.1:{port}",
        "ERP4US_IDENTITY_POLICY": f"{FIXTURE}/identity-policy.json",
        "ERP4US_ISSUER_JWKS": f"{FIXTURE}/issuer-jwks.json",
        "MASTER_DATA_MONGODB_URI": uri,
    }
    if names:
        settings.update(
            MASTER_DATA_SESSION_DISPLAY_NAMES=f"{FIXTURE}/actor-names.json",
            MASTER_DATA_SESSION_SCOPE_NAMES=f"{FIXTURE}/scope-names.json",
        )
    env_args = [arg for key in settings for arg in ("-e", key)]
    # Forward the fixture MongoDB URI through the environment rather than argv.
    subprocess.run(
        EXEC + ["--detach", *env_args, "mongo", f"{FIXTURE}/master-data"],
        env={**os.environ, **settings}, check=True, timeout=15,
    )
    deadline = monotonic() + 25
    while monotonic() < deadline:
        ready = subprocess.run(
            EXEC + ["mongo", "bash", "-c", 'exec 3<>/dev/tcp/127.0.0.1/"$1"', "--", str(port)],
            capture_output=True, timeout=3,
        )
        if ready.returncode == 0:
            return
        sleep(0.25)
    raise AssertionError("Master Data session fixture did not start")


def verify_sessions(port, cases):
    credentials, expected = zip(*cases)
    proc = subprocess.run(
        EXEC + ["mongo", f"{FIXTURE}/verified_session", f"127.0.0.1:{port}"],
        input="\n".join(credentials) + "\n", text=True, capture_output=True, timeout=30,
    )
    assert proc.returncode == 0 and not proc.stderr, "session example did not complete cleanly"
    assert not any(token in proc.stdout for token in credentials), "example exposed credentials"
    results = [json.loads(line) for line in proc.stdout.splitlines()]
    assert len(results) == len(expected), "each credential must produce one fresh result"
    for index, (actual, wanted) in enumerate(zip(results, expected), start=1):
        assert actual == wanted, f"session result {index} disagrees with the synthetic owner policy"


def prepare_cases(backend, directory):
    identity, auth = identity_fixture(backend, directory)
    policy_path = auth / "identity-policy.json"
    policy = read(policy_path)
    examples = backend / "contracts/examples/identity"
    six = read(examples / "novamotion-session-scope-names.json")
    named_reader = read(examples / "verified-session-v1.json")
    actor_names = {named_reader["actor_id"]: named_reader["display_name"]}
    writer_labels = read(backend / "tests/integration/fixtures/session-scope-names.json")[:3]
    companies = identity.company_catalog()["companies"]
    assert len(six) == len(companies) == 6
    assert {item["organization_name"] for item in six} == {item["name"] for item in companies}
    names = {(item["tenant_id"], item["organization_id"]): item for item in six + writer_labels}
    cross_tenant = "synthetic-session-other-tenant"
    policy["principals"][cross_tenant] = {
        "actor_id": "043b14a5-05a2-42d2-b11b-d14ff60c12ad",
        "grants": [identity.grant(identity.OTHER_TENANT, six[0]["organization_id"], "read")],
    }
    write(policy_path, policy)
    write(auth / "actor-names.json", actor_names)
    write(auth / "scope-names.json", six + writer_labels)

    def token(subject, **claims):
        return identity.token(subject=subject, key=auth / "issuer-test.key", **claims)

    readers = list(map(identity.company_reader, companies))
    subjects = ["synthetic-writer", "synthetic-reader", *readers, cross_tenant, "synthetic-platform"]
    credentials = {
        subject: token(subject, actor_id=policy["principals"][cross_tenant]["actor_id"],
                       display_name="Ignored account claim",
                       tenant_name="Ignored tenant claim", organization_name="Ignored company claim",
                       grants=policy["principals"]["synthetic-writer"]["grants"])
        for subject in subjects
    }
    wrong = token(readers[0], aud="wrong-synthetic-audience")
    unbound = token("synthetic-session-unbound")

    def cases(named):
        def expected(subject):
            principal = policy["principals"][subject]
            grants = [
                {**grant, **(names.get((grant["tenant_id"], grant["organization_id"]), {}) if named else {})}
                for grant in principal["grants"]
            ]
            result = {**principal, "grants": grants}
            if named and principal["actor_id"] in actor_names:
                result["display_name"] = actor_names[principal["actor_id"]]
            return result

        if named:
            assert expected("synthetic-reader") == named_reader
            assert "organization_name" not in expected(cross_tenant)["grants"][0]
        yield from ((credentials[subject], {"session": expected(subject)}) for subject in subjects)
        yield wrong, {"error": "unauthenticated"}
        yield unbound, {"error": "forbidden"}
        yield credentials[readers[0]], {"session": expected(readers[0])}

    return auth, cases


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path)
    parser.add_argument("--master-data", required=True, type=Path)
    parser.add_argument("--example", required=True, type=Path)
    args = parser.parse_args()
    backend = args.backend.resolve()
    git = ["git", "-C", str(backend)]
    assert subprocess.check_output(git + ["rev-parse", "HEAD"], text=True).strip() == OWNER
    assert not subprocess.check_output(git + ["status", "--porcelain"], text=True)
    assert sha256((backend / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK

    with TemporaryDirectory(prefix="workspace-session-") as directory, replica_set() as (port, uris, _):
        auth, cases = prepare_cases(backend, Path(directory))
        subprocess.run(COMPOSE + ["exec", "-T", "mongo", "mkdir", FIXTURE], check=True, timeout=10)
        for path, target in [
            (args.master_data, "master-data"), (args.example, "verified_session"),
            *((auth / name, name) for name in (
                "identity-policy.json", "issuer-jwks.json", "actor-names.json", "scope-names.json",
            )),
        ]:
            subprocess.run(
                COMPOSE + ["cp", str(path.resolve()), f"mongo:{FIXTURE}/{target}"], check=True, timeout=30,
            )
        subprocess.run(
            COMPOSE + ["exec", "-T", "mongo", "chmod", "0555",
                       f"{FIXTURE}/master-data", f"{FIXTURE}/verified_session"],
            check=True, timeout=10,
        )
        # Both binaries run as non-root inside the test container, so this also
        # works when the sandbox cannot reach the daemon's published loopback.
        uri = uris["master_data"].replace(f"127.0.0.1:{port}", "127.0.0.1:27017", 1)
        for owner_port, named in [(8080, True), (8081, False)]:
            start_owner(owner_port, uri, names=named)
            verify_sessions(owner_port, cases(named))
    assert sha256((backend / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK
    print("Verified named and legacy sessions, all six companies, exact scope pairs and signed denials.")


if __name__ == "__main__":
    main()
