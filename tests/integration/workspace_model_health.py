"""Check the exact Registry owner's health bytes with independent Python and Rust readers."""

import argparse
from copy import deepcopy
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory


SDK = Path(__file__).resolve().parents[2]
OWNER_REVISION = "c6b990b2f03584eb44768d5e02ba85544cda3a9c"
HEALTH = "/v1/admin/workspace-model-health"


def capability(configured, usable, reason):
    return {"configured": configured, "usable": usable, "reason": reason}


def request(port, token):
    connection = HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request("GET", HEALTH, headers={"Authorization": f"Bearer {token}"})
        response = connection.getresponse()
        assert response.getheader("Cache-Control") == "no-store"
        body = response.read(4097)
        assert len(body) <= 4096, "oversized model health response"
        return response.status, body
    finally:
        connection.close()


def prove(backend, directory, target, codec):
    sys.path.insert(0, str(backend / "tests/integration"))
    os.environ["CARGO_TARGET_DIR"] = str(target)
    from observer_registry import identity, registry, setup

    def decode(reader, status, body):
        return subprocess.check_output([codec, reader, str(status)], input=body, timeout=5)

    with socket.socket() as sentinel, socket.socket() as unused_mongo:
        sentinel.bind(("127.0.0.1", 0))
        sentinel.listen()
        sentinel.setblocking(False)
        endpoint = f"127.0.0.1:{sentinel.getsockname()[1]}"
        # Registry initializes a driver client. This route never uses its store.
        unused_mongo.bind(("127.0.0.1", 0))
        env = setup(directory, f"mongodb://127.0.0.1:{unused_mongo.getsockname()[1]}/registry")
        policy_path = Path(env["ERP4US_IDENTITY_POLICY"])
        policy = json.loads(policy_path.read_bytes())
        policy["principals"]["synthetic-writer"]["platform_permissions"] = ["platform.health.read"]
        policy_path.write_text(json.dumps(policy))
        allowed = identity.token()
        denied = identity.token(subject="synthetic-reader")

        config_path = directory / "workspace.json"
        env["ERP4US_WORKSPACE_INTENT_CONFIG"] = str(config_path)
        config = {"master_data": endpoint, "inventory": endpoint}
        secret_path = directory / "synthetic-token-file"
        secret = "synthetic-health-redaction-canary"
        secret_path.write_text(secret + "\n")
        missing_path = directory / "synthetic-missing-token-file"
        model = {
            "scope": {"tenant": identity.TENANT, "organization": identity.ORGANIZATION},
            "egress": "loopback_no_upstream",
            "calls_per_minute": 4,
            "routes": {"fast": "chat-fixture", "embedding": "vector-fixture"},
            "profiles": {
                "chat-fixture": {"capability": "text", "openai": {
                    "endpoint": endpoint, "model": "synthetic-chat", "max_input_tokens": 1024,
                    "secret_file": str(secret_path),
                }},
                "vector-fixture": {"capability": "embedding", "openai": {
                    "endpoint": endpoint, "model": "synthetic-vector", "max_input_tokens": 512,
                }, "embedding": {
                    "dimensions": 768, "max_batch_size": 8, "index_version": "fixture-index-v1",
                    "index": {"model_id": "synthetic-vector", "dimensions": 768,
                              "index_version": "fixture-index-v1"},
                }},
            },
        }
        private_values = (
            endpoint, secret, str(secret_path), str(missing_path), "chat-fixture", "vector-fixture",
            "synthetic-chat", "synthetic-vector", "fixture-index-v1",
        )

        def verify(config, fast, chat, embedding, error=None):
            legacy = {"fast": fast, "embedding": "disabled", "last_observation": None,
                      "configuration_error": error}
            expected = legacy | {"capabilities": {"chat": chat, "embedding": embedding}}
            config_path.write_text(json.dumps(config))
            with registry(env, forbidden_log_text=private_values) as (port, _):
                status, body = request(port, allowed)
                assert status == 200, (fast, status)
                assert all(value.encode() not in body for value in private_values), (
                    "model health exposed private configuration"
                )
                decoded = json.loads(body)
                assert decoded == expected, fast
                for name, status_fields in decoded["capabilities"].items():
                    # Python equality alone treats the integers 0 and 1 as booleans.
                    assert isinstance(status_fields["configured"], bool), (fast, name)
                    assert isinstance(status_fields["usable"], bool), (fast, name)
                assert json.loads(decode("current", status, body)) == expected, fast
                assert json.loads(decode("legacy", status, body)) == legacy, fast
                status, body = request(port, denied)
                assert status == 403 and not body, "expected bodyless denial for ungranted reader"
                assert decode("denied", status, body) == b""

        off = capability(False, False, "disabled")
        unrouted = capability(False, False, "unrouted")
        no_transport = capability(True, False, "adapter_unavailable")
        verify(config, "disabled", off, off)
        verify(config | {"model": model | {"routes": {}}}, "unrouted", unrouted, unrouted)
        verify(config | {"model": model}, "configured", capability(True, True, None), no_transport)
        invalid = deepcopy(model)
        invalid["profiles"]["chat-fixture"]["openai"]["secret_file"] = str(missing_path)
        verify(config | {"model": invalid}, "misconfigured",
               capability(True, False, "invalid_secret"), no_transport, error="invalid_secret")

        try:
            connection, _ = sentinel.accept()
        except BlockingIOError:
            pass
        else:
            connection.close()
            raise AssertionError("health opened a connection to a configured model or business owner")


def run(backend):
    def git(*args):
        return subprocess.check_output(["git", "-C", backend, *args], text=True, timeout=10)

    if git("rev-parse", "HEAD").strip() != OWNER_REVISION or git("status", "--porcelain"):
        raise ValueError(f"Need a clean Registry owner checkout at {OWNER_REVISION}")

    with TemporaryDirectory(prefix="workspace-model-health-") as scratch:
        directory = Path(scratch)
        target = Path(os.environ.get("CARGO_TARGET_DIR", directory / "target")).resolve()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target))
        for root, args in (
            (backend, ["-p", "registry"]),
            (SDK, ["-p", "erp4us-messaging", "--example", "workspace_model_health_reader"]),
        ):
            subprocess.run(["cargo", "build", "--locked", *args], cwd=root, env=env,
                           check=True, timeout=900)
        prove(backend, directory, target, target / "debug/examples/workspace_model_health_reader")
    print("Registry health: Rust and Python checked AI-off, unrouted, unavailable transport, "
          "redacted configuration failure and role denial.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run the Registry health proof with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"clean Backend checkout at {OWNER_REVISION}")
    run(parser.parse_args().backend.resolve())
