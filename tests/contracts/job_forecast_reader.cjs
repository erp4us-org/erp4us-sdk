// Independent reader for the synthetic test interchange, not a costing client API.
"use strict";

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");

const fixture = JSON.parse(readFileSync(0, "utf8"));
assert.deepEqual(Object.keys(fixture).sort(), ["backend_revision", "cases", "fixture_version"]);
assert.equal(fixture.fixture_version, 1);
assert.equal(fixture.backend_revision, "524a71aa42713a8da6215b724e6d31964a2a14ba");
assert.deepEqual(Object.keys(fixture.cases).sort(), [
  "alternative", "incomplete", "initial", "recognized",
]);
const { initial, recognized, alternative, incomplete } = fixture.cases;
for (const view of Object.values(fixture.cases)) {
  assert.deepEqual(view.scope, {
    tenant: "synthetic-novamotion", organization: "factory", job: "build-01",
  });
  assert.equal(view.currency, "EUR");
}

const first = "2026-11-15T00:00:00+00:00";
const second = "2026-11-20T00:00:00+00:00";
const later = "2026-11-21T00:00:00+00:00";
assert.deepEqual(initial.cutoff, { as_of: first, known_at: first });
assert.deepEqual(recognized.cutoff, { as_of: second, known_at: later });
assert.deepEqual(alternative.cutoff, recognized.cutoff);
assert.deepEqual(incomplete.cutoff, recognized.cutoff);

for (const view of [initial, recognized, alternative]) {
  assert.deepEqual(Object.keys(view).sort(), ["amounts", "currency", "cutoff", "scope", "sources", "status"]);
  assert.equal(view.status, "complete");
  const { amounts } = view;
  assert.deepEqual(Object.keys(amounts).sort(), [
    "actual_cents", "baseline_cents", "eac_cents", "open_committed_cents", "other_estimate_cents",
  ]);
  for (const cents of Object.values(amounts)) {
    assert.ok(Number.isSafeInteger(cents) && cents >= 0);
  }
  const { actual_cents, baseline_cents, eac_cents, open_committed_cents, other_estimate_cents } = amounts;
  assert.equal(baseline_cents, 10_000_000);
  assert.equal(eac_cents, actual_cents + open_committed_cents + other_estimate_cents);
}

assert.deepEqual(initial.amounts, {
  baseline_cents: 10_000_000, actual_cents: 5_000_000, open_committed_cents: 3_500_000,
  other_estimate_cents: 2_500_000, eac_cents: 11_000_000,
});
assert.deepEqual(recognized.amounts, {
  ...initial.amounts, actual_cents: 6_000_000, open_committed_cents: 2_500_000,
});
assert.deepEqual(alternative.amounts, {
  ...recognized.amounts, other_estimate_cents: 1_700_000, eac_cents: 10_200_000,
});

const revision = (source, number, through, recordedAt = through) => ({
  source: `synthetic:${source}`, revision: number, through, recorded_at: recordedAt,
});
assert.deepEqual(initial.sources.baseline, [
  revision("job/approved-baseline", 1, "2026-11-01T00:00:00+00:00"),
]);
const mutableSources = {
  comparable_plan: "job/comparable-plan",
  actuals: "recognized/costs",
  commitments: "purchasing/commitments",
  other_estimate: "job/remaining-estimate",
};
assert.deepEqual(Object.keys(initial.sources).sort(), ["baseline", ...Object.keys(mutableSources)].sort());
assert.deepEqual(Object.keys(recognized.sources).sort(), Object.keys(initial.sources).sort());
assert.deepEqual(recognized.sources.baseline, initial.sources.baseline);
for (const [role, source] of Object.entries(mutableSources)) {
  assert.deepEqual(initial.sources[role], [revision(source, 1, first)]);
  assert.deepEqual(recognized.sources[role], [...initial.sources[role], revision(source, 2, second)]);
}
assert.deepEqual(alternative.sources, {
  ...recognized.sources,
  other_estimate: [...recognized.sources.other_estimate, revision(mutableSources.other_estimate, 3, second, later)],
});

// Explicitly no amounts or source history in the unknown view, even as zero or null.
assert.deepEqual(incomplete, {
  status: "unknown", scope: recognized.scope, cutoff: recognized.cutoff,
  currency: recognized.currency, missing: "other_estimate",
});
console.log("Synthetic job forecast v1: verified four views in the independent JavaScript reader");
