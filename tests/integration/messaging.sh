#!/bin/sh
set -eu

# Same image digest as upstream compose.delivery.yaml at the snapshot pin.
image=nats:2.12.15-alpine@sha256:b270f5e2428354c0335612694d7dd2fb588148e567a5757fdff325ef9c9332e6
create_broker() {
    if [ -n "${NATS_TEST_CONFIG:-}" ]; then
        docker create -p 127.0.0.1::4222 \
            --env ARTICLE_OBSERVER_TEST_PASSWORD --env ARTICLE_OBSERVER_TEST_ADMIN_PASSWORD \
            --env ORG_TEST_OWNER_A_PASSWORD --env ORG_TEST_OBSERVER_A_PASSWORD \
            --env ORG_TEST_OWNER_B_PASSWORD --env ORG_TEST_OBSERVER_B_PASSWORD \
            --env ORG_TEST_REPLACEMENT_A_PASSWORD \
            --env NOTIFICATION_TEST_ADMIN_PASSWORD --env NOTIFICATION_TEST_PUBLISHER_PASSWORD \
            --env NOTIFICATION_TEST_READER_PASSWORD \
            "$image" -c /test.conf -js -m 8222
    else
        docker create -p 127.0.0.1::4222 "$image" -js -m 8222
    fi
}
container=$(create_broker)
trap 'docker rm -f "$container" >/dev/null' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [ -n "${NATS_TEST_CONFIG:-}" ]; then
    # Keep a disposable copy so authorization tests can reload it without writing to the checkout.
    docker cp "$NATS_TEST_CONFIG" "$container:/test.conf"
fi
docker start "$container" >/dev/null
attempt=0
until docker exec "$container" wget -q -O /dev/null 'http://127.0.0.1:8222/healthz?js-enabled-only=true'; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge 30 ]; then
        docker logs "$container" >&2
        exit 1
    fi
    sleep 1
done
address=$(docker port "$container" 4222/tcp)
if [ "$#" -eq 0 ]; then
    set -- cargo test --locked --workspace --test broker -- --ignored
fi
NATS_TEST_URL="nats://$address" NATS_TEST_CONTAINER="$container" "$@"
