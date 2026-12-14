# Documents owner client

`erp4us-documents` is an opt-in Rust consumer for the Documents owner's
[HTTP v1 API](https://github.com/erp4us-org/erp4us/blob/284061c5342b078d7cccb7bc47519f52f8af9bb0/contracts/openapi/documents-v1.yaml),
including the order-linked mail evidence operation in OpenAPI 1.2.0
from Backend [#624](https://github.com/erp4us-org/erp4us/pull/624).
Pin the crate by full SDK Git SHA and commit the reconciled consumer lockfile:

```toml
erp4us-documents = { git = "https://github.com/erp4us-org/erp4us-sdk", rev = "<full-reviewed-SDK-SHA>", version = "0.4.0" }
```

`Reference` takes an owner-configured kind code and a non-nil UUID. The
[pinned owner runbook](https://github.com/erp4us-org/erp4us/blob/d027023e9a5d4267bcf15277a49b131dd7ab196d/docs/development/documents.md#business-references-and-ui-handoff)
lists the supported namespaces and their separate read and attach decisions.

Construct a `Peer` from trusted Documents configuration and a `Client` from
that peer, the original verified `Authorization` header, the selected
tenant and organization, and a per-file byte limit. The bundled HTTP/1
transport is plaintext for a private trusted hop. It forwards both scope
selectors once, applies one total deadline per request, and does not follow
redirects, cache or retry. Documents and the owners of the linked entities
decide access on every operation. No successful Documents payload echoes the
tenant/organization selectors; the client tags upload and version evidence
with the scope used to obtain it and checks entity, document, upload and
version identifiers where the operation provides a reference to compare.

## Read, upload and recover

- Use `directory` with a `Reference` to browse documents linked to an entity.
  An unfiltered directory requires the owner's directory permission. Continue
  with `next_cursor` under the same actor, scope and filters even if a page is
  empty; Documents controls cursor validity. `document`, `versions` and
  `version` read current metadata and immutable metadata separately.
- Build a `StageUpload` with a stable command ID, either a `NewDocument` or
  a `NewVersion` target, the file name, declared MIME type, nonzero byte count
  and `Sha256::digest(&bytes)`. Save this declaration and the upload ID once
  known. `stage` distinguishes `Write::Created` (201) and `Write::Replayed`
  (200). Documents can normalize metadata and applies its own content and
  attachment policy. The client sends the original declaration on each
  caller-directed replay.
- `put_content` takes exact `Bytes`, checks size and SHA-256 against the scoped
  upload evidence, and sends the declared MIME type as `Content-Type`.
  Documents performs file structure verification and persistence. The
  `application/octet-stream` entry on the OpenAPI PUT does not add a permitted
  stage media type. Files are buffered within a caller-chosen cap; metadata
  replies have a separate 2 MiB limit.
- `finalize` returns an immutable `Version` and authorized current metadata.
  On replay, the current document can have advanced while the released version
  remains unchanged. `get_upload` reports the owner state, expiry, nullable
  release version and reason. A `Staged` upload can also represent a write in
  progress; expiry is interpreted by the owner and does not invalidate historical
  evidence of an already released upload.

After an uncertain mutation, explicitly decide how to reconcile. A transport
failure, invalid success response or cancellation is not a negative receipt.
If the stage response is lost, replay the identical declaration with the same
command ID and actor. If a PUT or finalize response is lost, read back the known
upload ID, then choose the same PUT or finalize again as appropriate; confirmed
immutable versions can also be fetched by number.

## Metadata, links, categories and audit

Use the document's `revision` for `patch_document`, `add_link` and `remove_link`.
This revision is separate from the immutable file version used for a replacement
upload. A patch changes only supplied fields; empty description and category
strings clear their fields. Use `categories` and `create_category` for the
organization's owner-managed codes, and use `DirectoryQuery::category` to filter.
Categories are scoped to the selected organization; creating one requires its
own grant.

```rust,ignore
let current = client.document(document_id).await?;
let patched = client.patch_document(document_id, &DocumentPatch {
    expected_revision: current.revision,
    title: None,
    description: None,
    category: Some(configured_category.code.clone()),
}).await?;
let linked = client.add_link(document_id, patched.revision, &another_reference).await?;
let page = client.directory(&DirectoryQuery {
    reference: Some(another_reference.clone()),
    category: linked.category.clone(),
    limit: Some(25),
    ..DirectoryQuery::default()
}).await?;
```

Starting a document or changing links requires owner read and attach decisions
on all affected references, including the one to remove. Even a directory
filtered by one reference only returns documents for which every link is
readable. A document must retain at least one link. With the current revision,
adding an existing link returns unchanged metadata. After an uncertain link or
metadata write, use `document` to reconcile the revision and the intended change
before deciding whether to submit another write. After uncertain category
creation, use `categories` to inspect the requested code.

`audit` requires `documents.audit.read` and access to the document. It yields
newest-first entries. Continue with the returned cursor on the same document;
directory and audit cursors are opaque and distinct.

`Error::OwnerStatus` preserves the actual status while discarding raw error
bodies: for example `403` for missing operation permission, `404` for hidden
or absent records, `409` for stale state or a conflicting change, `410` for
expiry, `422` for rejected input or an unconfigured reference kind, and `503`
for dependency failure. The pinned owner can also return `422` at the link
limit. Transport failures and invalid successful replies have separate error
variants; the SDK does not retry or interpret free-form owner problem text.

## Download

Pass the `Version` from immutable readback or finalize to `create_download_grant`.
The grant carries the owner's `expires_at` and is bound to the peer, original
bearer, scope and version evidence. Keep it in memory: it cannot be serialized
and its debug output omits the secret. `redeem` sends the secret in the JSON
POST body to the canonical relative Documents route. Documents decides expiry
and rechecks access. The client checks `no-store`, `nosniff`, attachment, exact
MIME and SHA-256 headers, body length and SHA-256 against the immutable version
before returning any bytes. There is no client-side access to object storage.

## Native mail evidence

- `.eml` is `MediaType::Eml` (`message/rfc822`). Documents requires a
  newline-terminated outer header block of at most 64 KiB, at most 998 bytes
  per line, one nonempty `From` and `Date`, and a blank separator.
- `.msg` is `MediaType::Msg` (`application/vnd.ms-outlook`). Documents accepts
  a strict compound-file subset with top-level `IPM.Note` mail properties,
  including supported subclasses, limited to 4 MiB or the configured per-file
  limit, whichever is smaller. A compound-file signature alone is insufficient.

The owner configures the general limit (10 MiB by default, at most 64 MiB).
The SDK uses the caller's independent transfer cap and passes owner decisions
through (e.g. `413` for size and `422` for rejected content). Both formats
preserve the original bytes. Hash the bytes you will send, without normalizing
line endings, and download as an attachment. Upload and download do not
extract text or attachments.

The existing owner HTTP adapter buffers binary PUTs, limits collected frames
even without `Content-Length`, and applies one deadline to the exchange. For
redemption, the client uses the verified version size as the response limit
and checks the complete hash before releasing evidence bytes. This path
supports the owner's mail sizes with a suitable caller cap; it has no
streaming download API.

For a linked v1 purchase order, get the chosen immutable `Version` from
`Client::version` or finalize, then call
`Client::purchase_order_mail_evidence(&version, purchase_order_id)`. The SDK
checks the returned document, version, order, digest and media type against
that selection. Documents checks the current link and read grants, verifies the
original bytes for supported extraction and returns a bounded outcome.
`MailExtraction::TextAvailable` carries the one-based MIME part and the exact
plain-text excerpt. Render it as inert text. Unusable mail (including ambiguous
plain text and unsupported MSG) returns an explicit status. Continue with
manual review when evidence is unavailable or needs correcting. See the
[Procurement confirmation flow](../erp4us-procurement/README.md#review-and-confirm-a-supplier-date).

For example, attach the same original EML to a saved supplier quotation and
an issued v1 purchase order:

```rust,ignore
let declaration = StageUpload {
    command_id: saved_command_id,
    target: UploadTarget::NewDocument {
        document: NewDocument {
            title: "Original supplier confirmation".into(),
            description: None,
            category: None,
            references: vec![
                Reference { kind: "supplier-quotation".into(), id: saved_quote_id },
                Reference { kind: "purchase-order".into(), id: issued_v1_order_id },
            ],
        },
    },
    file_name: "supplier-confirmation.eml".into(),
    media_type: MediaType::Eml,
    size_bytes: NonZeroU64::new(original_bytes.len().try_into()?).ok_or("empty file")?,
    sha256: Sha256::digest(&original_bytes),
};
```

`configured-supplier-quotation` is a distinct namespace; an identical UUID
does not identify the same record across the two kinds. The `sales-quotation`,
`sales-order`, `partner` and `stock-run-completion` kinds use their own saved
record IDs and owner checks. The pinned owner does not map exact-v2 purchase
orders, partial Sales orders, measured runs or composite identities.

[Backend #623](https://github.com/erp4us-org/erp4us/issues/623) tracks
supplier mail review separately. The reusable input from this client is the
authorized immutable version and its verified original bytes; the client
does not interpret them as a supplier confirmation.

## Check a reference at its owner

`ReferenceOwner` is an optional server-side adapter for a configured kind. It
forwards the original verified bearer and scope through the same bounded
`Peer`, with a `200` from the exact read endpoint required for visibility and
a separate `204` from the exact attach endpoint required for attachment. The
adapter reads no body. Denied and missing references share `Hidden`; unexpected
statuses and failed exchanges give `Unavailable`. It never constructs endpoints
from caller-supplied URLs or permissions.

For Master Data's [published Article check](https://github.com/erp4us-org/erp4us/blob/d027023e9a5d4267bcf15277a49b131dd7ab196d/contracts/openapi/master-data-v1.yaml):

```rust,ignore
let article_owner = ReferenceOwner::new(
    &master_data_peer,
    "article",
    "/v1/articles/{id}",
    Some("/v1/articles/{id}/document-attach-check"),
)?;
let decision = article_owner.check_attach(&verified_bearer, scope, &reference).await;
```

Documents still applies its own grants and checks all affected references.
Only register kinds with published owner APIs; omitting the attach route
deliberately leaves the kind read-only.

## Verification

`cargo test --locked -p erp4us-documents -p erp4us-owner-http --features
erp4us-owner-http/hyper-transport` covers scope, strict shapes and headers,
bounded binary content and explicit recovery after lost replies.

The existing SDK `documents-storage-owner` job also runs
[`documents_client.py`](../../tests/integration/documents_client.py) on the
exact SDK head. The disposable downstream Cargo project resolves the Documents
and Procurement clients and transport from that Git SHA and verifies its
reconciled lock.
The [pinned Backend merge](https://github.com/erp4us-org/erp4us/commit/284061c5342b078d7cccb7bc47519f52f8af9bb0)
builds with its original lock. The rehearsal reuses the owner's synthetic
identity, Sales and Procurement fixtures with real Master Data, MongoDB and
Garage. The loopback relay loses already accepted stage, PUT and finalize
responses for both a PDF and an EML. Typed readback and replay recover one
release for each. The mail has commercial links to saved Sales and supplier
quotations, a Sales order and an issued v1 purchase order; both supplier quote
namespaces are exercised. A synthetic bounded MSG becomes version 2. The
client verifies immutable versions, exact bytes and SHA-256 for both formats,
and observes the owner's rejections for malformed mail, an oversized MSG and
a stale replacement. It also exercises owner attach denial and exclusion when
one reference is unreadable.

After the MSG release, the client can still read the older EML's exact inline
MIME evidence. The test checks the typed unsupported MSG and ambiguous date
outcomes, wrong order and foreign-scope denials, preview without a write,
source mismatch and stale conflicts, an explicit date change and a later
manual correction. Replaying the original command returns its original
receipt with provenance and leaves the corrected date in place.

The PDF proof still exercises real Article authorization, link and revision
changes, scoped categories, directory and audit paging, tenant/organization
denials and grant expiry. The MSG fixture establishes compatibility with the
bounded synthetic Outlook format, without a desktop export corpus.

To reproduce, fetch the exact Backend pin in a disposable local repository,
install `tests/contracts/requirements.txt`, and run on an isolated Docker
runner with the manifest and lock from the exact published Git commit:

```sh
export CARGO_TARGET_DIR="$TMPDIR/documents-client-target"
python -B tests/integration/documents_client.py "$BACKEND_CHECKOUT" "$(git rev-parse HEAD)"
```

`--locked-only` verifies the standalone Git consumer without starting the
owner or stores. Keep the target directory separate from rehearsals at other
Backend revisions. This is a private synthetic HTTP proof; it does not qualify
public HTTPS/OIDC, recovery after retention or a deployed owner configuration.
