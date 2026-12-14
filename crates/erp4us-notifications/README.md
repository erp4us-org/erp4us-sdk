# erp4us-notifications

Publish and validate scoped notification facts over NATS JetStream on the shared envelope, and (with
`hyper-transport`) read and update the Registry Workspace inbox. Registry owns the per-user
projection and read state; the producing service owns the underlying fact.

```rust
use erp4us_notifications::{Binding, Channel, Correlation, Details, Producer};

struct Inventory;
impl Producer for Inventory {
    const DOMAIN: &'static str = "inventory";
    const CHANNEL: Channel = Channel::Business;
    fn accepts(details: &Details) -> bool { details.code == "inventory.material-shortage" /* ... */ }
}

let binding = Binding::<Inventory>::new(service_scope)?;    // the service's own grant, never request data
let envelope = binding.prepare(details, occurred_at, service_version, Correlation::Root)?;
binding.publish(&jetstream, &envelope).await?;            // after persisting it in the outbox
let received = binding.decode(subject, &headers, &body)?; // consumer side
```

Subjects: `v1.business.<tenant>.<owner>.event.notification.raised.v1` (business alerts, tasks) and
`v1.diagnostics.<tenant>.<owner>.event.notification.critical.v1` (critical technical alerts).
Schema: `contracts/schemas/nats-scoped-notification-v1.json`; see `examples/inventory_shortage.rs`.

Feature `hyper-transport` adds `inbox::Client` (`list`, `count`, `mark_read`, `acknowledge`;
see `examples/registry_inbox.rs`).

## Behavior

- `Producer::accepts` is the allowlist for codes, entity kinds and parameters. Entities are owner
  kinds with 1-3 UUIDs, never URLs; parameters are booleans or counts only. Bodies are capped at 7 KiB.
- `decode` checks subject, envelope, tenant, organization and source against the binding before any
  effect. Errors and `Debug` output are redacted. Broker publish ACLs are still the proof of who
  published; organization confidentiality needs separate NATS accounts.
- A publish timeout is `UnconfirmedPublication`: keep the outbox record and retry the same envelope.
  `replay` re-checks the binding and keeps the original bytes.
- Inbox: Registry returns `503` for disabled or catching-up projections (`Unavailable`). Cursors are
  opaque and bound to caller and scope. A write timeout leaves the outcome unknown; no retry.
