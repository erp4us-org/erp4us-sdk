# Python Article observer

Consumes Master Data's Article Registered event from a JetStream pull consumer. Synthetic data on an
isolated broker only: Registry refuses external observer access (tenant subjects can't isolate orgs).

## Run

From the SDK root (Python 3.13), install `tests/contracts/requirements.txt` and
`tests/contracts/requirements-jetstream.txt` (`--require-hashes`) into a venv, then run (or build
the `Dockerfile` and run it read-only with host networking):

```sh
PYTHONPATH="$PWD/tests/contracts:$PWD/examples/article-observer" \
  python -PB examples/article-observer/service.py
```

| Variable | Value |
| --- | --- |
| `NATS_URL` | `nats://127.0.0.1:<port>` |
| `NATS_USER`, `NATS_PASSWORD` | Restricted observer identity |
| `ARTICLE_TENANT_ID`, `ARTICLE_ORGANIZATION_ID` | Assigned scope (canonical UUIDs) |
| `ARTICLE_STREAM`, `ARTICLE_DURABLE` | Existing stream and durable |
| `ARTICLE_HEALTH_PORT` | Loopback health port, default `8080` |

Provision the durable separately: pull consumer on the exact tenant subject, explicit ACK,
`max_deliver=2`, `max_ack_pending=1`, ACK wait 2-30 s. The observer may only publish to that
consumer's `INFO`, `MSG.NEXT` and ACK subjects and subscribe to `_INBOX.article-observer.>`.
`tests/integration/article_observer.py` and `article_observer.conf` show the setup.

## Behavior

- `GET /health/live` is 200 while serving; `/health/ready` is 200 once the consumer is bound, 503
  while starting or stopping. SIGTERM/SIGINT finishes the current delivery and leaves the durable.
- Logs carry only the broker sequence and a fixed outcome, never payloads or credentials.
- Keeps the last 128 message IDs to skip repeats; invalid deliveries are logged and TERMed. No
  persistence, retries or exactly-once guarantee. Exits on broker or ACK failure.

## Manifest bundle

`contracts/examples/article-observer/` holds the manifest, health OpenAPI and `bundle-v1.json`
(SHA-256 of every member). Verify offline with `python -B contracts/verify_observer_bundle.py`.
