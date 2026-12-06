"""Observe Article Registered envelopes without storing business data."""

import asyncio
import os
import re
import signal
from collections import OrderedDict
from http.server import BaseHTTPRequestHandler, HTTPServer
from threading import Event, Thread
from urllib.parse import urlsplit

import nats
from nats.errors import TimeoutError
from nats.js.api import AckPolicy

from article_reader import NIL_UUID, UUID, RejectedMessage, read_article
from observer_assignment import ARTICLE_SUBJECT, INBOX

DEDUP_LIMIT = 128
IO_TIMEOUT = 2


class ServiceError(ValueError):
    """A fixed diagnostic code safe to print."""


class HealthServer(HTTPServer):
    def __init__(self, port, ready):
        super().__init__(("127.0.0.1", port), HealthHandler)
        self.ready = ready

    def get_request(self):
        connection, address = super().get_request()
        connection.settimeout(1)
        return connection, address

    def handle_error(self, request, client_address):
        pass  # Do not log request content or client details.


class HealthHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/health/live":
            status = 200
        elif self.path == "/health/ready":
            status = 200 if self.server.ready.is_set() else 503
        else:
            status = 404
        self.send_response_only(status)
        self.send_header("Content-Length", "0")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()

    def send_error(self, code, message=None, explain=None):
        # BaseHTTPRequestHandler's default error body can echo request input.
        self.send_response_only(code)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, format, *args):
        pass


def report(outcome, sequence=None):
    suffix = "" if sequence is None else f" sequence={sequence}"
    print(f"{outcome}{suffix}", flush=True)


async def observe(message, nc, tenant, organization, subject, seen):
    sequence = message.metadata.sequence.stream
    try:
        envelope = read_article(message.subject, list((message.headers or {}).items()), message.data)
        if (
            message.subject != subject
            or envelope["tenantId"] != tenant
            or envelope.get("organizationId") != organization
            or envelope["sourceService"] != "erp4us.master-data"
        ):
            raise RejectedMessage("outsideAssignment")
    except RejectedMessage as error:
        # Record the safe quarantine reference before terminating this delivery.
        report(f"rejected:{error.outcome}", sequence)
        await message.term()
        await nc.flush(timeout=IO_TIMEOUT)
        return

    key = (tenant, organization, envelope["messageId"])
    if key in seen:
        report("duplicate", sequence)
    else:
        seen[key] = None
        if len(seen) > DEDUP_LIMIT:
            seen.popitem(last=False)
        report("observed", sequence)
    await message.ack_sync(timeout=IO_TIMEOUT)


async def run():
    url, user, password, tenant, organization, stream, durable = (
        os.environ[key] for key in (
            "NATS_URL", "NATS_USER", "NATS_PASSWORD", "ARTICLE_TENANT_ID",
            "ARTICLE_ORGANIZATION_ID", "ARTICLE_STREAM", "ARTICLE_DURABLE",
        )
    )
    parsed = urlsplit(url)
    if (
        parsed.scheme != "nats" or not parsed.port or url != f"nats://127.0.0.1:{parsed.port}"
        or not user or not password
    ):
        raise ServiceError("invalidBrokerConfiguration")
    if any(not UUID.fullmatch(value) or value == NIL_UUID for value in (tenant, organization)):
        raise ServiceError("invalidScopeConfiguration")
    if any(not re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", name) for name in (stream, durable)):
        raise ServiceError("invalidConsumerName")
    subject = ARTICLE_SUBJECT.format(tenantId=tenant)
    port = int(os.environ.get("ARTICLE_HEALTH_PORT", "8080"))
    if not 1 <= port <= 65535:
        raise ServiceError("invalidHealthPort")

    stopping = asyncio.Event()
    broker_failed = asyncio.Event()
    ready = Event()
    loop = asyncio.get_running_loop()

    def stop():
        ready.clear()
        stopping.set()

    for signum in (signal.SIGINT, signal.SIGTERM):
        loop.add_signal_handler(signum, stop)

    async def disconnected():
        broker_failed.set()
        ready.clear()

    async def nats_error(_error):
        # Never pass client diagnostics (which may include URLs) to stderr.
        await disconnected()

    with HealthServer(port, ready) as health:
        thread = Thread(target=health.serve_forever, kwargs={"poll_interval": 0.1}, daemon=True)
        thread.start()
        nc = nats.NATS()
        try:
            await asyncio.wait_for(nc.connect(
                url, user=user, password=password, inbox_prefix=INBOX.encode("ascii"),
                allow_reconnect=False, connect_timeout=IO_TIMEOUT,
                disconnected_cb=disconnected, error_cb=nats_error,
            ), timeout=IO_TIMEOUT)
            js = nc.jetstream(timeout=IO_TIMEOUT)
            config = (await js.consumer_info(stream, durable)).config
            if (
                config.filter_subject != subject or config.filter_subjects
                or config.deliver_subject or config.ack_policy != AckPolicy.EXPLICIT
                or config.max_ack_pending != 1 or config.max_deliver != 2 or config.backoff
                or not config.ack_wait or not IO_TIMEOUT <= config.ack_wait <= 30
            ):
                raise ServiceError("unexpectedConsumerConfiguration")
            pull = await js.pull_subscribe_bind(consumer=durable, stream=stream)
            await nc.flush(timeout=IO_TIMEOUT)
            if not stopping.is_set() and not broker_failed.is_set():
                ready.set()
            seen = OrderedDict()
            while not stopping.is_set() and ready.is_set():
                try:
                    (message,) = await pull.fetch(1, timeout=1)
                except TimeoutError:
                    continue
                await observe(message, nc, tenant, organization, subject, seen)
            if not stopping.is_set():
                raise ServiceError("brokerUnavailable")
        finally:
            ready.clear()
            try:
                await nc.close()
            finally:
                # This endpoint is loopback-only. Do not let a local client
                # holding an HTTP connection open delay process termination.
                Thread(target=health.shutdown, daemon=True).start()
                thread.join(timeout=1)
    report("stopped")


if __name__ == "__main__":
    try:
        asyncio.run(run())
    except ServiceError as error:
        report(str(error))
        raise SystemExit(1) from None
    except Exception:
        report("serviceFailed")
        raise SystemExit(1) from None
