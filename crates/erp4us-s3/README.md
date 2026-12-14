# erp4us-s3

Transport for one private bucket on an S3-compatible store (SigV4, path-style addressing, built on
the AWS SDK for Rust). It moves bytes; the owning service authorizes each operation, derives keys
from verified scope and its own records, and validates media and integrity.

```rust
use erp4us_s3::{PutMode, Settings, Storage};
use std::{path::Path, time::Duration};

let storage = Storage::from_secret_file(&Settings {
    endpoint: "https://s3.internal:3900",
    bucket: "documents",
    region: "garage",
    access_key_id: "GK...",
    secret_access_key_file: Path::new("/run/secrets/s3-secret"),
    max_object_bytes: 25 * 1024 * 1024,
    connect_timeout: Duration::from_secs(3),
    operation_timeout: Duration::from_secs(15),
})?;
storage.put("tenant/org/doc-id", "application/pdf", bytes, PutMode::IfAbsent).await?;
let bytes = storage.get("tenant/org/doc-id").await?;
```

No feature flags.

## Behavior

- Configure once at startup from operator settings, never from request data. Plain HTTP only inside
  a trusted private network. No redirects, no AWS profile or instance-metadata credentials.
- The secret file is UTF-8, up to 4 KiB, whitespace-trimmed. Rebuild the client after rotation.
- Errors are redacted (`ConfigError`, `StorageError`). Keep AWS SDK/Smithy tracing off in service
  logs; it can include object paths and headers.
- `get` enforces `max_object_bytes` and the deadline over the whole read; 404 is `NotFound`.
  `delete` treats 404 as success. `ping` is a bucket `HEAD`.
- `PutMode::IfAbsent` sends `If-None-Match: *` (412 is `PreconditionFailed`); some stores ignore it,
  so use fresh owner-generated keys when bytes must never be replaced.
- Every request is attempted once. After a timeout or lost reply a write may have committed.
