# Scoped configuration messages: conformance example

This is a non-adopted SDK conformance example for the existing
[configuration wire rules][wire]. The `messaging-test` routes and principals
are synthetic. This example assigns no owner and defines no deployed route,
provider, grant, or change to the shared v1 envelope. The Article Relay's
[system heartbeat reference][heartbeat] continues to own its own payloads.

## Trust and scope

- Validate the actual ingress subject, matching envelope and single-valued
  headers, and both supported wire versions before acting. The example uses a
  Core `get` and a JetStream `changed` notification; both accept exactly
  `1.0.0` protocol and exactly `1.0.0` payload schema, independently.
- Deny unless trusted ingress evidence and policy authorize the principal for
  the exact operation, tenant or `system` route, and applicable organization.
  `system` is an explicit scope, never a tenant wildcard. The organization is
  checked separately because it is not in the broker subject. An absent
  organization in a grant does not grant all organizations.
- The fixture's `trusted` object models that evidence and policy out of band.
  Ordinary NATS messages do not expose an authenticated publisher principal
  to the subscriber. Where publisher trust depends on an ACL, it must come
  from the reviewed account and ingress policy that restricts who can
  publish that operation; the receiver still enforces the applicable
  organization policy. When the deployment cannot establish the necessary
  binding, deny. `sourceService`, `actor`, arbitrary headers, message IDs and
  the JetStream deduplication key cannot supply that binding.

## Revisions and replay

`get` is read-only and carries no revision precondition. A revision-looking
extra field in that request grants nothing and is not interpreted. The
`changed` example carries one positive JSON integer token (`1` to
`9223372036854775807`, inclusive), compared exactly. Missing, duplicate, or
invalid revisions are wire errors. The revision is a hint to reconcile, with
no configuration values in the notification.

For a validated and authorized notification, compare with the last confirmed
snapshot revision for the same setting in the same tenant/system and
organization scope. A lower revision is stale; an equal revision is already
covered. Both are no-ops. With a newer revision (including a gap), or no
confirmed snapshot yet, fetch an authorized snapshot without advancing the
confirmed revision from the notification. A reader also reconciles on startup
and periodically even if no notification arrives. It applies only validated
newer snapshots in the same scope; contradictory snapshot values at an
already confirmed revision need reconciliation and must not overwrite it.
An unavailable snapshot leaves the confirmed state unchanged. A snapshot
newer than the confirmed revision but older than the hint can advance the
confirmed state only to its own revision. A replay of that hint still
requests reconciliation.

Normal delivery and authorized operator replay use the same rules. Replay
retains the original subject, scope, revision and message identity; only
the transport deduplication key changes as specified by the wire protocol.
Neither replay nor delivery grants authorization, certifies snapshot
freshness, or provides exactly-once processing. Any future update operation
needs its own grant and an explicit, atomically checked expected revision;
this example defines no update message.

## Fixture format

Each [authorization case](config-authorization-cases.json) starts from its
named `query` or `changed` base. Override `subject`
if present, shallow-overlay `headers`, `envelope`, and the separately supplied
`trusted` context, and omit headers set to `null`. `payloadJson`, if present,
replaces the payload with literal JSON bytes so duplicate names reach the
reader. `expected` is an offline decision, not a reply, ACK, or status code.
`snapshotRevision` describes pre-existing local state for that exact scope.

The [reconciliation sequence](config-reconciliation-steps.json) reuses the
named `changed` cases for notifications, ignoring their `snapshotRevision`
overrides. The reader uses its own confirmed state for one fixed synthetic
setting, keyed by tenant and organization. `primary` is the base `changed`
scope and `other` is the existing foreign organization in the same tenant.
Steps without a notification model startup or a periodic read. `snapshot`
is the result of a simulated, independently authorized `get` for the
requested scope: absent means no query is expected, `null` means unavailable,
and `[revision, value]` supplies a synthetic result. `snapshotScope` can
override the result scope to exercise rejection. This result format is
test data, not a wire contract.

Both readers check each decision, the actual query scope and the full
`confirmed` state after each step. `restart` checkpoints and restores only
the confirmed state before processing the next delivery. Run either reader
offline from the SDK root. For Python, first install
[`tests/contracts/requirements.txt`](../../../tests/contracts/requirements.txt)
in a virtual environment as described in the [SDK checks](../../../README.md#native-checks-and-live-broker).

```sh
cargo test --locked -p erp4us-messaging --test wire shared_config
python3 -B tests/contracts/test_config_authorization.py -v
```

The sequence does not prove a live config ACL, provider, or persistence.

[wire]: https://github.com/erp4us-org/erp4us/blob/main/docs/specifications/nats-messaging.md#configuration-and-diagnostics
[heartbeat]: https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-relay-heartbeat-config-v1.json
