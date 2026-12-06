"""Verify raw delivery boundaries for two disposable NATS accounts."""

import asyncio
import json
import os
import unittest
from pathlib import Path
from uuid import uuid4

import nats
from nats.errors import TimeoutError
from nats.js.api import AckPolicy, ConsumerConfig, StorageType

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/nats/article-registered-v1.json"
STREAM = "ORG_BOUNDARY"
INBOX_PREFIX = "_INBOX.org-boundary"
# Deliberately identical in both accounts, like the Article subject and stream name.
REPLY = f"{INBOX_PREFIX}.pull"
TIMEOUT = 5
NO_DELIVERY = 0.25
OTHER_ORGANIZATION = "5e8e75ce-7cfa-4bfc-a43f-87fd5b577127"


def pull_subject(durable):
    return f"$JS.API.CONSUMER.MSG.NEXT.{STREAM}.{durable}"


class OrganizationAccountsTest(unittest.IsolatedAsyncioTestCase):
    async def connect(self, role, account, **kwargs):
        client = await nats.connect(
            os.environ["NATS_TEST_URL"],
            user=f"test-{role}-{account}",
            password=os.environ[f"ORG_TEST_{role.upper()}_{account.upper()}_PASSWORD"],
            inbox_prefix=INBOX_PREFIX, allow_reconnect=False, connect_timeout=TIMEOUT,
            **kwargs,
        )
        self.addAsyncCleanup(client.close)
        return client

    async def provision(self, account, subject):
        owner = await self.connect("owner", account)
        js = owner.jetstream(timeout=TIMEOUT)
        await js.add_stream(name=STREAM, subjects=[subject], storage=StorageType.MEMORY)
        self.addAsyncCleanup(js.delete_stream, STREAM)
        await js.add_consumer(STREAM, ConsumerConfig(
            durable_name=f"observer-{account}", filter_subject=subject,
            ack_policy=AckPolicy.EXPLICIT,
        ))
        return js

    async def assert_denied(self, errors, operation, subject):
        error = str(await asyncio.wait_for(errors.get(), TIMEOUT)).lower()
        self.assertIn(f"permissions violation for {operation}", error)
        self.assertIn(f'"{subject.lower()}"', error)

    async def pull(self, observer, durable):
        # Use the real NEXT API and a known reply subject, without using observer
        # validation or a client-side stream lookup to reject foreign data.
        await observer.publish(
            pull_subject(durable), b'{"batch":1,"no_wait":true}', reply=REPLY,
        )
        await observer.flush(timeout=TIMEOUT)

    async def assert_pull(self, replies, subject, body, headers, sequence):
        message = await replies.next_msg(timeout=TIMEOUT)
        self.assertEqual(message.subject, subject)
        self.assertEqual(message.data, body)
        self.assertEqual(message.headers, headers)
        self.assertEqual(message.metadata.sequence.stream, sequence)
        await message.ack_sync(timeout=TIMEOUT)

    async def test_same_tenant_subject_stays_in_its_account(self):
        fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
        subject, headers_a, envelope = (fixture[key] for key in ("subject", "headers", "envelope"))
        self.assertNotEqual(envelope["organizationId"], OTHER_ORGANIZATION)
        body_a = json.dumps(envelope).encode()
        message_id = str(uuid4())
        body_b = json.dumps({
            **envelope, "organizationId": OTHER_ORGANIZATION,
            "messageId": message_id, "correlationId": message_id,
        }).encode()
        headers_b = {
            **headers_a, "Erp4us-Organization-Id": OTHER_ORGANIZATION,
            "Nats-Msg-Id": message_id, "Erp4us-Message-Id": message_id,
            "Erp4us-Correlation-Id": message_id,
        }

        js_a = await self.provision("a", subject)
        js_b = await self.provision("b", subject)
        errors = asyncio.Queue()

        async def record_error(error):
            errors.put_nowait(error)

        observer_a = await self.connect("observer", "a", error_cb=record_error)
        observer_b = await self.connect("observer", "b")
        core_a = await observer_a.subscribe(subject)
        core_b = await observer_b.subscribe(subject)
        replies_a = await observer_a.subscribe(REPLY)
        replies_b = await observer_b.subscribe(REPLY)
        await observer_a.flush(timeout=TIMEOUT)
        await observer_b.flush(timeout=TIMEOUT)

        for forbidden in (">", "v1.business.*.>", "_INBOX.>", "_INBOX.other.reply"):
            with self.subTest(subscription=forbidden):
                await observer_a.subscribe(forbidden)
                await self.assert_denied(errors, "subscription", forbidden)

        # B has real data in its durable. Check raw Core receipt before any
        # envelope parsing, with B's active exact subscription as the control.
        b = await js_b.publish(subject, body_b, headers=headers_b)
        self.assertEqual(b.stream, STREAM)
        self.assertEqual((await core_b.next_msg(timeout=TIMEOUT)).data, body_b)
        with self.assertRaises(TimeoutError):
            await core_a.next_msg(timeout=NO_DELIVERY)

        await observer_a.publish(REPLY, b"synthetic attempted reply")
        await self.assert_denied(errors, "publish", REPLY)
        create = f"$JS.API.CONSUMER.DURABLE.CREATE.{STREAM}.unassigned"
        await observer_a.publish(create, json.dumps({
            "stream_name": STREAM, "config": {"durable_name": "unassigned"},
        }).encode(), reply=REPLY)
        await self.assert_denied(errors, "publish", create)
        await self.pull(observer_a, "observer-b")
        await self.assert_denied(errors, "publish", pull_subject("observer-b"))

        # With B still retained, A's authorized durable is empty. A 404 is a
        # JetStream reply to an authorized no-wait pull, not a client timeout.
        await self.pull(observer_a, "observer-a")
        self.assertEqual((await replies_a.next_msg(timeout=TIMEOUT)).headers["Status"], "404")
        state_b = await js_b.consumer_info(STREAM, "observer-b")
        self.assertEqual(state_b.num_pending, 1)
        self.assertEqual(state_b.delivered.consumer_seq, 0)

        # B can pull and ACK its own event. The actual broker reply carrying
        # B's data does not reach A despite the identical reply address.
        await self.pull(observer_b, "observer-b")
        await self.assert_pull(replies_b, subject, body_b, headers_b, b.seq)
        with self.assertRaises(TimeoutError):
            await replies_a.next_msg(timeout=NO_DELIVERY)

        a = await js_a.publish(subject, body_a, headers=headers_a)
        self.assertEqual(a.stream, STREAM)
        self.assertEqual((await core_a.next_msg(timeout=TIMEOUT)).data, body_a)
        with self.assertRaises(TimeoutError):
            await core_b.next_msg(timeout=NO_DELIVERY)
        await self.pull(observer_a, "observer-a")
        await self.assert_pull(replies_a, subject, body_a, headers_a, a.seq)
        with self.assertRaises(TimeoutError):
            await replies_b.next_msg(timeout=NO_DELIVERY)

        for js, durable, sequence in ((js_a, "observer-a", a.seq), (js_b, "observer-b", b.seq)):
            stream_state = (await js.stream_info(STREAM)).state
            self.assertEqual(stream_state.messages, 1)
            self.assertEqual(stream_state.consumer_count, 1)
            state = await js.consumer_info(STREAM, durable)
            self.assertEqual(state.ack_floor.stream_seq, sequence)
            self.assertEqual(state.delivered.consumer_seq, 1)
            self.assertEqual(state.num_ack_pending, 0)
            self.assertEqual(state.num_pending, 0)


if __name__ == "__main__":
    unittest.main()
