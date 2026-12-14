"""Exercise the Git-pinned Diagnostics restart client against a loopback HTTP fixture."""

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import subprocess
from threading import Thread
from time import time_ns

from consumer import require

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/service-restart-preview.json"
PREVIEW = "/v1/admin/service-restarts:preview"
EXECUTE = "/v1/admin/service-restarts:execute"


def rehearse_restart_wire(executable):
    fixture = json.loads(FIXTURE.read_bytes())
    target, confirmation, outcomes = (fixture[key] for key in ("target", "confirmation", "outcomes"))
    preview = {**fixture["preview"], "expires_at_unix_ms": time_ns() // 1_000_000 + 60_000}
    issued = {"status": 200, "body": preview}
    denied = [
        ("invalid_request", "InvalidRequest"),
        ("unauthenticated", "Unauthenticated"),
        ("permission_denied", "Forbidden"),
        ("target_denied", "TargetDenied"),
        ("host_unavailable", "HostUnavailable"),
        ("owner_unavailable", "OwnerUnavailable"),
        ("uncertain", "RecoveryRequired"),
    ]
    execute_outcomes = [
        ("verified", "Restarted"),
        ("confirmation_required", "ConfirmationRequired"),
        ("stale_snapshot", "StateChanged"),
        ("expired_preview", "PreviewGone"),
        *denied,
    ]
    cases = [
        (name, [outcomes[outcome]], False) for outcome, name in denied
    ] + [
        (name, [issued, outcomes[outcome]], False) for outcome, name in execute_outcomes
    ] + [
        ("Previewed", [issued], True),
        ("Expired", [{"status": 200, "body": {**preview, "expires_at_unix_ms": 0}}], False),
        ("Response(InvalidResponse)", [{"status": 200, "body": {
            **preview, "target": {**target, "deployment_id": "00000000-0000-0000-0000-000000000003"},
        }}], False),
        ("Uncertain(Transport(Exchange))", [issued, None], False),
        ("Uncertain(InvalidResponse)", [issued, {"status": 200, "body": outcomes["uncertain"]["body"]}], False),
        ("Uncertain(InvalidResponse)", [issued, {**outcomes["verified"], "cache": "public"}], False),
        ("Uncertain(ResponseTooLarge)", [issued, {**outcomes["verified"], "length": 65_537}], False),
        ("Uncertain(Status(307))", [issued, {"status": 307, "body": None}], False),
    ]

    def exercise(expected, replies, preview_only):
        requests = []

        class Fixture(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                self.connection.settimeout(4)
                index = len(requests)
                length = int(self.headers["Content-Length"])
                requests.append((
                    self.path,
                    self.headers.get_all("Authorization"),
                    self.headers.get_all("Content-Type"),
                    self.headers.get_all("X-Erp4us-Tenant"),
                    self.headers.get_all("X-Erp4us-Organization"),
                    json.loads(self.rfile.read(length)) if 0 < length <= 1024 else None,
                ))
                require(index < len(replies), "Unexpected retry or new preview")
                reply = replies[index]
                if reply is None:
                    return  # The request was received; the HTTP reply is lost.
                body = b"" if reply["body"] is None else json.dumps(reply["body"]).encode()
                self.send_response(reply["status"])
                self.send_header("Cache-Control", reply.get("cache", "no-store"))
                self.send_header("Content-Length", str(reply.get("length", len(body))))
                if body:
                    self.send_header("Content-Type", "application/json")
                if reply["status"] == 401:
                    self.send_header("WWW-Authenticate", "Bearer")
                if reply["status"] == 307:
                    self.send_header("Location", PREVIEW)
                self.end_headers()
                if "length" not in reply:
                    self.wfile.write(body)

        with HTTPServer(("127.0.0.1", 0), Fixture) as server:
            thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
            thread.start()
            try:
                address = f"127.0.0.1:{server.server_port}"
                result = subprocess.run(
                    [executable, "--restart-wire", address, target["deployment_id"],
                     "preview" if preview_only else "execute"],
                    check=True, capture_output=True, text=True, timeout=10,
                )
            finally:
                server.shutdown()
                thread.join()
        require(result.stdout.strip() == expected, f"Expected {expected}, got {result.stdout.strip()}")
        planned = [(PREVIEW, target), (EXECUTE, confirmation)][:len(replies)]
        require(requests == [
            (path, ["Bearer synthetic-restart-fixture"], ["application/json"], None, None, body)
            for path, body in planned
        ], "Restart client sent unexpected HTTP requests")

    for case in cases:
        exercise(*case)
    print("Verified exact restart target and confirmation, typed denials, expiry, conflict, recovery and no retry.")
