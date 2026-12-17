# erp4us-messaging

NATS client for erp4us services: versioned subjects, the shared message envelope and thin
wrappers over Core NATS and JetStream. The envelope schema is
`contracts/schemas/nats-envelope-v1.json`.

```rust
use erp4us_messaging::{Connection, ConnectOptions, Contract, Delivery, Envelope, Kind, Layer, Route, Version};

#[derive(serde::Serialize, serde::Deserialize)]
struct Heartbeat { service: String }

impl Contract for Heartbeat {
    const ROUTE: Route<'static> = Route {
        layer: Layer::Diagnostics, domain: "runtime", kind: Kind::Event,
        resource: "service", action: "heartbeat",
    };
    const SCHEMA_VERSION: &'static str = "1.0.0";
    const PROTOCOL_SUPPORT: &'static str = "^1";
    const SCHEMA_SUPPORT: &'static str = "^1";
    const DELIVERY: Delivery = Delivery::Core;
}

let nats = Connection::connect("nats://localhost:4222", ConnectOptions::new()).await?;
let heartbeat = Heartbeat { service: "my-service".into() };
let envelope = Envelope::system(heartbeat, Version::new(1, 0, 0), "my-service", Version::new(0, 1, 0))?;
nats.publish(&envelope).await?;
```

- `Route::subject` builds an exact subject; `Route::all_scopes` subscribes across scopes but never
  across protocol or schema majors.
- `JetStream::publish` waits for the stream acknowledgement and fails with `UnexpectedStream` if
  another stream acknowledged it. `operations()` exposes the native context for provisioning and
  pull consumers.
- `Envelope::decode` checks subject, headers and body together; inconsistent headers, unsupported
  versions or a contract/transport mismatch return a typed `Error`. Nothing is retried implicitly.
- `Envelope::tenant` starts a tenant-scoped chain for a verified actor (`TenantScope`);
  `caused_by` continues the correlation of the message that caused it.

## Consumer loop

`Worker` drives a provisioned durable pull consumer (explicit ACK, `max_deliver = -1`), one
message at a time: decode the envelope, call the handler, then ACK, NAK or TERM.

```rust
use erp4us_messaging::{Outcome, Worker};

let backoff = [1, 2, 4, 8].map(std::time::Duration::from_secs);
let worker = Worker::new("ERP4US_BUSINESS_EVENTS_V1", "my-durable", &backoff)
    .invalid_reason("invalid-or-forbidden-envelope");
let error = worker
    .run::<ReceiptRecorded>(
        &jetstream,
        async |received| match apply(received.envelope).await {
            Ok(()) => Outcome::Ack,
            Err(Unavailable) => Outcome::Retry,
            Err(Conflict) => Outcome::Quarantine("conflicting-receipt"),
        },
        async |record| store.quarantine(record).await.is_ok(),
    )
    .await;
```

- `Retry` NAKs with `backoff[delivered - 1]`; on delivery `backoff.len() + 1` it becomes a
  quarantine with reason `retry-exhausted` (the delivery cap).
- A message that does not decode is quarantined with the invalid reason; the handler never sees it.
- Quarantine TERMs only after the hook returned `true`; otherwise the delivery comes back after
  the quarantine retry delay (10 s by default).
- `run` returns the error that stopped it: broker failure, unexpected delivery metadata or the
  end of the stream.

No feature flags.
