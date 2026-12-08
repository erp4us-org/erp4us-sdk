// Independent JSON reader for the example values. Keep the unscaled integer
// and decimal places separate so large coefficients never pass through Number.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");

const fixtures = JSON.parse(readFileSync(join(
  __dirname, "../../contracts/examples/wp1-business-values/examples.json",
), "utf8"));

function roundTripDecimal(text) {
  assert.equal(typeof text, "string");
  const [whole, fraction = ""] = text.split(".");
  const coefficient = BigInt(whole + fraction);
  const magnitude = coefficient < 0n ? -coefficient : coefficient;
  const digits = magnitude.toString().padStart(fraction.length + 1, "0");
  const sign = coefficient < 0n ? "-" : "";
  if (fraction.length === 0) return sign + digits;
  return `${sign}${digits.slice(0, -fraction.length)}.${digits.slice(-fraction.length)}`;
}

for (const { name, type, value } of fixtures.values) {
  const restored = { ...value };
  if (type === "Quantity") restored.value = roundTripDecimal(value.value);
  if (type === "Money" || type === "UnitPrice") restored.amount = roundTripDecimal(value.amount);
  if (type === "UnitPrice") restored.per = { ...value.per, value: roundTripDecimal(value.per.value) };
  assert.equal(JSON.stringify(restored), JSON.stringify(value), name);
}
console.log("Independent Node reader preserved WP1 example values and decimal text");
