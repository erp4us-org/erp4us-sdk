#!/bin/sh
set -eu

export NATS_TEST_CONFIG="$PWD/tests/integration/notifications.conf"
for role in ADMIN PUBLISHER READER; do
    password=$(python3 -c 'import secrets; print(secrets.token_hex(24))')
    export "NOTIFICATION_TEST_${role}_PASSWORD=fixture-$password"
done
if [ "$#" -eq 0 ]; then
    set -- cargo test --locked -p erp4us-notifications --example inventory_shortage -- --ignored
fi
exec sh tests/integration/messaging.sh "$@"
