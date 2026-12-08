# WP1 business values v1: conformance and owner adoption

The SDK vocabulary implements
[accepted Backend ADR 0009](https://github.com/erp4us-org/erp4us/blob/d3ae33ff12f96b22bfe00320ee537cfd510a23a6/docs/adr/0009-business-value-vocabulary.md)
([WP1 decision](https://github.com/erp4us-org/erp4us/issues/354),
[erp4us#345](https://github.com/erp4us-org/erp4us/issues/345)). They build on
SDK [#100](https://github.com/erp4us-org/erp4us-sdk/pull/100)'s
[decision brief](../../../docs/compatibility/value-vocabulary-decision-brief.md)
and the practitioner questions in [erp4us#42](https://github.com/erp4us-org/erp4us/issues/42)
and [erp4us#56](https://github.com/erp4us-org/erp4us/issues/56).

## Stable local references

Vendor [`contracts/schemas/business-values-v1.json`](../../schemas/business-values-v1.json)
byte-for-byte from a reviewed immutable SDK Git revision. The
[bundle manifest](../../business-values-bundle-v1.json) records the schema
and corpus digests and vocabulary version `1.0.0`, independent of any owner
payload, NATS protocol or crate version. Resolve references from the including
document inside the owner's bundle, with remote retrieval disabled. For
example, from an OpenAPI 3.1 file in `contracts/openapi/`:

```yaml
$ref: '../schemas/business-values-v1.json#/$defs/Quantity'
```

In an owner JSON Schema in `contracts/schemas/`, use
`business-values-v1.json#/$defs/Quantity`. The four public fragments are
`#/$defs/Quantity`, `#/$defs/Money`, `#/$defs/UnitPrice`, and
`#/$defs/BusinessDate`. Reference a fragment rather than the file root.
Each value's fields are required and non-null; extra fields are rejected.
Enable `date` format assertion. Use an owner wrapper for policy constraints
and for additional fields such as `recordedAt`. The historical
[`values.schema.json`](values.schema.json) is the non-normative prototype
from [SDK #108](https://github.com/erp4us-org/erp4us-sdk/pull/108).

## Examples and ADR choices

[`examples.json`](examples.json) is a synthetic corpus. Its `context` is
test input and has no authority over owner policy. `rejections` identifies
the failing layer (`schema` for structural or lexical failures; other labels
for contextual checks). These labels are test expectations, not HTTP or
event errors. Cases marked `conformanceOnly` exercise JPY and KWD in a
separate test context; both currencies are rejected in the operating context.

| Area | Accepted decision and example evidence | Owner decisions and tradeoffs |
|---|---|---|
| Quantity | Canonical base-10 `value` has at most 18 integer and six fractional digits. Reject numeric JSON, exponents, locale separators, insignificant trailing zeros and negative zero. Orders, receipts and price bases are positive; an empty balance can be zero and signed deltas need an explicit owner contract. | Resolve configurable units in verified owner scope. The sample limits (`EA`/`CASE`: 0, `KG`/`M3`: 3, service `H`: 2) illustrate contextual limits. One global scale would admit fractional pieces or lose measurement precision. |
| Fixed pack | Master Data owns the revisioned Article stock unit and allowed trade units, which default to the stock unit. An issued line snapshots the rule ID, revision and directional operands: `2 CASE × 12 EA/CASE = 24 EA`. A later rule yields `20 EA` on a new line; replay uses the issued snapshot. | Owners decide contextual scales. Missing, incompatible or nonrepresentable conversions block posting. Quantization would first require a rule for recording the applied policy and residual. |
| Measured receipt | Inventory freezes ordered `825 KG`, observed `820.5 KG` and accepted `1.375 M3` on one lot or `1.26 M3` on another. Raw mass `820.500`, source, time, method revision and moisture context are separate evidence; the receipt does not change commercial terms. | Minimum provenance depends on the measurement method. Equal observed masses do not imply equal accepted volumes; a global factor would lose lot-specific evidence. |
| Money and UnitPrice | The initial operating set is EUR, USD, CHF, GBP and CNY (two minor digits each). `123` JPY and `1.234` KWD test zero and three digits only. Money keeps exactly the currency's minor digits. UnitPrice uses canonical decimal spelling with up to six fractional digits and any representable positive basis in a compatible unit, including `0.5 KG`; the quote example compares 1, 100 and 1000 EA. Both monetary types allow at most 18 integer digits. Documents use one currency; mixed currencies are rejected contextually. | Owners can impose tighter bounds and operation-specific sign and unit constraints. Price spelling does not prescribe quoted display precision. An implicit per-one basis or minor-unit-only price would lose supplier terms. FX is outside scope. |
| Rounding and bounds | Convert to the price unit using frozen terms, compute the line exactly (`exactRatio` is a test oracle), and round once at currency scale. The default half-even policy rounds `-0.025` to `-0.02` EUR. Sum posted amounts without a second rounding: two exact `0.0135` EUR lines post `0.02` versus `0.03` if rounded at document level. Checked arithmetic rejects a Money result beyond 18 integer digits even when the inputs fit. | Owners freeze the operands, applied policy/version and result, and decide which other rounding modes to expose. Document-level rounding would need a rule for allocating the difference across lines. |
| BusinessDate | The owner defaults the date from the posting instant in its applicable IANA business zone and freezes the pair alongside separate UTC `recordedAt`. The sample instant is February 28 in New York and March 1 in Berlin. Physical acceptance and requested delivery date remain separate. The runner resolves zones after schema validation. | Owners decide zone configuration, eligible roles and open-period policy. Backdating requires explicit policy, authorization and a known open period; unknown permission or period status denies it. Legacy unknowns remain unknown. |
| Tax extension | Future owner documents can retain an opaque tax category reference and optional rate and amount. Where offered, undetermined tax/gross totals are explicitly null; determined zero is Money. Freeze determined results with their inputs at issue. | Required tax evidence is an owner choice. A category or rate alone does not determine tax, and these primitive fixtures add no tax fields or tax engine. |

## Proposed half-up owner policy (non-normative)

[`proposed-half-up.json`](proposed-half-up.json) is a separate synthetic corpus
for review under [Backend #56](https://github.com/erp4us-org/erp4us/issues/56),
following the [practitioner input](https://github.com/erp4us-org/erp4us/issues/345#issuecomment-7528050248).
Revision `2` is illustrative. The accepted half-even policy, historical corpus
and pinned v1 bundle still apply. The proposed default would apply only to new
calculations after a reviewed ADR 0009 amendment and owner/consumer rollout.

- Round the exact net once per simple quote line at currency precision; ties
  go away from zero (`±1.005` → `±1.01`, `±0.025` → `±0.03`). Sum the
  resulting line nets without further rounding. The signed examples illustrate
  rounding symmetry; they do not enable credits on the current quote API.
- Use the frozen `2 CASE × 12 EA/CASE` conversion and the original
  `EUR 0.45 / 100 EA` price basis: `24 × 0.45 / 100 = 0.108` exactly,
  yielding `EUR 0.11`. The nonterminating quote keeps `44999/3000000` exact
  until currency rounding (`EUR 0.01`); rounding to six places first would
  incorrectly yield `EUR 0.02`. The six-place limit applies to input values.
- Unit increments are scoped owner configuration. For example, `1.26 H`
  fits `0.01 H` but fails `0.25 H` at the same decimal scale. All monetary
  values in a document must use its transaction currency. EUR is the proposed
  default; this does not remove other supported currencies or introduce FX.
- **Future invoice only:** Group posted line nets by VAT category **and**
  rate. For category `S` at `19%`, `EUR 0.03 + 0.03` yields a taxable base of
  `EUR 0.06`; exact tax is `EUR 0.0114`, rounded to `EUR 0.01` for the
  group. Rounding each line's VAT would incorrectly sum to `EUR 0.02`.
  This example illustrates the future rounding point; it adds no tax
  calculation or tax fields to the net-only quote policy.

### Schema and consumer compatibility

The canonical v1 `Quantity` and `UnitPrice` already represent the pack
operands, price basis and six-place input decimals. `Money` already
represents the signed, currency-rounded results. Unit increments, matching
currencies across a document and the rounding policy are contextual
owner constraints. The exact ratio belongs to calculation evidence, not a
`Money` value. Neither the canonical schema nor the historical prototype
needs a change; the new review corpus is outside the pinned v1 bundle.

[Procurement v1 `SupplierQuoteCalculation`](https://github.com/erp4us-org/erp4us/blob/264df5ef48f44c10aaa55ea39cbbca7f7b27d7f4/contracts/openapi/procurement-v1.yaml#L711-L749)
already carries a reduced exact ratio and `decimal: null` for a nonterminating
result. Its response fixes `supplier-quote-net-line`, revision `1`, `half-even`
and scale `2`, and the decoder merged in
[UI #130](https://github.com/erp4us-org/erp4us-ui/pull/130) checks all four
([decoder](https://github.com/erp4us-org/erp4us-ui/blob/d5592754fa7807bc4829639e7dd3a1497c01348a/src/supplier-quote-api.ts#L207-L223)).
It rejects a new revision or mode even when the amount happens to match.

After review, use an explicitly versioned owner path (a separate opt-in
operation or a new major for an incompatible replacement). Keep v1
responses on revision 1. Update readers before serving the new policy:
recognize the reviewed policy/revision/mode/scale combinations explicitly,
reject unknown combinations and show the owner's stored result. Preview and
save must bind the policy revision the buyer reviewed; a change before a new
save requires fresh review. On retry or historical read, preserve the
original policy, conversion revision, operands and result, including
half-even `±0.025` → `±0.02`. The fixture cannot establish API, persistence
or UI compatibility for a future owner implementation.

## Running the examples

From the SDK root with `tests/contracts/requirements.txt` installed:

```sh
python -B contracts/verify_business_values_bundle.py
python -B tests/contracts/check.py
node tests/contracts/wp1_business_values_reader.cjs
```

From the pinned SDK checkout, pass `--vendored-schema /path/to/owner/contracts/schemas/business-values-v1.json`
to the bundle verifier to check the owner's local copy against the pinned bytes.

The Python check validates the definitions and examples, decodes decimal
strings exactly, re-serializes them deterministically and checks rejection
reasons and synthetic scenario results, including the separate non-normative
half-up cases. The Node reader independently round-trips the standalone
positive examples from the v1 corpus, including amounts beyond JavaScript's
safe integer range, using `BigInt` coefficients. It does not reimplement the
context or rounding checks.

Existing EA/EUR contracts remain in their current majors. Replacing a
legacy scalar requires a reviewed new major; an additive operation can
adopt the values separately. Move readers before writers, retain old
documents and event bytes, and project back only when unit, precision and
meaning fit. Roll back to a compatible path without discarding new evidence.
The proposed first adoption in ADR 0009 pairs a scoped Master Data pack rule
with a non-binding Procurement draft. The owner must prove scoped access,
the outcome when the rule is missing, and that an authorized retry reuses
the saved calculation after a rule change. The corpus is synthetic and
does not establish live authorization, persistence or replay.
