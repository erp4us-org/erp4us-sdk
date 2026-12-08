"""Offline evidence for the proposed WP1 fixtures; no owner/runtime policy."""

import json
from datetime import date, datetime
from fractions import Fraction
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

from jsonschema import Draft202012Validator, FormatChecker, ValidationError

FIXTURES = Path(__file__).resolve().parents[2] / "contracts/examples/wp1-business-values"


def scale(text):
    return len(text.partition(".")[2])


def decimal_text(coefficient, places):
    sign = "-" if coefficient < 0 else ""
    digits = str(abs(coefficient)).zfill(places + 1)
    if places == 0:
        return sign + digits
    return f"{sign}{digits[:-places]}.{digits[-places:]}"


def exact_round_trip(text):
    places = scale(text)
    scaled = Fraction(text) * 10**places
    assert scaled.denominator == 1, text
    return decimal_text(scaled.numerator, places)


def check_values():
    schema = json.loads((FIXTURES / "values.schema.json").read_text())
    fixtures = json.loads((FIXTURES / "examples.json").read_text())
    Draft202012Validator.check_schema(schema)
    base = Draft202012Validator(schema, format_checker=FormatChecker())
    validators = {
        name: base.evolve(schema={**schema, "$ref": f"#/$defs/{name}"})
        for name in ("Quantity", "Money", "UnitPrice", "BusinessDate")
    }
    unit_scales = fixtures["context"]["unitMaxScale"]
    minor_digits = fixtures["context"]["currencyMinorDigits"]

    def round_trip(kind, value):
        validators[kind].validate(value)
        if kind == "Quantity":
            unit = value["unit"]
            if unit not in unit_scales:
                raise ValueError("unknown-unit")
            if scale(value["value"]) > unit_scales[unit]:
                raise ValueError("unit-scale")
            return {**value, "value": exact_round_trip(value["value"])}
        if kind == "BusinessDate":
            try:
                zone = ZoneInfo(value["timeZone"])
            except ZoneInfoNotFoundError as error:
                raise ValueError("unknown-zone") from error
            return {"date": date.fromisoformat(value["date"]).isoformat(), "timeZone": zone.key}
        currency = value["currency"]
        if currency not in minor_digits:
            raise ValueError("unknown-currency")
        restored = {**value, "amount": exact_round_trip(value["amount"])}
        if kind == "UnitPrice":
            restored["per"] = round_trip("Quantity", value["per"])
        elif scale(value["amount"]) != minor_digits[currency]:
            raise ValueError("currency-scale")
        return restored

    def check_round_trip(kind, value):
        # Compare stable JSON after typed decode/re-encode, not file whitespace or member order.
        original = json.dumps(value, sort_keys=True, separators=(",", ":"))
        restored = round_trip(kind, json.loads(original))
        assert json.dumps(restored, sort_keys=True, separators=(",", ":")) == original, value

    for example in fixtures["values"]:
        check_round_trip(example["type"], example["value"])
    for example in fixtures["rejections"]:
        try:
            round_trip(example["type"], example["value"])
        except ValidationError:
            assert example["error"] == "schema", example
        except ValueError as error:
            assert str(error) == example["error"], (example, error)
        else:
            raise AssertionError(f"Unexpectedly accepted {example}")

    def fixed_stock(article, purchased, rule):
        if (
            rule is None
            or rule["article"] != article
            or rule["from"]["unit"] != purchased["unit"]
        ):
            raise ValueError("missing-compatible-pack-rule")
        for quantity in (purchased, rule["from"], rule["to"]):
            check_round_trip("Quantity", quantity)
            assert Fraction(quantity["value"]) > 0, quantity
        ratio = Fraction(rule["to"]["value"]) / Fraction(rule["from"]["value"])
        return Fraction(purchased["value"]) * ratio, rule["to"]["unit"]

    pack = fixtures["fixedPack"]
    assert pack["issuedRule"]["revision"] != pack["currentRule"]["revision"]
    for rule_key, expected_key in (
        ("issuedRule", "expectedHistoricalStock"),
        ("currentRule", "expectedNewStock"),
    ):
        expected = pack[expected_key]
        check_round_trip("Quantity", expected)
        assert fixed_stock(pack["article"], pack["purchased"], pack[rule_key]) == (
            Fraction(expected["value"]), expected["unit"]
        )
    for article, rule in (
        (pack["article"], None),
        ("SYN-OTHER-ARTICLE", pack["issuedRule"]),
    ):
        try:
            fixed_stock(article, pack["purchased"], rule)
        except ValueError as error:
            assert str(error) == "missing-compatible-pack-rule", error
        else:
            raise AssertionError("Fixed pack replay accepted an absent or unrelated rule")

    receipts = fixtures["measuredReceipts"]
    for receipt in receipts:
        for key in ("ordered", "observed", "acceptedStock"):
            check_round_trip("Quantity", receipt[key])
            assert Fraction(receipt[key]["value"]) > 0, receipt
        assert receipt["ordered"]["unit"] == receipt["observed"]["unit"] == "KG", receipt
        assert receipt["ordered"] != receipt["observed"], receipt
        assert receipt["acceptedStock"]["unit"] == "M3", receipt
        assert receipt["observation"]["source"], receipt
        assert datetime.fromisoformat(receipt["observation"]["at"]).tzinfo is not None, receipt
    first, second = receipts
    assert first["lot"] != second["lot"]
    assert first["observed"] == second["observed"]
    assert first["acceptedStock"] != second["acceptedStock"]
    assert sum(Fraction("0.1") for _ in range(3)) == Fraction("0.3")

    def trial_posted_amount(exact, currency):
        digits = minor_digits[currency]
        coefficient = round(exact * 10**digits)  # Fraction uses exact half-even.
        amount = decimal_text(coefficient, digits)
        if len(amount.lstrip("-").partition(".")[0]) > 18:
            raise ValueError("posted-overflow")
        return {"amount": amount, "currency": currency}

    for example in fixtures["pricing"]:
        quantity = example["quantity"]
        check_round_trip("Quantity", quantity)
        for price in example["prices"]:
            check_round_trip("UnitPrice", price)
            currency = price["currency"]
            try:
                if quantity["unit"] != price["per"]["unit"]:
                    raise ValueError("incompatible-price-unit")
                rate = Fraction(price["amount"]) / Fraction(price["per"]["value"])
                exact = Fraction(quantity["value"]) * rate
                posted = trial_posted_amount(exact, currency)
            except ValueError as error:
                assert str(error) == example.get("error"), (example, error)
                continue
            assert "error" not in example, example
            assert str(exact) == example["exactRatio"], example
            assert posted == example["posted"], example
            check_round_trip("Money", posted)
            if "twoLines" in example:
                outcomes = {
                    "roundEachThenSum": trial_posted_amount(2 * Fraction(posted["amount"]), currency),
                    "sumExactThenRound": trial_posted_amount(2 * exact, currency),
                }
                assert outcomes == example["twoLines"], example

    posting = fixtures["businessDate"]
    instant = datetime.fromisoformat(posting["recordedAt"])
    for context in ("historical", "newDefault"):
        business_date = posting[context]
        check_round_trip("BusinessDate", business_date)
        derived = instant.astimezone(ZoneInfo(business_date["timeZone"])).date()
        assert derived.isoformat() == business_date["date"], business_date
    assert posting["historical"]["date"] != posting["newDefault"]["date"]
    print("Non-normative WP1 value shapes, exact round trips and contextual examples passed")
