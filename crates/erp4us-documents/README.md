# erp4us-documents

Scoped client for the Documents service (HTTP v1): directory and metadata reads, staged uploads,
links and categories, audit, download grants, purchase-order mail evidence, and an optional
`ReferenceOwner` adapter that checks read/attach decisions at the owner of a linked entity.
Business client; planned to move to the Documents service.

```rust
use erp4us_documents::{Client, Sha256, StageUpload, Write};

let client = Client::new(&peer, &bearer, scope, 25 * 1024 * 1024)?; // per-transfer byte cap
let declaration = StageUpload { command_id, target, file_name, media_type,
    size_bytes, sha256: Sha256::digest(&bytes) };
let (Write::Created(upload) | Write::Replayed(upload)) = client.stage(&declaration).await?;
let upload = client.put_content(&upload, bytes.into()).await?;
let (Write::Created(released) | Write::Replayed(released)) = client.finalize(&upload).await?;
let grant = client.create_download_grant(&released.version).await?;
let original = grant.redeem().await?;
```

No feature flags (always uses the `erp4us-owner-http` hyper transport).

## Behavior

- Each call is one exchange with one total deadline; no redirects, caching or retries. Documents
  reauthorizes every operation.
- Upload and version evidence is tagged with the scope used to obtain it; using it in another
  scope is `Error::ScopeMismatch`. Echoed document, upload and version IDs are checked.
- `put_content` and `redeem` check size and SHA-256 against the evidence before returning; a
  mismatch is `ContentMismatch`, over the cap is `ContentLimit`. Metadata replies are limited to 2 MiB.
- A lost reply or cancelled future does not mean a write failed: replay the identical `StageUpload`
  (same command ID), or read back with `get_upload` before repeating `put_content`/`finalize`.
- `Error::OwnerStatus` keeps the HTTP status (403, 404, 409, 410, 413, 422, 503) and drops bodies.
- Download grants cannot be serialized and their `Debug` output omits the secret.
- `.eml` (`MediaType::Eml`) and `.msg` (`MediaType::Msg`) are stored byte-for-byte; hash exactly the
  bytes you send. `purchase_order_mail_evidence` returns a plain-text excerpt; render it as inert text.
