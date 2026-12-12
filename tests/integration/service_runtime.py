"""Rehearse the runtime example against the existing disposable MongoDB fixture."""

import argparse
from contextlib import contextmanager
from http.client import HTTPConnection
import json
import selectors
import signal
import subprocess
from time import monotonic, sleep
from urllib.parse import urlsplit

from warehouse_workflow import COMPOSE, replica_set


def fixture_env(**settings):
    return {
        "ERP4US_RUNTIME_BIND": "127.0.0.1:0",
        "ERP4US_RUNTIME_READINESS_MS": "250",
        **settings,
    }


def check_invalid_config(example):
    sentinel = "synthetic-private-value"
    for settings, reason in [
        ({}, "ERP4US_RUNTIME_MONGO_URI is required"),
        ({"ERP4US_RUNTIME_BIND": sentinel}, "ERP4US_RUNTIME_BIND is invalid"),
        ({"ERP4US_RUNTIME_READINESS_MS": sentinel}, "ERP4US_RUNTIME_READINESS_MS is invalid"),
        ({"ERP4US_RUNTIME_MONGO_URI": f"bad://fixture:{sentinel}@127.0.0.1"},
         "invalid MongoDB client configuration"),
    ]:
        run = subprocess.run(
            [example], env=fixture_env(**settings), capture_output=True, text=True, timeout=10,
        )
        assert run.returncode == 1, "invalid config must fail startup"
        assert reason in run.stderr, "expected sanitized startup diagnostic"
        assert sentinel not in run.stdout + run.stderr, "startup leaked configuration"


@contextmanager
def service(example, uri):
    with subprocess.Popen(
        [example], env=fixture_env(ERP4US_RUNTIME_MONGO_URI=uri),
        stderr=subprocess.PIPE, text=True,
    ) as process:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stderr, selectors.EVENT_READ)
                assert selector.select(10), "no startup diagnostic"
            entry = json.loads(process.stderr.readline())["fields"]
            assert entry["message"] == "Example service listening"
            host, port = entry["address"].rsplit(":", 1)
            assert host == "127.0.0.1"
            yield process, int(port)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)


def probe(port, path):
    connection = HTTPConnection("127.0.0.1", port, timeout=2)
    try:
        connection.request("GET", f"/health/{path}")
        response = connection.getresponse()
        assert response.getheader("Cache-Control") == "no-store"
        assert response.read() == b"", "health response exposed details"
        return response.status
    finally:
        connection.close()


def wait_ready(port):
    deadline = monotonic() + 10
    while monotonic() < deadline:
        if probe(port, "ready") == 204:
            return
        sleep(0.1)
    raise AssertionError("readiness did not recover")


def stop(process, sig, uri):
    process.send_signal(sig)
    _, diagnostic = process.communicate(timeout=12)
    assert process.returncode == 0, "graceful exit failed"
    assert "Example service draining" in diagnostic
    assert "Example service stopped" in diagnostic
    assert urlsplit(uri).password not in diagnostic, "shutdown leaked credentials"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--example", required=True)
    args = parser.parse_args()
    check_invalid_config(args.example)
    with replica_set(extra_owners=("runtime_example",)) as (_, uris, _):
        uri = uris["runtime_example"]
        denied = uri.replace(urlsplit(uri).password, "synthetic-wrong-password", 1)
        with service(args.example, denied) as (process, port):
            assert probe(port, "live") == 204
            assert probe(port, "ready") == 503
            stop(process, signal.SIGINT, denied)

        with service(args.example, uri) as (process, port):
            wait_ready(port)
            # Stop the fixture's mongod without closing its sockets or requiring a cgroup freezer.
            subprocess.run(COMPOSE + ["kill", "-s", "SIGSTOP", "mongo"], check=True, timeout=15)
            try:
                assert probe(port, "ready") == 503
                assert probe(port, "ready") == 503
                assert probe(port, "live") == 204
            finally:
                subprocess.run(COMPOSE + ["kill", "-s", "SIGCONT", "mongo"], check=True, timeout=15)
            wait_ready(port)
            stop(process, signal.SIGTERM, uri)
    print("Runtime configuration, authenticated readiness, outage/recovery and signals passed")


if __name__ == "__main__":
    main()
