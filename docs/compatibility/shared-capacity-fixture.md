# Synthetic shared-capacity explanation interchange

For [SDK #93](https://github.com/erp4us-org/erp4us-sdk/issues/93) and the
[shared-capacity requirement](https://github.com/erp4us-org/erp4us/issues/127),
the SDK checks the [Backend #332 evaluator and scenarios at `e01778a1`](https://github.com/erp4us-org/erp4us/tree/e01778a103747bcaffecb071f732da994fb0a990/tests/contracts/capacity)
and the [UI #108 exporter and JSON at `39b60747`](https://github.com/erp4us-org/erp4us-ui/tree/39b607472301c2fac8b882ea18ece41b9dae0f92/tests/fixtures).
These are evidence pins; the SDK adds no Cargo dependencies and uses its
unchanged lockfile.

Run with the SDK's pinned Rust toolchain, Python 3.13 and Git 2.45 or newer.
The two local public Git repositories must contain the full commits shown above.
Their worktrees need not be checked out. The runner reads the exact Git blobs
offline, verifies four SHA-256 digests, runs the owner's tests and re-runs the
pinned UI exporter from temporary copies. Its bytes must match the pinned UI
fixture before either independent reader runs. Standard SDK CI runs the same
check.

```sh
python3 -B tests/contracts/capacity_interchange.py \
  --backend-root /path/to/public/backend --ui-root /path/to/public/ui
```

Both readers have their own expected values. They check the synthetic tenant
and organization, fixture version, Backend revision, demand and finding
revisions, and the `2030-01-15T09:00:00Z` evidence cutoff. In the half-open UTC
windows on that date:

| Fixture window | Expected evidence |
|---|---|
| Build Y, 11:00–13:00 | Build X's 10:00–12:00 assignment blocks both the bench A and technician T1 exclusive-capacity requirements. |
| Same request with bench B | Bench B downtime and T1's unchanged commitment still block the request. |
| Build Y, 13:00–15:00 | The evaluator reports the same-duration bench B/T1 window as an unbooked suggestion. |
| 13:00–15:00 with qualification absent | The qualification is `unknown`, with a null source and no assignment. The pinned exporter also checks that the evaluator withholds the suggestion when that evidence is absent. |
| Service project Y | Project X blocks T1 at 10:00–12:00; 12:00–14:00 is an unbooked suggestion, with no bench or material requirements. |

Both readers reject the same mutations, including duplicate requirements even
when the row count is unchanged, shifted provenance, foreign tenant or
organization, a non-overlapping blocker, and a fabricated booking. They verify
the reported observations without recomputing feasibility. Scope equality here
is a fixture check. The pinned UI's
[browser suite](https://github.com/erp4us-org/erp4us-ui/blob/39b607472301c2fac8b882ea18ece41b9dae0f92/tests/capacity.spec.ts)
separately covers presentation and session behavior.

## Minimum owner contract before portable interchange

The UI JSON is test data. No owner publishes a stable capacity response schema
at these pins. The strict field and array comparisons are specific to this
fixture; they impose no compatibility policy on future owner APIs. In
particular, the projected `as_of` and row revisions do not establish freshness
or completeness independently of the synthetic evaluator's inputs.

Before a workspace, SDK or other channel can consume this as a portable
contract, the owners must agree on and publish:

- An explicitly versioned authorized read, bounded input/output and supported
  versions; a verified actor and exact tenant/organization; denial behavior
  and redaction rules for otherwise hidden resources, qualifications and jobs.
- Stable scoped demand, resource, assignment and source identities, with
  revisions and provenance. Define simultaneous resource requirements,
  uniqueness of each resource/requirement row, and required versus nullable
  fields, including person-only demand.
- Half-open intervals with UTC instants and declared site time-zone rules,
  exact cutoff semantics, per-source observation time and coverage, and owner
  rules for freshness, completeness, conflicts and reproducible snapshots.
- A typed outcome and reason vocabulary, including unknown, stale,
  incomplete, conflicting and denied evidence, and which details can be
  absent. Distinguish a verified candidate from a commitment and define how
  consumers handle unsupported versions and unknown values.

The [Backend owner notes](https://github.com/erp4us-org/erp4us/blob/e01778a103747bcaffecb071f732da994fb0a990/docs/development/synthetic-capacity-explanation.md#owner-evidence-still-needed)
track the underlying demand, calendar, qualification and committed-load gaps.
The fixture establishes no live availability, build readiness or booking.
