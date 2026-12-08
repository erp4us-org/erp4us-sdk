# WP1 business value prototypes — non-normative

These JSON Schema definitions are review fixtures for the canonical
[Backend WP1 ADR discussion](https://github.com/erp4us-org/erp4us/issues/354),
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

The design tests exact decimal strings with an illustrative wire bound (18
integer digits, six fractional digits; tighter scale may apply). Quantity and
UnitPrice trim fractional trailing zeros on serialization; Money retains
currency minor digits. The sign of a business operation, valid unit and
currency references, permissible conversion, and posting date come from
authoritative owner context. The prototype does not choose those policies.
