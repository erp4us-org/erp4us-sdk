# Draft decision brief: quantity and money compatibility

For purchasing, receiving, Sales and maintainer review under [erp4us#42][42]
and [erp4us#56][56] ([UOM-001/002][uom], SC-02). WP1 is part of the remaining
[order-to-procurement acceptance][16].

**Recorded in [erp4us#345 §8][345]:** introduce exact decimal quantities with
explicit units in the next affected contract majors, keeping existing `EA`
and whole-piece contracts valid. WP1–WP5 run in parallel with the unchanged
VPS alpha. The ADR still requires maintainer approval. The ownership,
precision, rounding, date and tax choices below are recommendations for that
review. Document numbering belongs to WP4.

## Public baseline

| Surface | Evidence and compatibility boundary |
|---|---|
| SDK at [`2b9857af01f0b51ddd405d073506cd792bfecfb6`][sdk] | [`contracts/schemas/nats-envelope-v1.json`][envelope] is the shared envelope; [`contracts/nats-envelope-bundle-v1.json`][bundle] records SDK authority and the v1 bundle. The only other schema in that directory, [`nats-article-registered-v1.json`][article], is a Master Data compatibility fixture with exact protocol and payload versions `1.0.0`. There are no shared quantity, money or business-date schemas there. The observer manifest schema under [`contracts/examples/article-observer/`][observer] is part of an example bundle. |
| Backend at [`394d7d82898e2ec4ad2cb9dd2f479d949483e492`][backend]: Sales | [Sales v1 HTTP][sales] uses `EA`, `pieces` as a whole-number string (`1`–`1000`), and two-place strings for `unit_price` and `total`, with order currency `EUR`. [Order Confirmed v1][confirmed] carries whole `EA` without commercial amounts; [Sales arithmetic][sales-code] uses checked integer cents. |
| Same Backend: Inventory and Manufacturing | [Inventory v1][inventory] uses `EA`, including whole-string receipt/execution counts (`1`–`1000000`) and nonnegative whole stock balances. The owner [receipt-posted][receipt] and [netted-plan][netted] v1 events also constrain quantities to whole `EA`. [Manufacturing v1][manufacturing] uses whole-piece strings for runs and measured counts in its EA execution preview. |
| Same Backend: Procurement | The [v1 OpenAPI][procurement] uses whole `EA` in linked proposals, terms and issuance (some preview counts are JSON integers). Terms use exact two-place EUR strings, with `UnitPrice` capped at `9999999.99`; [owner arithmetic][terms] uses integer cents. [Procurement v2][procurement-v2] still uses whole `EA` for linked issued quantities. The v1 **manual draft** already accepts positive decimal strings up to three fractional places and buyer-entered codes such as `H`; these are draft evidence, without an Inventory binding. Manual prices are still two-place EUR. |
| Same Backend: Master Data and dates | [Master Data v1][master-data-api] registers tenant/organization-local unit codes [without Article bindings or conversion rules][master-data]. Its [supplier-price preview][preview] accepts three-letter currency tokens with two-place source prices; this is inbound evidence, not multi-currency posting. [Business date][date] is an example of date/zone semantics, not a shared posting contract; requested delivery dates and UTC recording/posting instants have separate meanings. |

These are inspection revisions. The Backend's [Cargo lock][lock] resolves
both SDK crates to `c50adda337a677e90b5cada1507b8fad12b88895`; that adoption
pin is distinct from SDK main and from the [reviewed Platform alpha
candidate][alpha]. This brief leaves those pins, majors, schemas and runtime
unchanged. [erp4us#190][190] records the repository split and ownership context.

## Options for the ADR

| Decision | Recommendation and trade-off |
|---|---|
| Quantity and scale | Use `{"value":"2.375","unit":"M3"}` (illustrative codes), parsed exactly in base 10. A uniform scale is simpler but would admit fractional pieces or constrain useful measurements. Prefer bounded precision and per-unit/operation scale (`EA` scale 0; trial scale 3 for `M3`); agree maximum digits, signed/zero rules for each operation, unit code resolution and canonical trailing-zero rules before publication. Reject excess scale, incompatible units and overflow before posting; reject JSON numbers, exponents and locale syntax at the wire boundary. Preserve raw measurement evidence separately if trailing zeros convey instrument precision. |
| Stock, purchase and sales units | A single Article unit is simpler and works for all-EA lines, but cannot express a supplier case or a separately measured receipt. Let Master Data own an Article revision's stock unit and allowed purchase/sales units and fixed rules; let each document owner freeze the applicable unit and fixed conversion on issue or confirmation. For measured receipts, Inventory freezes actual source and accepted stock quantities, observation provenance and time, and the applied rule/version where relevant. Keep ordered or nominal quantity separate from observed quantity; missing or incompatible conversion evidence blocks posting rather than guessing. |
| Money and price basis | Use `Money {amount, currency}` for a monetary amount with explicit supported ISO 4217 currency and minor digits. Use `UnitPrice {amount, currency, per: Quantity}` at independent, bounded precision. Support at least four fractional price digits and bases such as 1, 100 or 1000 units. A minor-unit-only price or an implicit “per 1” simplifies validation but cannot preserve many supplier quotes. Reject a zero/negative basis or an unconvertible price unit; never sum unlike currencies without an explicit exchange policy. |
| Rounding point | Preserve exact operands and intermediate arithmetic. For stock, prefer exact representation at the chosen stock scale, or require an explicit owner posting rule for quantization that records the residual. For priced lines, calculate `quantity in price unit × amount / per.value` without early rounding; use an exact ratio if division does not terminate. Start review with currency-scale rounding once per line (trial mode: half-even) and sum the posted lines. Document-level rounding retains more aggregate precision but needs a deterministic allocation rule to reconcile line totals. The ADR must fix the point, midpoint mode (including credits), bounds and residual handling. |
| Business date and zone | Prefer an owner-recorded ISO calendar date plus the applicable IANA business zone frozen on the posting, alongside a distinct UTC `recordedAt`. An instant alone plus the current default is cheaper but can move history to another accounting day. Agree who selects the date/zone, whether backdating is allowed, and how closed periods and missing legacy dates are handled. Preserve physical acceptance, ERP posting and recording as distinct facts wherever the owner captures them. |
| Neutral tax extension | Compare deferring all tax inputs with reserving neutral fields in future owner documents: line net amount, an opaque extension-owned tax category reference, and document net/tax/gross totals with explicit undetermined semantics. Prefer the latter only where the owner can freeze the inputs and distinguish absent/unknown from a determined zero. Do not infer net from an existing total or add jurisdictional logic, a tax engine, or accounting scope. |
| Schema location (R2) | Owner-local value definitions let teams evolve independently but can diverge. Prefer small language-neutral value schemas under SDK `contracts/schemas/` if the ADR approves shared versioned semantics and immutable references. Owners still define endpoint/event constraints, contextual conversions and document snapshots. No shared business entities or SDK business runtime. |

## Practitioner examples and counterexamples

- **Fixed pack:** purchase `2 CASE`, stock and sell in `EA`. The issued line
  freezes `12 EA / CASE` for this article; the receipt posts `24 EA`. Changing
  the pack to 10 affects future lines, while replay still yields 24. A
  different article's `CASE` or a missing factor cannot borrow this factor.
- **Measured timber:** a fictitious purchase is weighed at `820.5 KG`; the
  receiving clerk measures `1.375 M3` accepted for stock on that lot, with the
  observation source, time and moisture context recorded. A second lot of the
  same mass can yield `1.260 M3`. Keep the purchase/nominal quantity and both
  actual measurements for the receipt; a global kg-to-m³ factor or a fresh
  lookup on replay would invent history. Three `0.1 KG` entries total `0.3 KG`
  exactly; adding hours without a contextual rule fails.
- **Sub-cent price:** EUR `0.0045` per `1 EA` equals EUR `0.45` per `100 EA`.
  A line for `3 EA` is exactly EUR `0.0135` before rounding. Two such lines
  under the trial rule post EUR `0.02` in total; rounding the exact document
  sum instead yields EUR `0.03`. Rounding the price to cents first would
  yield zero. Example posted amounts `JPY 123` and `KWD 1.234` illustrate
  zero and three minor digits; forcing two digits changes the representation
  or value. Initial currency support is still a review choice.
- **Date and tax:** `2026-03-01T00:30:00Z` is February 28 in New York and
  March 1 in Berlin. A later office zone change leaves the New York posting
  date intact. An unresolved tax category cannot justify a zero tax total
  or a gross amount inferred from the net alone.

## Approval and compatibility gate

Ask receiving and purchasing to confirm unit roles, required nominal and
measured evidence, scale and denominators; ask Sales and finance to confirm
rounding examples, starting currencies, business-date ownership and the tax
extension. Record the maintainer's disposition in an ADR linked from [#42][42]
and [#56][56].

Only after ADR approval, plan affected owner HTTP and NATS payload majors
alongside the current contracts; changing `pieces` or a price string to a
value object in place is breaking. A payload-major change does not require
changing the NATS protocol prefix or SDK crate version. Migrate readers with
explicit supported versions before enabling new writers. Project to legacy
shapes only when units, precision and meaning are losslessly representable;
otherwise reject on the legacy route. Keep historical fixtures and replay
stored events with their original payloads and version. Before cutover,
verify both reader/writer generations, negative scale/unit cases and replay
after a rule change; rehearse rollback without discarding new evidence.
No schema publication, new wire major or runtime change is part of this draft.

[345]: https://github.com/erp4us-org/erp4us/issues/345
[42]: https://github.com/erp4us-org/erp4us/issues/42
[56]: https://github.com/erp4us-org/erp4us/issues/56
[16]: https://github.com/erp4us-org/erp4us/issues/16
[190]: https://github.com/erp4us-org/erp4us/issues/190
[uom]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/docs/requirements/catalog/UOM.yaml
[sdk]: https://github.com/erp4us-org/erp4us-sdk/commit/2b9857af01f0b51ddd405d073506cd792bfecfb6
[envelope]: https://github.com/erp4us-org/erp4us-sdk/blob/2b9857af01f0b51ddd405d073506cd792bfecfb6/contracts/schemas/nats-envelope-v1.json
[bundle]: https://github.com/erp4us-org/erp4us-sdk/blob/2b9857af01f0b51ddd405d073506cd792bfecfb6/contracts/nats-envelope-bundle-v1.json
[article]: https://github.com/erp4us-org/erp4us-sdk/blob/2b9857af01f0b51ddd405d073506cd792bfecfb6/contracts/schemas/nats-article-registered-v1.json
[observer]: https://github.com/erp4us-org/erp4us-sdk/blob/2b9857af01f0b51ddd405d073506cd792bfecfb6/contracts/examples/article-observer/bundle-v1.json
[backend]: https://github.com/erp4us-org/erp4us/commit/394d7d82898e2ec4ad2cb9dd2f479d949483e492
[sales]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/sales-v1.yaml#L199-L329
[confirmed]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/schemas/nats-sales-order-confirmed-v1.json
[sales-code]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/services/sales/src/domain.rs#L191-L232
[inventory]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/inventory-v1.yaml
[receipt]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/schemas/nats-inventory-purchase-receipt-posted-v1.json
[netted]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/schemas/nats-inventory-material-plan-netted-v1.json
[manufacturing]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/manufacturing-v1.yaml
[procurement]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/procurement-v1.yaml
[procurement-v2]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/procurement-v2.yaml
[terms]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/services/procurement/src/terms.rs
[master-data-api]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/openapi/master-data-v1.yaml
[master-data]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/README.md#L43
[preview]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/schemas/supplier-price-preview-v1.json
[date]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/contracts/examples/business-date-v1.json
[lock]: https://github.com/erp4us-org/erp4us/blob/394d7d82898e2ec4ad2cb9dd2f479d949483e492/Cargo.lock
[alpha]: https://github.com/erp4us-org/erp4us-platform/commit/b6f3fb105adebafae7d930210e852eebae4d624b
