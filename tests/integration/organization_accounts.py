"""Verify raw delivery and synthetic publisher routing for two disposable NATS accounts."""

import asyncio
import json
import os
import unittest
from pathlib import Path
from uuid import uuid4

import nats
from nats.errors import ConnectionClosedError, TimeoutError
from nats.js.api import AckPolicy, ConsumerConfig, StorageType

FIXTURE = Path(__file__).resolve().parents[2] / "contracts/examples/nats/article-registered-v1.json"
STREAM = "ORG_BOUNDARY"
INBOX_PREFIX = "_INBOX.org-boundary"
# Deliberately identical in both accounts, like the Article subject and stream name.
REPLY = f"{INBOX_PREFIX}.pull"
TIMEOUT = 5
NO_DELIVERY = 0.25
OTHER_ORGANIZATION = "5e8e75ce-7cfa-4bfc-a43f-87fd5b577127"
UNKNOWN_SCOPE_ID = "b9e50b7f-4dcd-4ab4-91d2-85596ecea786"


def pull_subject(durable):
    return f"$JS.API.CONSUMER.MSG.NEXT.{STREAM}.{durable}"


def article_fixture():
    fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
    return fixture["subject"], fixture["headers"], fixture["envelope"]


async def publish_for_scope(routes, authorized_scope, subject, headers, body, *, replay_sequence=None):
    # The caller supplies synthetic authorized context independently of the event.
    # Only an exact tenant/organization match selects a publisher. Publish errors
    # propagate so a retry must resolve the same scope again.
    publisher = routes.get(authorized_scope)
    if publisher is None:
        raise PermissionError("No account for authorized scope")
    envelope = json.loads(body)
    if authorized_scope != (envelope["tenantId"], envelope["organizationId"]) or (
        authorized_scope != (headers["Erp4us-Tenant-Id"], headers["Erp4us-Organization-Id"])
    ):
        raise PermissionError("Event scope does not match authorized scope")
    if replay_sequence is not None:
        headers = {**headers, "Nats-Msg-Id": f"replay-{replay_sequence}-{envelope['messageId']}"}
    return await publisher.publish(subject, body, headers=headers)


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

    async def assert_empty_pull(self, observer, durable, replies):
        await self.pull(observer, durable)
        self.assertEqual((await replies.next_msg(timeout=TIMEOUT)).headers["Status"], "404")

    async def observe_account(self, account, subject):
        observer = await self.connect("observer", account)
        core = await observer.subscribe(subject)
        replies = await observer.subscribe(REPLY)
        await observer.flush(timeout=TIMEOUT)
        return observer, core, replies

    async def test_same_tenant_subject_stays_in_its_account(self):
        subject, headers_a, envelope = article_fixture()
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
        await self.assert_empty_pull(observer_a, "observer-a", replies_a)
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

    async def test_trusted_publisher_can_deliver_a_valid_event_to_the_wrong_account(self):
        subject, headers, envelope = article_fixture()
        body = json.dumps(envelope).encode()
        js_a = await self.provision("a", subject)
        js_b = await self.provision("b", subject)
        observer_a, core_a, replies_a = await self.observe_account("a", subject)
        observer_b, core_b, replies_b = await self.observe_account("b", subject)

        # Send A's unchanged event on the trusted B connection. Neither the
        # broker nor the exact observer grant binds event metadata to account B.
        ack = await js_b.publish(subject, body, headers=headers)
        self.assertEqual(ack.stream, STREAM)
        message = await core_b.next_msg(timeout=TIMEOUT)
        self.assertEqual((message.subject, message.data, message.headers), (subject, body, headers))
        await self.pull(observer_b, "observer-b")
        await self.assert_pull(replies_b, subject, body, headers, ack.seq)

        await self.assert_empty_pull(observer_a, "observer-a", replies_a)
        with self.assertRaises(TimeoutError):
            await core_a.next_msg(timeout=NO_DELIVERY)
        self.assertEqual((await js_a.stream_info(STREAM)).state.messages, 0)
        self.assertEqual((await js_b.stream_info(STREAM)).state.messages, 1)

    async def test_publish_replay_and_retry_route_by_authorized_scope_without_fallback(self):
        subject, headers_a, envelope_a = article_fixture()
        tenant = envelope_a["tenantId"]
        scope_a = (tenant, envelope_a["organizationId"])
        scope_b = (tenant, OTHER_ORGANIZATION)
        body_a = json.dumps(envelope_a).encode()
        body_b = json.dumps({**envelope_a, "organizationId": OTHER_ORGANIZATION}).encode()
        headers_b = {**headers_a, "Erp4us-Organization-Id": OTHER_ORGANIZATION}
        js_a = await self.provision("a", subject)
        js_b = await self.provision("b", subject)
        observer_a, core_a, replies_a = await self.observe_account("a", subject)
        observer_b, core_b, replies_b = await self.observe_account("b", subject)
        routes = {scope_a: js_a, scope_b: js_b}
        closed_owner_b = await self.connect("owner", "b")
        await closed_owner_b.close()
        unavailable_routes = {**routes, scope_b: closed_owner_b.jetstream(timeout=TIMEOUT)}

        for replay_sequence in (None, 1):
            for scope in (None, (tenant, UNKNOWN_SCOPE_ID), (UNKNOWN_SCOPE_ID, OTHER_ORGANIZATION)):
                with self.subTest(replay_sequence=replay_sequence, unknown_scope=scope):
                    with self.assertRaisesRegex(PermissionError, "^No account for authorized scope$"):
                        await publish_for_scope(
                            routes, scope, subject, headers_b, body_b, replay_sequence=replay_sequence,
                        )
            for mismatch, headers, body in (
                ("headers", headers_b, body_a),
                ("envelope", headers_a, body_b),
            ):
                with self.subTest(replay_sequence=replay_sequence, mismatched_scope=mismatch):
                    with self.assertRaisesRegex(PermissionError, "^Event scope does not match authorized scope$"):
                        await publish_for_scope(
                            routes, scope_a, subject, headers, body, replay_sequence=replay_sequence,
                        )
            with self.subTest(replay_sequence=replay_sequence, unavailable_account="b"):
                with self.assertRaises(ConnectionClosedError):
                    await publish_for_scope(
                        unavailable_routes, scope_b, subject, headers_b, body_b,
                        replay_sequence=replay_sequence,
                    )

        # No denied attempt reached either account, even on Core, before any
        # successful send can populate the streams' deduplication windows.
        for observer, durable, core, replies in (
            (observer_a, "observer-a", core_a, replies_a),
            (observer_b, "observer-b", core_b, replies_b),
        ):
            await self.assert_empty_pull(observer, durable, replies)
            with self.assertRaises(TimeoutError):
                await core.next_msg(timeout=NO_DELIVERY)

        original_sequences = {}
        for replay in (False, True):
            for scope, headers, body, observer, durable, replies in (
                (scope_a, headers_a, body_a, observer_a, "observer-a", replies_a),
                (scope_b, headers_b, body_b, observer_b, "observer-b", replies_b),
            ):
                with self.subTest(replay=replay, durable=durable):
                    original_sequence = original_sequences.get(scope)
                    ack = await publish_for_scope(
                        routes, scope, subject, headers, body, replay_sequence=original_sequence,
                    )
                    retry = await publish_for_scope(
                        routes, scope, subject, headers, body, replay_sequence=original_sequence,
                    )
                    self.assertEqual((ack.stream, ack.seq), (STREAM, 2 if replay else 1))
                    self.assertFalse(ack.duplicate)
                    self.assertEqual((retry.stream, retry.seq), (ack.stream, ack.seq))
                    self.assertTrue(retry.duplicate)

                    expected_headers = headers
                    if replay:
                        expected_headers = {
                            **headers, "Nats-Msg-Id": f"replay-1-{envelope_a['messageId']}",
                        }
                    else:
                        original_sequences[scope] = ack.seq
                    await self.pull(observer, durable)
                    await self.assert_pull(replies, subject, body, expected_headers, ack.seq)
                    await self.assert_empty_pull(observer, durable, replies)

        for js in (js_a, js_b):
            self.assertEqual((await js.stream_info(STREAM)).state.messages, 2)


if __name__ == "__main__":
    unittest.main()
