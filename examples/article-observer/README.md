# Python Article observer

This example supports the independent service journey in
[erp4us#20](https://github.com/erp4us-org/erp4us/issues/20). It consumes Master
Data's Article Registered event using the SDK's existing independent reader.

## Run

From the SDK root with Python 3.13:

```sh
scratch=$(mktemp -d)
python3 -m venv "$scratch/venv"
"$scratch/venv/bin/python" -m pip --cache-dir "$scratch/pip-cache" install -r tests/contracts/requirements.txt
"$scratch/venv/bin/python" -m pip --cache-dir "$scratch/pip-cache" install --require-hashes -r tests/contracts/requirements-jetstream.txt
```

Give the process these environment variables from your disposable broker setup:

| Variable | Value |
| --- | --- |
| `NATS_URL` | `nats://127.0.0.1:<port>` for the isolated local broker |
| `NATS_USER`, `NATS_PASSWORD` | Credentials for the restricted observer identity |
| `ARTICLE_TENANT_ID`, `ARTICLE_ORGANIZATION_ID` | One assigned tenant and organization (non-nil canonical UUIDs) |
| `ARTICLE_STREAM`, `ARTICLE_DURABLE` | Names of the existing stream and durable consumer |
| `ARTICLE_HEALTH_PORT` | Optional loopback HTTP port, defaults to `8080` |

Provision the stream and durable separately with the operator identity. The
durable must be a pull consumer with the exact tenant-specific Article
Registered subject, explicit ACK, `max_deliver=2`, `max_ack_pending=1`, and an
ACK wait of 2–30 seconds without a backoff override. Grant the observer
publication only to that consumer's `INFO`, `MSG.NEXT` and ACK subjects and
subscription only to `_INBOX.article-observer.>`. Only a trusted Master Data
publisher should have the Article subject's publish grant. The
[test setup](../../tests/integration/article_observer.py) shows provisioning
and fixture publication using Python; its
[broker config](../../tests/integration/article_observer.conf) shows the
restricted runtime role.

Start the service independently of the test code:

```sh
PYTHONPATH="$PWD/tests/contracts" "$scratch/venv/bin/python" -PB examples/article-observer/service.py
```

For the same entry point in a non-root container on a disposable Linux Docker
runner, use host networking so both the broker and health bind stay on loopback:

```sh
docker build --file examples/article-observer/Dockerfile --tag sdk-article-observer .
docker run --rm --network host --read-only --cap-drop ALL --security-opt no-new-privileges \
  --env NATS_URL --env NATS_USER --env NATS_PASSWORD \
  --env ARTICLE_TENANT_ID --env ARTICLE_ORGANIZATION_ID --env ARTICLE_STREAM --env ARTICLE_DURABLE \
  --env ARTICLE_HEALTH_PORT sdk-article-observer
```

`GET /health/live` returns an empty 200 while the endpoint is serving.
`GET /health/ready` returns an empty 200 after binding the verified consumer
and 503 while starting or stopping. Readiness is local to this process.
The observer exits on broker or ACK failure. SIGTERM or SIGINT clears
readiness, completes at most the current pull/delivery and closes the
connection, leaving the durable in place for a later process.

The local observation is a log line with a broker sequence and a fixed
outcome; no payload, identifiers from the envelope or login details are
logged. The observer retains the most recent 128 new scoped message IDs
(FIFO) in memory. It confirms ACK after observation or recognizing a repeat;
permanently invalid deliveries record the sequence and reason before TERM.
This sample quarantine is a log line. The payload stays opaque and there are
no business writes, persistent inbox, automatic retries or exactly-once
guarantees. IDs can be observed again after eviction or restart.

## Smoke check

From the SDK root with the venv above and an isolated Docker daemon:

```sh
(
  set -eu
  export NATS_TEST_CONFIG="$PWD/tests/integration/article_observer.conf"
  export ARTICLE_OBSERVER_TEST_PASSWORD=$("$scratch/venv/bin/python" -c 'import secrets; print(secrets.token_hex(24))')
  export ARTICLE_OBSERVER_TEST_ADMIN_PASSWORD=$("$scratch/venv/bin/python" -c 'import secrets; print(secrets.token_hex(24))')
  sh tests/integration/messaging.sh "$scratch/venv/bin/python" -B tests/integration/article_observer.py -v
  docker build --file examples/article-observer/Dockerfile --tag sdk-article-observer .
  ARTICLE_OBSERVER_TEST_IMAGE=sdk-article-observer \
    sh tests/integration/messaging.sh "$scratch/venv/bin/python" -B tests/integration/article_observer.py -v
)
```

Without Docker, start a disposable native JetStream 2.12.15 server bound to
`127.0.0.1` with `-c "$NATS_TEST_CONFIG"`, the two generated fixture passwords
in its environment and a fresh temporary store directory. Run the same
Python test with `NATS_TEST_URL` set to that server's explicit loopback port.
The test starts the observer as an OS process by default; `ARTICLE_OBSERVER_TEST_IMAGE`
selects the container. Both paths use the same test for scoped permissions,
delivery, ACK/TERM, deduplication, health, log redaction and shutdown.

## Manifest handoff

The backend's public revision
[`54c17254677c7159e20c502fc682baeb0cc23194`](https://github.com/erp4us-org/erp4us/commit/54c17254677c7159e20c502fc682baeb0cc23194)
contains the [service manifest schema](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/contracts/schemas/service-manifest-v1.json),
the [Master Data reference manifest](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/contracts/manifests/master-data-v1.json),
and the [draft protocol](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/docs/specifications/business-service-protocol.md#service-manifests).
The schema requires OpenAPI and live/ready paths. The protocol requires
references to resolve within a vetted immutable bundle without external
fetching. Publisher text and messaging declarations confer no authority.

For the future backend/Platform slice, review and package a manifest with
OpenAPI for `/health/live` and `/health/ready`, empty business capabilities and
entities, and a `consume` declaration for
`v1.business.{tenantId}.master-data.event.article.registered.v1`: business
layer, JetStream, at-least-once, `=1.0.0` independently on both wire axes.
Resolve its contract reference to the unchanged Master Data Article schema
and its relative envelope dependency within the vetted bundle. Bind that
bundle's digest to reviewed publisher and deployment identities, grant only
the assigned scope and pull/ack permissions, and verify discovery and removal
under operator activation and deactivation. This checkout supplies the runtime
handoff; registry validation, grants and operator lifecycle remain with
backend/Platform.
