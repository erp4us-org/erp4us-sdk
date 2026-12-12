# Procurement v1 reads

The [owner OpenAPI] at Backend `caeac7e205d9995e9ab44654e4de652f9b8eba4c`
defines these reads. Use [`erp4us-owner-http`](../erp4us-owner-http/src/lib.rs)
with an adapter that selects a configured Procurement origin, supplies the
verified caller's bearer and both scope headers, and encodes the query once.
Use a total request deadline and limit collected bytes, including decompressed
bytes. Do not follow redirects, cache, or log bearer credentials, response
bodies or raw transport errors. The SDK also checks response length before
JSON parsing. Use `RECEIPT_SOURCE_MAX_BYTES` (16 KiB, the owner limit) for
receipt source and `PURCHASE_READ_MAX_BYTES` (512 KiB) for the other reads.

| API | Live meaning |
|---|---|
| `Client::directory` | Requires `procurement.purchase-order.read`. Filters match the same issued order; a SKU match returns all its lines. Reuse `page.next` verbatim with the same actor and scope. The token is opaque and pages are live. Start a fresh `DirectoryBrowse` when a filter or scope changes. |
| `Client::issued_batch` | Same read grant. Read by exact `plan_id`. The batch retains the original frozen supplier, EUR decimal strings, SKU/revision and whole-`EA` quantities. The legacy body still has no PO number. |
| `Client::receipt_source` | Requires `procurement.purchase-order.receipt-source.read` and owner-enforced separation from the preparer, approvers and issuer. Select one line by both purchase UUIDs. The allowlisted body contains immutable issuance, with no commercial fields or received balance. |
| `Client::expected_supply` | Purchase order read grant. One exact SKU in the plan's batch; confirmation dates are distinct from physical receipt and outstanding quantity is always unavailable. |
| `Client::receipt_status` | Purchase order read grant; requires the owner's opted-in Automation projection. `Observed` describes a contiguous sequence and is eventually consistent. `Unknown` has null balances, including when a gap makes evidence unusable. |

Show an unnumbered label for a historical `purchase_order_number: null` and
link using UUIDs. Keep unnumbered orders searchable. The directory's receipt
observations have no open balance. The separate status route's open quantity
applies only through the reported sequence. Neither route proves current
balance, closure, or authority to post a receipt. Keep unavailable, denied,
missing, invalid and empty results distinct.

The wire omits scope from these successful responses. Treat only authorized
responses from the configured owner as scoped. The SDK checks echoed plan and
line identifiers where present; it cannot reauthenticate an HTTP payload.
Historic nulls are retained, and quantities and prices must not be coerced
to numeric JSON or binary floating point.

See the [consumer migration recipes](../../docs/migration/current-owner-queries.md)
and [language-neutral exchanges](../../contracts/examples/procurement-purchase-reads-v1.json).

[owner OpenAPI]: https://github.com/erp4us-org/erp4us/blob/caeac7e205d9995e9ab44654e4de652f9b8eba4c/contracts/openapi/procurement-v1.yaml
