# WP1 business value prototypes — non-normative

These JSON Schema definitions are review fixtures for the canonical
[Backend WP1 ADR discussion](https://github.com/erp4us-org/erp4us/issues/354)
and [proposed ADR 0009](https://github.com/erp4us-org/erp4us/pull/355),
following SDK [#100](https://github.com/erp4us-org/erp4us-sdk/pull/100)'s
[decision brief](../../../docs/compatibility/value-vocabulary-decision-brief.md)
and the practitioner questions in [erp4us#42](https://github.com/erp4us-org/erp4us/issues/42)
and [erp4us#56](https://github.com/erp4us-org/erp4us/issues/56).

The shapes in [`values.schema.json`](values.schema.json) are standalone
Draft 2020-12 definitions (`#/$defs/Quantity`, `Money`, `UnitPrice`, and
`BusinessDate`). Validate against a specific definition, with `date` format
assertion enabled. Fields are required and non-null; extra properties are
rejected in this prototype to make typos visible. There is no public schema ID,
bundle entry, protocol/payload version or runtime reader using these shapes.

## Examples and ADR choices

[`examples.json`](examples.json) is a synthetic corpus. Its `context` is
test input and has no authority over owner policy. `rejections` identifies
the failing layer (`schema` for structural or lexical failures; other labels
for trial contextual checks). These labels are test expectations, not HTTP
or event errors. The service example uses a two-place operation for `H` to
exercise stricter local scale within ADR 0009's proposed three places.

| Area | Trial choice and evidence | Still for the ADR |
|---|---|---|
| Quantity | Exact base-10 `value`, 18 integer and up to six fractional digits at the wire, with tighter context (`EA`/`CASE`: 0, `KG`/`M3`: 3, service `H`: 2). Trim fractional trailing zeros for a unique representation; reject numeric JSON, exponents, locale separators and signed zero. Signed adjustments and zero balances are structurally expressible. | Fix bounds, unit vocabulary and per-operation scale/sign rules. A global scale is simpler but admits fractional pieces or loses precision for measured goods. Keep source precision separately where trailing zeros have meaning. |
| Fixed pack | An issued line freezes a rule for its article and revision: `2 CASE × 12 EA/CASE = 24 EA`. A later rule yields `20 EA` on a new line; replay still uses the issued snapshot. A missing rule or one for another article cannot supply the conversion. | Agree on Article stock/purchase/sales unit ownership, snapshot timing, evidence needed on owner documents and residual handling when conversion exceeds stock scale. |
| Measured receipt | Ordered `825 KG`, observed `820.5 KG`, accepted `1.375 M3` on one lot and `1.26 M3` on another. The lot, source, observation time and moisture context travel with each example. Equal observed masses do not imply equal accepted volumes. | Define required observation provenance and who accepts the stock measurement. Keep nominal, observed and accepted quantities separate; review when missing/incompatible evidence blocks posting. No cross-lot or global mass-to-volume rule is proposed. |
| Money and UnitPrice | `Money.amount` retains exactly the contextual minor digits (trial JPY 0, EUR 2, KWD 3); an uppercase three-letter token alone does not establish support. `UnitPrice.amount` uses independent canonical precision (up to six fractional digits in the trial). Its `per` is a strictly positive `Quantity`: prices per 1, 100 and 1000 EA are equivalent in the example, and `0.5 KG` is also expressible. A price of zero is expressible. | Agree on currency list/metadata source, price precision, canonical display/scale, whether negative prices are allowed in which operations, and acceptable price-basis units. Unlike currencies need explicit exchange policy. |
| Rounding and bounds | Use an exact intermediate (`exactRatio` in the corpus is a rational test oracle, not a wire value). The trial half-even rule rounds once at the currency scale: the credit `-0.025` becomes `-0.02`; `1/3` KWD becomes `0.333`. Two exact `0.0135` EUR lines give `0.02` when each is rounded, versus `0.03` when the sum is rounded. Both operands can fit while the Money result overflows the trial width. The fixture rejects that result instead of wrapping or saturating. | Set intermediate/output limits, midpoint and posting rules, including credits and any residuals. Document rounding needs deterministic allocation if rounded lines must add up to the total; do not round the quoted price first. |
| BusinessDate | Freeze a calendar `date` and `timeZone` with the business fact. Keep `recordedAt` separate: the same UTC instant is February 28 in New York and March 1 in Berlin. A changed default does not relabel the historical posting. The schema checks shape/calendar date; the runner resolves zones. | Agree who selects the date and zone, zone aliases and data versions, backdating and closed periods. The instant-to-date example illustrates a possible default, not a required derivation. |
| Tax extension | Determined zero Money is explicit. No tax fields are part of these primitive shapes. | Future owner documents may reserve an opaque tax category and net/tax/gross amounts with unknown distinct from zero; see the decision brief. |

## Running the examples

From the SDK root with `tests/contracts/requirements.txt` installed:

```sh
python -B tests/contracts/check.py
node tests/contracts/wp1_business_values_reader.cjs
```

The Python check validates the definitions and examples, decodes decimal
strings exactly, re-serializes them deterministically and checks rejection
reasons and synthetic scenario results. The Node reader independently
round-trips the standalone positive examples, including amounts beyond
JavaScript's safe integer range, using `BigInt` coefficients. It does not
reimplement the context or rounding checks.

No producer, consumer, posting or migration is introduced here. Existing
EA/EUR contracts remain in their current majors. After ADR approval, any
adoption needs an owner-specific compatibility and migration plan; the
existing schema and runtime pins are not candidates for replacement here.
