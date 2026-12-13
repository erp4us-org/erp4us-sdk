# Private S3 transport

Opt in by adding `erp4us-s3` as a Cargo Git dependency at a reviewed full SDK
commit and committing the reconciled consumer `Cargo.lock`. The package uses the
same AWS SDK for Rust as the existing Documents and Master Data wrappers for
SigV4, HTTP(S) and path-style bucket addressing.

## Trust and behavior

- Construct `Storage::from_secret_file` once at startup from operator settings.
  Supply a DNS name or IPv4 address with an optional port and no path beyond
  trailing slashes, the private bucket, its region, and a dedicated storage
  access key ID. Use HTTPS with normal certificate verification unless HTTP
  stays within a trusted private network. Keep endpoints and credentials out
  of request input. The transport does not follow redirects or discover
  credentials via AWS profiles or instance metadata.
- Mount the UTF-8 secret as a restricted regular file (up to 4 KiB; surrounding
  whitespace is trimmed). The operator owns the file path, permissions and
  rotation; rebuild the client or restart the service after rotation. The
  transport exposes only typed redacted errors. Keep verbose AWS SDK, Smithy
  and HTTP tracing disabled in service logs; dependency tracing can include
  object paths, request headers and response details.
- Give each owner the minimum private bucket permissions it needs. One
  client binds one bucket and one credential. It accepts opaque keys and does
  not enforce tenant or organization isolation within a bucket. The owner
  authorizes each operation, derives the key from verified scope and its
  own records, validates media, length and integrity, and sets byte and
  connect/operation limits. Never pass an arbitrary end-user object key or
  give a browser access to the store.
- `ping` is `HEAD` on the bucket. `get` returns complete bytes or `NotFound`
  on a 404 and checks both the declared and streamed length. The deadline
  covers the entire read. `put` checks the supplied length and sends the
  bytes and content type. The AWS SDK's optional checksum headers/trailers
  are disabled. Non-object response bodies are limited to 64 KiB.
- `PutMode::Unconditional` sends no precondition; `PutMode::IfAbsent` sends
  `If-None-Match: *` and reports `PreconditionFailed` on an HTTP 412.
  Some stores ignore this header, including the pinned Garage 1.0.1 fixture.
  Use distinct owner-generated keys when a write must never replace bytes.
  No operation is automatically retried. After a timeout, lost response, or
  cancellation, follow the owner's reconciliation policy; a write may have
  committed. `delete` targets the exact key and treats 404 as success.

## Adopt Documents first under [erp4us#511](https://github.com/erp4us-org/erp4us/issues/511)

At [Backend #589](https://github.com/erp4us-org/erp4us/commit/c4e0cf7e63b21ffdd1e7b8df05b176d0c3a3b4e8),
[Documents](https://github.com/erp4us-org/erp4us/blob/c4e0cf7e63b21ffdd1e7b8df05b176d0c3a3b4e8/services/documents/src/storage.rs)
uses a conditional PUT and one attempt, a 3 s connect timeout and a 15 s
operation/read deadline.
[Master Data](https://github.com/erp4us-org/erp4us/blob/c4e0cf7e63b21ffdd1e7b8df05b176d0c3a3b4e8/services/master-data/src/object_storage.rs)
uses unconditional PUT, a 3 s connect timeout and a 10 s operation timeout.
Its old wrapper can make two attempts; separately review uncertain-write
handling and the full-read deadline before migrating it.

1. In a reviewed Backend PR, replace only Documents' direct AWS dependency
   with `erp4us-s3 = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<full-reviewed-SDK-SHA>", version = "0.1.0" }`.
   Reconcile its lockfile without advancing other pins. Use the
   [rehearsed adapter](../../tests/integration/documents_s3_adapter.rs) to
   keep the `DOCUMENTS_STORAGE_*` variables, timeouts, `IfAbsent` mode,
   readiness check and owner error mapping.
2. Leave permissions, generated write-claim keys, discarded-key cleanup,
   checksum/length verification, immutable MongoDB metadata and download
   grants in Documents. In particular, keep the fresh-key rule after an
   uncertain PUT even on a peer that advertises conditional writes.
3. Run locked checks and the real Documents suite. Roll back the dependency,
   lockfile and adapter together if needed; the same bucket, key namespace,
   metadata and stored bytes are usable without conversion. This rehearsal
   does not adopt the crate in Backend or qualify a production store.

## Verification

Run `cargo test --locked -p erp4us-s3` for the synthetic loopback peer tests.
With a local Git repository containing the pinned Backend commit, and the full
test SDK revision available from GitHub:

```sh
export CARGO_TARGET_DIR="$TMPDIR/documents-target"
python3 -B tests/integration/documents_s3.py "$BACKEND_GIT" "$(git rev-parse HEAD)"
```

The script builds and tests the actual Documents package in a disposable Git
archive, checks its direct resolved dependency and exact lockfile, and leaves
both source repositories untouched. The SDK CI `documents-storage-owner` job
adds `--live` and runs the pinned Backend suite with its disposable MongoDB
replica set, digest-pinned Garage, synthetic identities and real Master Data
reference reads. That suite checks the store independently of this transport,
including lost replies, recovery, authorization and integrity.
