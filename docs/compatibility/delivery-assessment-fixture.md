# Synthetic line delivery assessment interchange

For [SDK #95](https://github.com/erp4us-org/erp4us-sdk/issues/95), this check
reuses the evaluator and synthetic inputs from
[Backend #342](https://github.com/erp4us-org/erp4us/pull/342), merge
[`a186462c22efda771afada6111d5eadf9ca1d950`](https://github.com/erp4us-org/erp4us/commit/a186462c22efda771afada6111d5eadf9ca1d950).
The [runner](../../tests/contracts/delivery_assessment_interchange.py) reads
both source blobs from that Git commit, verifies their SHA-256 digests, runs the
eight owner tests, and reuses the owner's `snapshot`, `lot` and assessment
functions from disposable copies. The [exporter](../../tests/contracts/export_delivery_assessment.py)
selects evidence for the fixture; the owner alone calculates the outcome.

Run from the SDK root with Python 3.13, IANA zone data, Git 2.45 or newer, and
the pinned Rust toolchain. The local Backend Git repository must contain the
full commit and both blobs. The runner does not consult the Backend working
tree or fetch missing blobs. It builds the Rust example with `cargo run --locked`.

```sh
python3.13 -B tests/contracts/delivery_assessment_interchange.py \
  --backend-root /path/to/public/backend
```

The Rust and Python readers take the same UTF-8 bytes and independently check
them against the [reviewed observations](../../tests/contracts/fixtures/delivery-assessment.json).
Regeneration writes to a temporary directory, so an owner change cannot
silently replace the expected observations. The format is bounded to 64 KiB
and exactly the twelve named cases, with exact integer EA ratios and decimal
strings for receipt pieces. The scope and issued-line identity are retained
from both the assessment and the receipt checkpoint when present. The fixture
keeps explicit nulls distinct from omitted fields, zero, and an empty lot list.

| Case | Expected owner evidence carried through the fixture |
|---|---|
| Full | `10/10` EA posted, `6/10` EA physically on time, `4` EA observed late. The Monday physical lot is posted first, and both ERP postings come after Monday. Original Friday revision 1 and amended Monday revision 2 retain separate command IDs and recording times. |
| Exclusive deadline | Midnight after the Friday promise in `Europe/Berlin` is Friday at `23:00Z`. An acceptance exactly then is late; one a millisecond before it is on time. |
| Partial, before and at deadline | `6/10` posted and `6/10` observed on time, with `0` observed late EA. The window moves from `not_yet_due` to `deadline_passed`; the business date moves to Saturday while UTC is still Friday. Overdue-open remains unknown. |
| Past cutoff | The current posting snapshot cannot be read as a historical observation. Both ratios and the snapshot evidence are null. |
| Legacy and empty | A lot without physical acceptance time leaves the timing ratio and late quantity null even with `10/10` posted. An observed empty checkpoint has `0/10` posted and no physical delivery measure. |
| Denied, joined null, unsupported closure | No posted quantity or receipt evidence. A denied read has no commitments; a joined null can preserve commitments without saying why receipts were unavailable. An injected cancellation cannot establish closure or an open quantity. |
| Skipped midnight and unrecorded promise | `4/10` posted remains observable. Neither the nonexistent `Pacific/Apia` boundary nor the missing original promise yields a timing ratio or late quantity. |

Both readers reject the same mutations, including duplicate case names, JSON
members and lot identities; changed scope, source revision and cutoff; a
denominator changed from ordered to posted pieces; and fabricated zero or
lifecycle evidence. The owner suite separately exercises its 50/51-lot
boundary, invalid input scope and duplicate postings.

The exclusive deadline is the owner's proposal for this rehearsal. This
fixture gives no authorization, historical completeness, cancellation or
supplier OTIF guarantee. Before adopting a portable production contract,
Procurement and Inventory still need to agree on the authorized scope and
provenance, version and evolution rules, promise basis and cutoff/calendar
policy, observation completeness and corrections, denominator and aggregation,
and lifecycle ownership with explicit unavailable outcomes. See
[erp4us#124](https://github.com/erp4us-org/erp4us/issues/124),
[erp4us#257](https://github.com/erp4us-org/erp4us/issues/257) and
[erp4us#192](https://github.com/erp4us-org/erp4us/issues/192).
