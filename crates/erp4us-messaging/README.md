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

No feature flags.
