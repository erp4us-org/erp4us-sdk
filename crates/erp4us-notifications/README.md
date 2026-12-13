# erp4us-notifications

SDK crate for publishing and validating **scoped notification facts** and
reading the [Registry Workspace inbox](#registry-workspace-inbox-http-v1).
The v1 publishing contract for [SDK #152](https://github.com/erp4us-org/erp4us-sdk/issues/152)
and [Backend #511](https://github.com/erp4us-org/erp4us/issues/511) uses the
[canonical NATS protocol](https://github.com/erp4us-org/erp4us/blob/2381abfe96acda8d95bfab2e1978a4b179cb1c6f/docs/specifications/nats-messaging.md)
and the [shared envelope unchanged](../../contracts/schemas/nats-envelope-v1.json).
The publishing API deals with facts and broker delivery. Registry owns the
authorized projection and per-actor state; Inventory owns shortage evidence.

At the original publishing proposal's Backend revision,
[Diagnostics](https://github.com/erp4us-org/erp4us/blob/2381abfe96acda8d95bfab2e1978a4b179cb1c6f/services/diagnostics/src/main.rs)
owns platform-granted health observations; its Core heartbeat reports ephemeral
presence. [Registry](https://github.com/erp4us-org/erp4us/blob/2381abfe96acda8d95bfab2e1978a4b179cb1c6f/services/registry/src/main.rs)
owns scoped registration/discovery. Registration is not runtime admission.
Neither exposes a scoped notification wire contract. Reuse those owner paths
for their existing responsibilities. Review this proposal with Inventory as
first producer, Diagnostics for any critical technical use, Registry/Workspace
for the authorized projection, and the broker operator for ACLs and retention
before adopting it.

## Wire and trust

| Category | Exact route template | JetStream stream |
| --- | --- | --- |
| `business-alert`, `task` | `v1.business.<tenant>.<owner>.event.notification.raised.v1` | `ERP4US_BUSINESS_EVENTS_V1` |
| `technical-alert` with `critical` severity | `v1.diagnostics.<tenant>.<owner>.event.notification.critical.v1` | proposed `ERP4US_DIAGNOSTICS_CRITICAL_V1` |

Both axes independently support exactly `1.0.0`. This is an additive new
contract on new subjects. It neither changes existing owner events nor widens
their grants. Noncritical technical observations continue on existing
Diagnostics paths; the crate has no general telemetry feed. A task notification
announces actionable work owned elsewhere and grants no right to execute it.

- Use `Producer` to declare the reviewed owner domain and channel and allowlist
  the code, severity/category, entity shape and exact localized parameters (and
  any value constraints). `Binding` derives the route and `erp4us.<owner>`
  source. Service version is producer evidence, independent of wire versions.
- Derive the binding from the trusted owner context: for an authorized HTTP
  operation use `erp4us_identity::Auth::authorize` to get its scope and enforce
  owner record ownership; for an async relay use the committed record's
  previously verified scope and match it to the explicitly configured
  tenant/organization/service actor grant. The `erp4us_identity::Scope` passed
  to `Binding::new` represents **that service grant**, not the human actor,
  request selectors, notification claims or manifest metadata. On retry and
  replay resolve the grant and connection from trusted configuration again;
  deny unknown or revoked bindings and never fall back to another account.
- Bind the authenticated, dedicated producer connection to the exact subject
  and scope at composition. A JetStream delivery does not expose an authenticated
  publisher principal: source and service actor are claims checked against
  the binding, and exact broker publish ACLs are the independent proof. Never
  trust a subject accessible to unrelated publishers. Tenant is in the
  subject; organization is in the envelope and headers. SDK validation prevents
  applying another organization's delivery but cannot prevent raw receipt.
  When organization confidentiality is required, use segregated NATS accounts
  without cross-organization imports/exports or a separately reviewed equivalent
  before activation. Never expose the broker to browsers.
- `timestamp` is the RFC 3339 instant of the owner occurrence. A root
  `correlationId` equals `messageId`; for a derived fact, propagate the verified
  triggering fact's correlation ID and set `causationId` to its message ID.
  Retain these values on retry and replay. No `tracestate` in this contract.
- `entity` is an allowlisted kind with 1–3 ordered nonzero UUIDs. Map the kind
  to an approved route, then authorize the target independently. Never take
  URLs, HTML, customer text, diagnostic bodies or arbitrary JSON. `code`
  identifies the translation template; only explicitly catalogued parameter
  names with boolean flags or unsigned 32-bit integer counts are supported
  (at most eight unique names). Never encode secrets or personal data in
  identifiers or counts. Render only known templates and escape output.
- `deduplicationKey` is a stable nonzero UUID for one logical occurrence
  under `(tenant, organization, source, code)`; it is independent of the
  broker `Nats-Msg-Id`. Persist the key, message ID, timestamp and content
  alongside the owner fact. Encoded bodies are bounded to 7 KiB; the broker
  still enforces the full message limit.

[JSON Schema](../../contracts/schemas/nats-scoped-notification-v1.json) checks
shape. [The example](../../contracts/examples/nats/inventory-shortage-notification-v1.json)
and [conformance cases](../../contracts/examples/nats/scoped-notification-v1-cases.json)
are language-neutral. Each case overlays its `envelope`, `payload` and `headers`
on the named base and optionally replaces the subject. Runtime validation
additionally checks cross-field equality, unique parameter names, the owner
catalog and the independently provisioned binding; schema validation cannot
do authorization. Route mismatches and invalid metadata are errors even with
valid JSON.

## Delivery and recovery

1. Prepare once and commit the typed envelope in the owner transaction/outbox.
   `Binding::publish` rechecks the envelope against the authorized binding and
   delegates to `erp4us-messaging`. Advance the outbox only on the expected
   stream's PubAck. A timeout or `UnconfirmedPublication` is ambiguous; retain
   the pending record and retry the same event with bounded backoff. Set
   the underlying connection and publish timeouts, stream size/age and dedup
   window explicitly. Keep independent readiness and redacted logs when NATS
   is unavailable.
2. Subscribe server-side with a pre-provisioned filtered durable and explicit
   ACKs. `Binding::decode` validates before the effect. Atomically persist
   inbox and effect, keyed by scoped source and message ID, plus the logical
   occurrence key above. Exact repeats are a no-op; treat changed content under
   the same transport or occurrence key as a conflict. For a new message ID
   representing the same occurrence, compare the immutable owner evidence
   rather than generated transport fields. Confirm ACK only after commit or
   confirming a prior commit. ACK is about delivery, not a user's read state.
3. Use delayed NAK/bounded retries for transient failures. Persist the safe
   stream/sequence/reason reference before TERM for permanent rejection or
   exhausted retries. Do not retain the rejected body or raw errors in logs.
   Handle retention gaps and exhausted deliveries via owner reconciliation or
   quarantine, never by assuming that missing messages mean no alerts.
4. An authorized operator retrieves the original from the scoped stream and
   audits that decision. `Binding::replay` checks scope and delegates to the
   shared replay method. It keeps original bytes and uses
   `replay-<original-stream-sequence>-<message-uuid>` as `Nats-Msg-Id`.
   JetStream is at least once; its deduplication window is finite. Keep the
   durable inbox through the full replay horizon.

## First Backend integration: Inventory shortage

Use the [frozen material shortage owner read and NovaMotion scenario](https://github.com/erp4us-org/erp4us/blob/2381abfe96acda8d95bfab2e1978a4b179cb1c6f/docs/development/frozen-material-shortages.md).
In that scenario `NM-ENDPLATE` had 20 EA requested, 8 reserved and 12 uncovered
**at netting time**. On a committed net plan with uncovered leaf rows, Inventory
would persist one `inventory.material-shortage` warning in the same commit
as the plan. Use the immutable plan ID as the occurrence key, stored creation
time as the timestamp, and the verified incoming Sales confirmation as causal
context when available. Put only `[order_id, line_id, plan_id]` under
`entity.kind = "material-plan"` and the count of distinct uncovered leaves in
the `uncovered-materials` parameter. No purchase handoff, stock change,
or claim about today's remaining shortage should result from publication.
Leave Inventory's existing authorized material-plan handoff unchanged.

Reuse Inventory's relay pattern with a separately provisioned notification
subject grant. The Backend projection adopted by Workspace would independently
authorize the current selector and the existing `inventory.material-plan.read`
and `manufacturing.plan.read` permissions before returning this notification.
Resolve the reference to the existing
`/material-shortages?order=<order>&line=<line>&plan=<plan>` view. Its Backend read
is `GET /v1/inventory/reservations/{order_id}/{line_id}/material-plan/{plan_id}/shortages`;
the owner rechecks authorization there. Project a historical note to revisit
that evidence with no implied task assignment or new UI API. Treat an
unavailable projection differently from an empty authorized result. In a
first owner rollout, demonstrate one retained notification after broker
recovery/replay and denial for the wrong organization or either missing grant.
Roll back by stopping the opt-in relay and projection and removing their
grants after the agreed drain; retain the owner facts and existing read route.
Pin the reviewed SDK commit as a full Cargo Git `rev` and verify the consumer's
committed `Cargo.lock` before adoption.

## Run the isolated example

From the SDK root, use the existing pinned broker harness on a disposable
runner and daemon:

```sh
sh tests/integration/notifications.sh \
  cargo run --locked -p erp4us-notifications --example inventory_shortage
sh tests/integration/notifications.sh
cargo test --locked -p erp4us-notifications
python -B tests/contracts/check.py  # with the repository's contract requirements
```

The fixture grants a dedicated publisher and a pull/ACK-only consumer. The
live suite exercises real PubAcks, absent-stream recovery, broker publication
denial, redelivery after a missed ACK, replay and logical deduplication,
foreign-organization rejection before effect, and redacted quarantine. Its
in-memory effect and rejection records do not establish durable owner
idempotency, live Backend/Workspace permissions or organization confidentiality
on a shared account. Catalog adoption and any cross-owner activation remain
Backend work.

## Registry Workspace inbox HTTP v1

Enable the `hyper-transport` feature to use `erp4us_notifications::inbox` with
the [Registry OpenAPI at Backend #560][inbox-api], version `1.0.0`. List,
count, and explicit personal-state updates use the existing bounded
`erp4us-owner-http::hyper_transport::Peer`. Select Registry from trusted
operator configuration and use this plaintext HTTP/1 adapter only on a private
transport boundary. A client binds one caller's original verified Authorization
header and the selected tenant and organization; recreate it and discard stale
results and cursors when the caller or scope changes. Registry independently
verifies both `inventory.material-plan.read` and `manufacturing.plan.read` in
the configured scope on each call, and derives the actor from the verified
identity. The API has no caller-supplied actor or grant.

- If disabled in consumer configuration, skip the call and report disabled.
  Registry returns the same `503` for a disabled, unverified, or catching-up
  projection; the SDK reports `Unavailable`. It cannot infer an owner-side
  disabled flag from that response. `401`, `403`, `429`, transport failures,
  and invalid payloads are explicit errors. Only a successful read can report
  an empty page or a zero count.
- List sends a limit from 1 to 50. Pass the opaque `next_cursor` back unchanged
  with the same scope and caller. Cursors must be 1–64 bytes; `null` ends this
  observation. Pages are live and can change, so neither the cursor nor the
  separately read count defines a snapshot. `truncated` means only the newest
  1,000 retained alerts were counted; `unread` may be a lower bound. Read
  bodies are bounded to 64 KiB for a page and 1 KiB for a count; successful
  reads require the owner's JSON and `no-store` headers.
- `Evidence::path()` returns a relative Inventory GET path derived from the
  validated order, line, and frozen plan IDs. Resolve it only against the
  configured Inventory owner with the same verified caller and scope;
  Inventory separately authorizes that read. Showing or reading evidence
  does not alter personal state, indicate current stock, or resolve the shortage.
- `mark_read` and `acknowledge` send separate explicit JSON PUT requests.
  Registry advances only that actor's state; acknowledgment implies read
  and cannot be undone by a later read. `204` also covers an already-advanced
  state; `404` means the alert is no longer retained in that scope. A transport
  timeout leaves the write outcome unknown; the adapter does not retry it.

### Run the consumer example

On a disposable, provisioned Registry fixture, use its listening address,
fixture scope IDs, and a synthetic planner's Authorization header. The
[`registry_inbox` example](examples/registry_inbox.rs) reads the count and up
to two pages and displays relative evidence paths. It sends a state change
only when an explicit action and notification ID are supplied.

```sh
export CARGO_TARGET_DIR="$TMPDIR/sdk-target"
printf '%s\n' "$FIXTURE_AUTHORIZATION" |
  cargo run --locked -p erp4us-notifications --features hyper-transport \
    --example registry_inbox -- "$REGISTRY_ADDRESS" "$TENANT_ID" "$ORGANIZATION_ID"

# Optional explicit action on a retained fixture alert:
printf '%s\n' "$FIXTURE_AUTHORIZATION" |
  cargo run --locked -p erp4us-notifications --features hyper-transport \
    --example registry_inbox -- "$REGISTRY_ADDRESS" "$TENANT_ID" "$ORGANIZATION_ID" \
    acknowledge "$NOTIFICATION_ID"  # alternatively: read "$NOTIFICATION_ID"
```

### Pin and verify a consumer

Use the full reviewed SDK Git SHA and commit the consumer workspace's lockfile.
Keep interacting SDK crates on that same reviewed revision.

```toml
[dependencies]
erp4us-notifications = { git = "https://github.com/erp4us-org/erp4us-sdk.git", rev = "<full-reviewed-sdk-commit>", features = ["hyper-transport"] }

[patch.crates-io]
nkeys = { path = "third-party/nkeys-compat" }
```

Retain the consumer's matching root `nkeys` patch. For a fresh consumer,
copy `third-party/nkeys-compat` from the exact SDK commit into the consumer's
workspace root (for example via `git archive` and `tar`). Resolve the new
dependency, review the lock diff and run `cargo metadata --locked --format-version 1`
and `cargo test --locked`. Verify that `erp4us-notifications` and
`erp4us-owner-http` resolve from the declared SDK Git source to `#<full-reviewed-sdk-commit>`
in metadata and `Cargo.lock`, and `nkeys` 0.4.5 resolves from the consumer's
local patch. Roll back by restoring the previous consumer manifest and lock
together or removing the opt-in call path.

```sh
cargo test --locked -p erp4us-notifications --features hyper-transport
# With tests/contracts/requirements.txt installed and a local Git repository
# containing Backend 151c6af6b83309039ddabef34b4cb0245cc50cf9:
python -B tests/contracts/registry_notification_inbox.py --owner-root "$OWNER_GIT"
```

The offline verifier checks fixtures used by Rust against the exact, digest-verified
Registry OpenAPI. The loopback tests check the SDK's HTTP exchange and reject
bad payloads. [Backend's pinned owner proof][inbox-proof] separately exercises
authorization, retained events, frozen evidence, and personal state with live
MongoDB and JetStream. The owner pin is independent of the consumer's SDK Git
pin. See the [owner runbook][inbox-runbook] for the opt-in boundary.

[inbox-api]: https://github.com/erp4us-org/erp4us/blob/151c6af6b83309039ddabef34b4cb0245cc50cf9/contracts/openapi/registry-workspace-notifications-v1.yaml
[inbox-proof]: https://github.com/erp4us-org/erp4us/actions/runs/49040605241/job/150845834287
[inbox-runbook]: https://github.com/erp4us-org/erp4us/blob/151c6af6b83309039ddabef34b4cb0245cc50cf9/docs/development/workspace-shortage-inbox.md
