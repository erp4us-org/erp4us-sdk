"""Use a disposable authenticated broker and start the observer separately."""

import asyncio
import http.client
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from uuid import uuid4

import nats
from nats.errors import TimeoutError
from nats.js.api import AckPolicy, ConsumerConfig, StorageType

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "contracts/examples/nats/article-registered-v1.json"
STREAM = "ARTICLE_OBSERVER"
DURABLE = "article-observer"
TIMEOUT = 8
OTHER_SCOPE = "5e8e75ce-7cfa-4bfc-a43f-87fd5b577127"


class ArticleObserverTest(unittest.IsolatedAsyncioTestCase):
    async def test_observer_delivery_and_shutdown(self):
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        subject, headers, envelope = (fixture[key] for key in ("subject", "headers", "envelope"))
        other_subject = subject.replace(envelope["tenantId"], OTHER_SCOPE)
        url = os.environ["NATS_TEST_URL"]
        password = os.environ["ARTICLE_OBSERVER_TEST_PASSWORD"]
        admin_password = os.environ["ARTICLE_OBSERVER_TEST_ADMIN_PASSWORD"]
        nc = await nats.connect(
            url, user="test-provisioner", password=admin_password, allow_reconnect=False,
        )
        self.addAsyncCleanup(nc.close)
        js = nc.jetstream()
        await js.add_stream(
            name=STREAM, subjects=[subject, other_subject], storage=StorageType.MEMORY,
        )
        await js.add_consumer(STREAM, ConsumerConfig(
            durable_name=DURABLE, filter_subject=subject, ack_policy=AckPolicy.EXPLICIT,
            ack_wait=2, max_deliver=2, max_ack_pending=1,
        ))
        terminated = await nc.subscribe(f"$JS.EVENT.ADVISORY.CONSUMER.MSG_TERMINATED.{STREAM}.{DURABLE}")
        await nc.flush()

        # Verify the same principal used by the process has no write, raw read
        # or consumer management privileges. A broker PONG alone proves none
        # of those denials: require the actual permission errors as well.
        denied = asyncio.Queue()

        async def record_error(error):
            denied.put_nowait(str(error))

        observer = await nats.connect(
            url, user="test-observer", password=password, allow_reconnect=False,
            error_cb=record_error,
        )
        self.addAsyncCleanup(observer.close)
        for forbidden in (
            subject, other_subject, f"$JS.API.STREAM.MSG.GET.{STREAM}",
            f"$JS.API.CONSUMER.DELETE.{STREAM}.{DURABLE}",
            f"$JS.API.CONSUMER.MSG.NEXT.{STREAM}.other-consumer",
        ):
            await observer.publish(forbidden, b"")
            error = await asyncio.wait_for(denied.get(), TIMEOUT)
            self.assertTrue("permissions violation" in error.lower() and forbidden.lower() in error.lower())
        await observer.subscribe(other_subject)
        error = await asyncio.wait_for(denied.get(), TIMEOUT)
        self.assertTrue("permissions violation" in error.lower() and other_subject in error.lower())
        await observer.close()

        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        config = {
            "NATS_URL": url, "NATS_USER": "test-observer", "NATS_PASSWORD": password,
            "ARTICLE_TENANT_ID": envelope["tenantId"],
            "ARTICLE_ORGANIZATION_ID": envelope["organizationId"],
            "ARTICLE_STREAM": STREAM, "ARTICLE_DURABLE": DURABLE, "ARTICLE_HEALTH_PORT": str(port),
        }
        image = os.environ.get("ARTICLE_OBSERVER_TEST_IMAGE")
        name = f"article-observer-{uuid4().hex}"
        if image:
            command = [
                "docker", "run", "--rm", "--name", name, "--network", "host",
                "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            ]
            for key in config:
                command.extend(("--env", key))
            command.append(image)
        else:
            command = [sys.executable, "-PB", str(ROOT / "examples/article-observer/service.py")]
            config["PYTHONPATH"] = str(ROOT / "tests/contracts")

        def cleanup():
            if image:
                subprocess.run(
                    ["docker", "rm", "-f", name], capture_output=True, timeout=TIMEOUT, check=False,
                )
            if process.poll() is None:
                process.kill()
                process.wait(timeout=TIMEOUT)

        log = tempfile.TemporaryFile(mode="w+b")
        self.addCleanup(log.close)
        process = subprocess.Popen(
            command, cwd=ROOT, env={"PATH": os.defpath, **config},
            stdout=log, stderr=subprocess.STDOUT,
        )
        self.addCleanup(cleanup)

        def health(path):
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=0.5)
            try:
                conn.request("GET", path)
                response = conn.getresponse()
                return response.status, response.read()
            except OSError:
                return None
            finally:
                conn.close()

        async def wait_for(check, description):
            async with asyncio.timeout(TIMEOUT):
                while True:
                    self.assertIsNone(process.poll(), f"observer exited before {description}")
                    if await check():
                        return
                    await asyncio.sleep(0.05)

        async def ready():
            return await asyncio.to_thread(health, "/health/ready") == (200, b"")

        await wait_for(ready, "readiness")
        self.assertEqual(await asyncio.to_thread(health, "/health/live"), (200, b""))
        self.assertEqual(await asyncio.to_thread(health, "/status?private=input"), (404, b""))
        if image:
            user = await asyncio.to_thread(
                subprocess.check_output,
                ["docker", "exec", name, "id", "-u"], timeout=TIMEOUT, text=True,
            )
            self.assertEqual(user.strip(), "10001")

        async def publish(wire_subject=subject, wire_headers=headers, wire_envelope=envelope):
            confirmed = await js.publish(
                wire_subject, json.dumps(wire_envelope).encode(), headers=wire_headers,
            )
            self.assertEqual(confirmed.stream, STREAM)
            self.assertFalse(confirmed.duplicate)
            return confirmed.seq

        def with_identity():
            message_id = str(uuid4())
            return (
                {**headers, "Nats-Msg-Id": message_id, "Erp4us-Message-Id": message_id,
                 "Erp4us-Correlation-Id": message_id},
                {**envelope, "messageId": message_id, "correlationId": message_id},
            )

        first = await publish()
        replay_headers = {**headers, "Nats-Msg-Id": f"replay-{first}-{envelope['messageId']}"}
        replay = await publish(wire_headers=replay_headers)
        foreign_headers, foreign_body = with_identity()
        await publish(
            other_subject, {**foreign_headers, "Erp4us-Tenant-Id": OTHER_SCOPE},
            {**foreign_body, "tenantId": OTHER_SCOPE, "messageType": other_subject},
        )
        expected = [f"observed sequence={first}", f"duplicate sequence={replay}"]
        rejected_sequences = []
        for field, header, value, reason in (
            ("tenantId", "Erp4us-Tenant-Id", OTHER_SCOPE, "invalidEnvelope"),
            ("organizationId", "Erp4us-Organization-Id", OTHER_SCOPE, "outsideAssignment"),
            ("sourceService", "Erp4us-Source", "erp4us.other-service", "outsideAssignment"),
            ("protocolVersion", "Erp4us-Protocol-Version", "1.0.1", "unsupportedProtocol"),
            ("schemaVersion", "Erp4us-Schema-Version", "1.0.1", "unsupportedSchema"),
        ):
            invalid_headers, invalid_body = with_identity()
            sequence = await publish(
                wire_headers={**invalid_headers, header: value},
                wire_envelope={**invalid_body, field: value},
            )
            rejected_sequences.append(sequence)
            expected.append(f"rejected:{reason} sequence={sequence}")
        for sequence in rejected_sequences:
            try:
                advisory = json.loads((await terminated.next_msg(timeout=TIMEOUT)).data)
            except TimeoutError:
                lines = os.pread(log.fileno(), 8192, 0).decode().splitlines()
                safe = [line for line in lines if re.fullmatch(
                    r"(?:observed|duplicate|rejected:[A-Za-z]+) sequence=[0-9]+|serviceFailed",
                    line,
                )]
                self.fail(f"missing termination advisory for sequence {sequence}; outcomes: {safe}")
            self.assertEqual(advisory["stream_seq"], sequence)
            self.assertEqual(advisory["deliveries"], 1)

        # Fill the bounded FIFO with fresh IDs, then replay the evicted first
        # ID. This is a new local observation, not a second business effect.
        for _ in range(128):
            fresh_headers, fresh_body = with_identity()
            sequence = await publish(wire_headers=fresh_headers, wire_envelope=fresh_body)
            expected.append(f"observed sequence={sequence}")
        sequence = await publish(
            wire_headers={**headers, "Nats-Msg-Id": f"replay-{replay}-{envelope['messageId']}"},
        )
        expected.append(f"observed sequence={sequence}")

        async def settled():
            info = await js.consumer_info(STREAM, DURABLE)
            return (
                info.ack_floor.stream_seq == sequence and info.num_ack_pending == 0
                and info.num_pending == 0 and info.delivered.consumer_seq == len(expected)
            )

        await wait_for(settled, "settled deliveries")
        with self.assertRaises(TimeoutError):
            await terminated.next_msg(timeout=0.2)
        if image:
            await asyncio.to_thread(
                subprocess.run,
                ["docker", "stop", "--timeout", "5", name],
                capture_output=True, check=True, timeout=TIMEOUT,
            )
        else:
            process.terminate()
        self.assertEqual(await asyncio.to_thread(process.wait, timeout=TIMEOUT), 0)
        log.seek(0)
        # Compare without echoing unexpected output: it could contain input
        # that a regression failed to redact.
        lines = log.read().decode().splitlines()
        self.assertTrue(lines == [*expected, "stopped"], "unexpected observer output")
        self.assertIsNone(await asyncio.to_thread(health, "/health/live"))
        self.assertTrue(await settled(), "shutdown altered the durable consumer state")

        for override, outcome in (
            ({"ARTICLE_TENANT_ID": OTHER_SCOPE}, b"unexpectedConsumerConfiguration\n"),
            ({"NATS_PASSWORD": f"invalid-{password}"}, b"serviceFailed\n"),
        ):
            result = await asyncio.to_thread(
                subprocess.run,
                command, cwd=ROOT, env={"PATH": os.defpath, **config, **override},
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=TIMEOUT,
            )
            self.assertEqual(result.returncode, 1)
            self.assertTrue(result.stdout == outcome, "unexpected startup diagnostic")


if __name__ == "__main__":
    unittest.main()
