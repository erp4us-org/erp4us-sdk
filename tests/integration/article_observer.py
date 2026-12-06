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
from contextlib import asynccontextmanager
from dataclasses import replace
from pathlib import Path
from urllib.parse import urlsplit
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


@asynccontextmanager
async def broker_link(url):
    """Forward only the observer connection so it can be cut independently."""
    endpoint = urlsplit(url)

    async def forward(reader, writer):
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()

    async def relay(reader, writer):
        upstream = None
        try:
            peer, upstream = await asyncio.open_connection(endpoint.hostname, endpoint.port)
            async with asyncio.TaskGroup() as pipes:
                outgoing = pipes.create_task(forward(reader, upstream))
                incoming = pipes.create_task(forward(peer, writer))
                _, pending = await asyncio.wait(
                    (outgoing, incoming), return_when=asyncio.FIRST_COMPLETED,
                )
                for task in pending:
                    task.cancel()
        finally:
            writer.close()
            if upstream is not None:
                upstream.close()

    async with asyncio.TaskGroup() as links:
        server = await asyncio.start_server(
            lambda reader, writer: links.create_task(relay(reader, writer)),
            "127.0.0.1", 0,
        )
        try:
            yield f"nats://127.0.0.1:{server.sockets[0].getsockname()[1]}"
        finally:
            server.close()
            server.close_clients()
            await server.wait_closed()


class ArticleObserverTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        self.subject, self.headers, self.envelope = (
            fixture[key] for key in ("subject", "headers", "envelope")
        )
        self.other_subject = self.subject.replace(self.envelope["tenantId"], OTHER_SCOPE)
        self.url = os.environ["NATS_TEST_URL"]
        self.password = os.environ["ARTICLE_OBSERVER_TEST_PASSWORD"]
        self.nc = await nats.connect(
            self.url, user="test-provisioner",
            password=os.environ["ARTICLE_OBSERVER_TEST_ADMIN_PASSWORD"], allow_reconnect=False,
        )
        self.addAsyncCleanup(self.nc.close)
        self.js = self.nc.jetstream()
        await self.js.add_stream(
            name=STREAM, subjects=[self.subject, self.other_subject], storage=StorageType.MEMORY,
        )
        self.addAsyncCleanup(self.js.delete_stream, STREAM)
        self.assignment = (await self.js.add_consumer(STREAM, ConsumerConfig(
            durable_name=DURABLE, filter_subject=self.subject, ack_policy=AckPolicy.EXPLICIT,
            ack_wait=2, max_deliver=2, max_ack_pending=1,
        ))).config
        self.image = os.environ.get("ARTICLE_OBSERVER_TEST_IMAGE")

    def start_observer(self, **overrides):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        config = {
            "NATS_URL": self.url, "NATS_USER": "test-observer", "NATS_PASSWORD": self.password,
            "ARTICLE_TENANT_ID": self.envelope["tenantId"],
            "ARTICLE_ORGANIZATION_ID": self.envelope["organizationId"],
            "ARTICLE_STREAM": STREAM, "ARTICLE_DURABLE": DURABLE, "ARTICLE_HEALTH_PORT": str(port),
            **overrides,
        }
        name = f"article-observer-{uuid4().hex}"
        if self.image:
            command = [
                "docker", "run", "--rm", "--name", name, "--network", "host",
                "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            ]
            for key in config:
                command.extend(("--env", key))
            command.append(self.image)
        else:
            command = [sys.executable, "-PB", str(ROOT / "examples/article-observer/service.py")]
            config["PYTHONPATH"] = os.pathsep.join(
                str(ROOT / directory) for directory in ("tests/contracts", "examples/article-observer")
            )

        async def cleanup():
            if self.image:
                await asyncio.to_thread(
                    subprocess.run,
                    ["docker", "rm", "-f", name], capture_output=True, timeout=TIMEOUT, check=False,
                )
            if process.poll() is None:
                process.kill()
                await asyncio.to_thread(process.wait, timeout=TIMEOUT)

        log = tempfile.TemporaryFile(mode="w+b")
        self.addCleanup(log.close)
        process = subprocess.Popen(
            command, cwd=ROOT, env={"PATH": os.defpath, **config},
            stdout=log, stderr=subprocess.STDOUT,
        )
        self.addAsyncCleanup(cleanup)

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

        return process, log, health, name

    async def wait_for(self, check, description, *, process=None):
        try:
            async with asyncio.timeout(TIMEOUT):
                while True:
                    if process is not None:
                        self.assertIsNone(process.poll(), f"observer exited before {description}")
                    if await check():
                        return
                    await asyncio.sleep(0.05)
        except asyncio.TimeoutError:
            self.fail(f"timed out waiting for {description}")

    async def wait_ready(self, process, health):
        async def ready():
            return await asyncio.to_thread(health, "/health/ready") == (200, b"")

        await self.wait_for(ready, "readiness", process=process)

    async def stop_observer(self, process, name):
        if self.image:
            await asyncio.to_thread(
                subprocess.run,
                ["docker", "stop", "--timeout", "5", name],
                capture_output=True, check=True, timeout=TIMEOUT,
            )
        else:
            process.terminate()

    async def assert_exit(self, process, log, status, *expected_outputs):
        self.assertEqual(await asyncio.to_thread(process.wait, timeout=TIMEOUT), status)
        log.seek(0)
        # Never echo unexpected output: it may contain input a regression
        # failed to redact.
        allowed = {("\n".join(lines) + "\n").encode() for lines in expected_outputs}
        self.assertTrue(log.read() in allowed, "unexpected observer output")

    async def publish(self, subject, headers, envelope):
        confirmed = await self.js.publish(subject, json.dumps(envelope).encode(), headers=headers)
        self.assertEqual(confirmed.stream, STREAM)
        self.assertFalse(confirmed.duplicate)
        return confirmed.seq

    def fresh_event(self):
        message_id = str(uuid4())
        return (
            {**self.headers, "Nats-Msg-Id": message_id, "Erp4us-Message-Id": message_id,
             "Erp4us-Correlation-Id": message_id},
            {**self.envelope, "messageId": message_id, "correlationId": message_id},
        )

    async def test_observer_delivery_and_shutdown(self):
        subject, headers, envelope = self.subject, self.headers, self.envelope
        other_subject = self.other_subject
        terminated = await self.nc.subscribe(
            f"$JS.EVENT.ADVISORY.CONSUMER.MSG_TERMINATED.{STREAM}.{DURABLE}",
        )
        await self.nc.flush()

        # Verify the same principal used by the process has no write, raw read
        # or consumer management privileges. Require actual permission errors.
        denied = asyncio.Queue()

        async def record_error(error):
            denied.put_nowait(str(error))

        observer = await nats.connect(
            self.url, user="test-observer", password=self.password, allow_reconnect=False,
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

        process, log, health, name = self.start_observer()
        await self.wait_ready(process, health)
        self.assertEqual(await asyncio.to_thread(health, "/health/live"), (200, b""))
        self.assertEqual(await asyncio.to_thread(health, "/status?private=input"), (404, b""))
        if self.image:
            user = await asyncio.to_thread(
                subprocess.check_output,
                ["docker", "exec", name, "id", "-u"], timeout=TIMEOUT, text=True,
            )
            self.assertEqual(user.strip(), "10001")

        first = await self.publish(subject, headers, envelope)
        replay_headers = {**headers, "Nats-Msg-Id": f"replay-{first}-{envelope['messageId']}"}
        replay = await self.publish(subject, replay_headers, envelope)
        foreign_headers, foreign_body = self.fresh_event()
        await self.publish(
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
            invalid_headers, invalid_body = self.fresh_event()
            sequence = await self.publish(
                subject, {**invalid_headers, header: value}, {**invalid_body, field: value},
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
            sequence = await self.publish(subject, *self.fresh_event())
            expected.append(f"observed sequence={sequence}")
        sequence = await self.publish(
            subject, {**headers, "Nats-Msg-Id": f"replay-{replay}-{envelope['messageId']}"}, envelope,
        )
        expected.append(f"observed sequence={sequence}")

        async def settled():
            info = await self.js.consumer_info(STREAM, DURABLE)
            return (
                info.ack_floor.stream_seq == sequence and info.num_ack_pending == 0
                and info.num_pending == 0 and info.delivered.consumer_seq == len(expected)
            )

        await self.wait_for(settled, "settled deliveries", process=process)
        with self.assertRaises(TimeoutError):
            await terminated.next_msg(timeout=0.2)
        await self.stop_observer(process, name)
        await self.assert_exit(process, log, 0, [*expected, "stopped"])
        self.assertIsNone(await asyncio.to_thread(health, "/health/live"))
        self.assertTrue(await settled(), "shutdown altered the durable consumer state")

        process, log, _, _ = self.start_observer(ARTICLE_TENANT_ID=OTHER_SCOPE)
        await self.assert_exit(process, log, 1, ["unexpectedConsumerConfiguration"])

    async def test_observer_disconnect_and_reassigned_consumer(self):
        async def progress():
            return await self.js.consumer_info(STREAM, DURABLE)

        async with broker_link(self.url) as url:
            process, log, health, _ = self.start_observer(NATS_URL=url)
            await self.wait_ready(process, health)
            first = await self.publish(self.subject, self.headers, self.envelope)

            async def waiting_after_ack():
                info = await progress()
                return (
                    info.ack_floor.stream_seq == first and info.num_ack_pending == 0
                    and info.num_waiting == 1
                )

            await self.wait_for(waiting_after_ack, "confirmed ACK followed by an idle pull", process=process)
            before_loss = await progress()

        async def not_ready():
            status = await asyncio.to_thread(health, "/health/ready")
            # Shutdown can close the listener before the next HTTP probe.
            return status in (None, (503, b""))

        await self.wait_for(not_ready, "loss of readiness after the broker disconnect")
        # A disconnect can fail the outstanding pull or be noticed between pulls.
        await self.assert_exit(
            process, log, 1,
            [f"observed sequence={first}", "serviceFailed"],
            [f"observed sequence={first}", "brokerUnavailable"],
        )
        self.assertIsNone(await asyncio.to_thread(health, "/health/live"))
        after_loss = await progress()
        self.assertEqual(after_loss.ack_floor, before_loss.ack_floor)
        self.assertEqual(after_loss.delivered, before_loss.delivered)

        pending = await self.publish(self.subject, *self.fresh_event())
        foreign_headers, foreign_body = self.fresh_event()
        await self.publish(
            self.other_subject, {**foreign_headers, "Erp4us-Tenant-Id": OTHER_SCOPE},
            {**foreign_body, "tenantId": OTHER_SCOPE, "messageType": self.other_subject},
        )
        changed = await self.js.add_consumer(
            STREAM, replace(self.assignment, filter_subject=self.other_subject),
        )
        self.assertEqual(changed.config.filter_subject, self.other_subject)
        self.assertEqual(changed.num_pending, 1)

        process, log, _, _ = self.start_observer()
        await self.assert_exit(process, log, 1, ["unexpectedConsumerConfiguration"])
        rejected = await progress()
        self.assertEqual(rejected.delivered, changed.delivered)
        self.assertEqual(rejected.ack_floor, changed.ack_floor)
        self.assertEqual(rejected.num_pending, changed.num_pending)
        self.assertEqual(rejected.num_ack_pending, 0)

        restored = await self.js.add_consumer(STREAM, self.assignment)
        self.assertEqual(restored.created, before_loss.created)
        self.assertEqual(restored.ack_floor, before_loss.ack_floor)
        self.assertEqual(restored.config.ack_policy, AckPolicy.EXPLICIT)
        self.assertEqual(restored.num_pending, 1)

        process, log, _, _ = self.start_observer(NATS_PASSWORD=f"invalid-{self.password}")
        await self.assert_exit(process, log, 1, ["serviceFailed"])
        unauthorized = await progress()
        self.assertEqual(unauthorized.delivered, restored.delivered)
        self.assertEqual(unauthorized.ack_floor, restored.ack_floor)
        self.assertEqual(unauthorized.num_pending, 1)
        self.assertEqual(unauthorized.num_ack_pending, 0)

        process, log, health, name = self.start_observer()
        await self.wait_ready(process, health)

        async def recovered():
            info = await progress()
            return (
                info.ack_floor.stream_seq == pending
                and info.ack_floor.consumer_seq == before_loss.ack_floor.consumer_seq + 1
                and info.num_ack_pending == 0 and info.num_pending == 0
            )

        await self.wait_for(recovered, "ACK of only the retained in-scope event", process=process)
        await self.stop_observer(process, name)
        await self.assert_exit(process, log, 0, [f"observed sequence={pending}", "stopped"])
        self.assertTrue(await recovered(), "shutdown altered the recovered consumer state")
        self.assertEqual((await self.js.stream_info(STREAM)).state.messages, 3)


if __name__ == "__main__":
    unittest.main()
