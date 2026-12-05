"""Exercise the independent Article reader against the disposable JetStream broker."""

import json
import os
import unittest
from pathlib import Path
from uuid import uuid4

import nats
from nats.errors import TimeoutError
from nats.js.api import AckPolicy, ConsumerConfig, StorageType

from article_reader import RejectedMessage, read_article

FIXTURE = (
    Path(__file__).resolve().parents[2] / "contracts/examples/nats/article-registered-v1.json"
)
STREAM = "ARTICLE_READER_TEST"
ACK_WAIT = 1
TIMEOUT = 5


class ArticleJetStreamTest(unittest.IsolatedAsyncioTestCase):
    async def test_canonical_delivery_redelivery_and_permanent_rejection(self):
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        subject, headers, envelope = (fixture[key] for key in ("subject", "headers", "envelope"))
        nc = await nats.connect(
            os.environ["NATS_TEST_URL"], connect_timeout=TIMEOUT, allow_reconnect=False
        )
        self.addAsyncCleanup(nc.close)
        js = nc.jetstream(timeout=TIMEOUT)
        await js.add_stream(name=STREAM, subjects=[subject], storage=StorageType.MEMORY)
        subscription = await js.pull_subscribe(
            subject,
            stream=STREAM,
            durable="python-article-reader",
            config=ConsumerConfig(
                ack_policy=AckPolicy.EXPLICIT,
                ack_wait=ACK_WAIT,
                max_deliver=2,
                max_ack_pending=1,
            ),
        )

        # The in-memory projection is also the inbox, for this test process only.
        effects = {}
        rejected = []

        async def publish(wire_headers, wire_envelope):
            body = json.dumps(wire_envelope).encode("utf-8")
            published = await js.publish(subject, body, headers=wire_headers)
            self.assertEqual(published.stream, STREAM)
            self.assertFalse(published.duplicate)
            return published.seq, body

        async def receive(delivery, expected_headers, expected_body, sequence):
            (message,) = await subscription.fetch(1, timeout=TIMEOUT)
            self.assertEqual(message.subject, subject)
            self.assertEqual(message.headers, expected_headers)
            self.assertEqual(message.data, expected_body)
            self.assertEqual(message.metadata.sequence.stream, sequence)
            self.assertEqual(message.metadata.num_delivered, delivery)
            return message

        def apply(message):
            decoded = read_article(message.subject, list(message.headers.items()), message.data)
            key = tuple(decoded[field] for field in ("tenantId", "organizationId", "messageId"))
            effects.setdefault(key, decoded["payload"])

        sequence, body = await publish(headers, envelope)
        first = await receive(1, headers, body, sequence)
        apply(first)
        key = (envelope["tenantId"], envelope["organizationId"], envelope["messageId"])
        self.assertEqual(effects, {key: envelope["payload"]})
        # Simulate interruption after applying the effect, before ACK. Do not republish.
        repeated = await receive(2, headers, body, sequence)
        apply(repeated)
        self.assertEqual(effects, {key: envelope["payload"]})
        await repeated.ack_sync(timeout=TIMEOUT)

        for field, header, value, rejection in (
            ("tenantId", "Erp4us-Tenant-Id", envelope["organizationId"], "invalidEnvelope"),
            ("protocolVersion", "Erp4us-Protocol-Version", "1.0.1", "unsupportedProtocol"),
            ("schemaVersion", "Erp4us-Schema-Version", "1.0.1", "unsupportedSchema"),
        ):
            with self.subTest(field=field):
                # Give each negative publication its own wire identity so broker
                # publish deduplication cannot swallow the invalid message.
                message_id = str(uuid4())
                invalid_envelope = {
                    **envelope,
                    field: value,
                    "messageId": message_id,
                    "correlationId": message_id,
                }
                invalid_headers = {
                    **headers,
                    header: value,
                    "Nats-Msg-Id": message_id,
                    "Erp4us-Message-Id": message_id,
                    "Erp4us-Correlation-Id": message_id,
                }
                sequence, body = await publish(invalid_headers, invalid_envelope)
                message = await receive(1, invalid_headers, body, sequence)
                with self.assertRaises(RejectedMessage) as error:
                    apply(message)
                self.assertEqual(error.exception.outcome, rejection)
                self.assertEqual(effects, {key: envelope["payload"]})
                # Simulated quarantine: retain only the stream sequence and reason before TERM.
                rejected.append((message.metadata.sequence.stream, error.exception.outcome))
                await message.term()

        self.assertEqual(len(rejected), 3)
        with self.assertRaises(TimeoutError):
            await subscription.fetch(1, timeout=ACK_WAIT + 1)
        consumer = await subscription.consumer_info()
        self.assertEqual(consumer.num_ack_pending, 0)
        self.assertEqual(consumer.num_pending, 0)


if __name__ == "__main__":
    unittest.main()
