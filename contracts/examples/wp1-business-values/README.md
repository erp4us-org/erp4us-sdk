# Business values v1: examples

Conformance examples for `contracts/schemas/business-values-v1.json` (vocabulary `1.0.0`). The
bundle manifest `contracts/business-values-bundle-v1.json` pins the schema and corpus digests.

## Using the schema

Vendor `business-values-v1.json` byte-for-byte from a pinned SDK revision and reference a fragment,
not the file root, with remote retrieval disabled and `date` format assertion enabled:

```yaml
$ref: '../schemas/business-values-v1.json#/$defs/Quantity'
```

Fragments: `Quantity`, `Money`, `UnitPrice`, `BusinessDate`. All fields are required and non-null;
extra fields are rejected. Wrap them in an owner schema for policy constraints or extra fields.

## Rules the corpus checks

- Decimals are canonical base-10 strings: at most 18 integer digits; quantities and unit prices up
  to six fractional digits; money exactly the currency's minor digits. No JSON numbers, exponents,
  locale separators, insignificant trailing zeros or negative zero.
- Operating currencies: EUR, USD, CHF, GBP, CNY. JPY and KWD appear only in `conformanceOnly` cases.
- Unit scales (e.g. `EA` 0, `KG` 3) are owner context. Pack conversions are frozen on the issued line.
- Compute line amounts exactly and round once at currency scale. New amounts round half-up
  (`proposed-half-up.json`); the `pricing` cases show the historical half-even results; sum
  posted amounts without rounding again.
- `BusinessDate` comes from the posting instant in the owner's business time zone and is stored
  alongside a separate UTC `recordedAt`.

## Files

- `examples.json`: synthetic corpus; `rejections` name the failing layer (test labels, not API errors).
- `proposed-half-up.json`: midpoint cases for commercial rounding, exercised by
  [the conformance tests](../../../crates/erp4us-values/tests/conformance.rs) separately from the v1 bundle.
- `values.schema.json`: historical prototype, non-normative.

```sh
python3 -B contracts/verify_business_values_bundle.py
python3 -B tests/contracts/check.py
node tests/contracts/wp1_business_values_reader.cjs
```
