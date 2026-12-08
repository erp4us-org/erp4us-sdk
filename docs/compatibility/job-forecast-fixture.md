# Synthetic job forecast: fixture compatibility handoff

[Backend #330](https://github.com/erp4us-org/erp4us/pull/330) merged the
[synthetic proof](https://github.com/erp4us-org/erp4us/blob/524a71aa42713a8da6215b724e6d31964a2a14ba/docs/development/synthetic-job-cost-forecast.md)
for [erp4us#329](https://github.com/erp4us-org/erp4us/issues/329) and
[erp4us#129](https://github.com/erp4us-org/erp4us/issues/129). The proof
provides in-memory Python types and tests; that revision has no shared
serialized forecast shape. The existing SDK supplier-price preview already
tests verbatim decimal strings. The missing evidence here is interchange
of prevalued **integer cents** and explicit unknown forecast results.

From the SDK root, with Python 3.13, Node.js and a local Backend Git
repository containing merge `524a71aa42713a8da6215b724e6d31964a2a14ba`:

```bash
set -o pipefail
python -B tests/contracts/job_forecast_fixture.py --owner-root /path/to/public/backend \
  | node tests/contracts/job_forecast_reader.cjs
```

The exporter verifies SHA-256 of both Git blobs, runs the pinned Backend
forecast against its original build setup and projects the aggregate
results. The alternate uses the same revision and EUR 17,000 uncommitted
estimate as the Backend test. The reader decodes the JSON using Node's
standard library and checks the published numbers and evidence, without
selecting revisions, applying recognition rules, or importing Backend code.

| Synthetic build (EUR) | Initial | Recognized | Alternate |
|---|---:|---:|---:|
| Approved baseline | 100,000 | 100,000 | 100,000 |
| Recognized actuals | 50,000 | 60,000 | 60,000 |
| Open committed | 35,000 | 25,000 | 25,000 |
| Other estimate | 25,000 | 25,000 | 17,000 |
| Estimate at completion | 110,000 | 110,000 | 102,000 |

Removing the other estimate causes the Backend to reject the calculation.
Only that specific missing-evidence result is projected as `unknown`.

## Minimal test-only schema proposal

| Member | Required representation in fixture version 1 |
|---|---|
| `fixture_version`, `backend_revision` | Integer `1` and the full pinned Git SHA. The fixture version is independent of runtime, transport and Backend revisions. |
| `cases` | Object with four named views: `initial`, `recognized`, `alternative`, `incomplete`. |
| All views | `scope` has synthetic `tenant`, `organization`, and `job` strings; `currency` is `"EUR"`. `cutoff` has UTC ISO 8601 `as_of` (inclusive business cutoff) and `known_at` (knowledge cutoff). |
| `status: "complete"` | `amounts` contains `baseline_cents`, `actual_cents`, `open_committed_cents`, `other_estimate_cents` and `eac_cents`, each a nonnegative JSON integer within the safe integer range (up to 2^53 − 1). `sources` holds ordered revision lists for `baseline`, `comparable_plan`, `actuals`, `commitments` and `other_estimate`. Each entry has a synthetic `source`, a positive `revision`, and the UTC `through` (coverage) and `recorded_at` timestamps. |
| `status: "unknown"` | `missing` names the missing role (`other_estimate` in v1). `amounts` and `sources` are absent. An unknown forecast cannot be interpreted as zero. |

The interchange omits source line values, prices and rates. It is for the
four trusted synthetic views only; the reader refuses other fixture
versions. Keep the historical pin and expectations when evaluating a later
Backend revision.

For a portable owner contract, take this evidence to erp4us#129. Owners
must agree who supplies the approved baseline, comparable progress and
remaining work; which facts recognize cost versus commit spend; and how
valuation, corrections and cutoff coverage are proven. The owner must
publish the supported versions, amount representation and incomplete/stale
outcomes, and enforce tenant, organization and job authorization separately
for totals and source detail. Once published, consumers can compare the
same four outcomes against owner-produced serialized fixtures. No endpoint,
grant or runtime integration is implied by the test. Rollback is a source
revert of this evidence and its existing contract-lane step.
