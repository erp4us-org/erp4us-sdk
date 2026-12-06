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
An unavailable or older snapshot cannot confirm the hinted revision.

Normal delivery and authorized operator replay use the same rules. Replay
retains the original subject, scope, revision and message identity; only
the transport deduplication key changes as specified by the wire protocol.
Neither replay nor delivery grants authorization, certifies snapshot
freshness, or provides exactly-once processing. Any future update operation
needs its own grant and an explicit, atomically checked expected revision;
this example defines no update message.

## Fixture format

Each case starts from its named `query` or `changed` base. Override `subject`
if present, shallow-overlay `headers`, `envelope`, and the separately supplied
`trusted` context, and omit headers set to `null`. `payloadJson`, if present,
replaces the payload with literal JSON bytes so duplicate names reach the
reader. `expected` is an offline decision, not a reply, ACK, or status code.
`snapshotRevision` describes pre-existing local state for that exact scope.
The tests exercise the authorization and notification decisions without
claiming a live config ACL, provider, or persistence proof.

[wire]: https://github.com/erp4us-org/erp4us/blob/main/docs/specifications/nats-messaging.md#configuration-and-diagnostics
[heartbeat]: https://github.com/erp4us-org/erp4us/blob/main/contracts/schemas/nats-relay-heartbeat-config-v1.json
