"""Offline conformance evidence for v1 values with synthetic owner context."""

import json
from datetime import date, datetime
from fractions import Fraction
from pathlib import Path
from zoneinfo import ZoneInfo, ZoneInfoNotFoundError

from jsonschema import ValidationError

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


def check_values(validator):
    fixtures = json.loads((FIXTURES / "examples.json").read_text())
    validators = {
        name: validator(f"business-values-v1.json#/$defs/{name}")
        for name in ("Quantity", "Money", "UnitPrice", "BusinessDate")
    }
    unit_scales = fixtures["context"]["unitMaxScale"]
    operational_currencies = fixtures["context"]["operationalCurrencyMinorDigits"]
    conformance_currencies = fixtures["context"]["conformanceCurrencyMinorDigits"]

    def round_trip(
        kind, value, *, conformance_only=False, require_positive=False, document_currency=None
    ):
        validators[kind].validate(value)
        if kind == "Quantity":
            unit = value["unit"]
            if unit not in unit_scales:
                raise ValueError("unknown-unit")
            if scale(value["value"]) > unit_scales[unit]:
                raise ValueError("unit-scale")
            if require_positive and Fraction(value["value"]) <= 0:
                raise ValueError("nonpositive-quantity")
            return {**value, "value": exact_round_trip(value["value"])}
        if kind == "BusinessDate":
            try:
                zone = ZoneInfo(value["timeZone"])
            except ZoneInfoNotFoundError as error:
                raise ValueError("unknown-zone") from error
            return {"date": date.fromisoformat(value["date"]).isoformat(), "timeZone": zone.key}
        currency = value["currency"]
        minor_digits = conformance_currencies if conformance_only else operational_currencies
        if currency not in minor_digits:
            raise ValueError("unsupported-currency")
        if document_currency is not None and currency != document_currency:
            raise ValueError("mixed-currency")
        restored = {**value, "amount": exact_round_trip(value["amount"])}
        if kind == "UnitPrice":
            restored["per"] = round_trip("Quantity", value["per"])
        elif scale(value["amount"]) != minor_digits[currency]:
            raise ValueError("currency-scale")
        return restored

    def check_round_trip(kind, value, **context):
        # Compare stable JSON after typed decode/re-encode, not file whitespace or member order.
        original = json.dumps(value, sort_keys=True, separators=(",", ":"))
        restored = round_trip(kind, json.loads(original), **context)
        assert json.dumps(restored, sort_keys=True, separators=(",", ":")) == original, value

    for example in fixtures["values"]:
        check_round_trip(
            example["type"], example["value"],
            conformance_only=example.get("conformanceOnly", False),
            document_currency=example.get("documentCurrency"),
        )
    for example in fixtures["rejections"]:
        try:
            round_trip(
                example["type"], example["value"],
                conformance_only=example.get("conformanceOnly", False),
                require_positive=example.get("requirePositive", False),
                document_currency=example.get("documentCurrency"),
            )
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
            round_trip("Quantity", quantity, require_positive=True)
        ratio = Fraction(rule["to"]["value"]) / Fraction(rule["from"]["value"])
        stock = Fraction(purchased["value"]) * ratio
        unit = rule["to"]["unit"]
        if (stock * 10**unit_scales[unit]).denominator != 1:
            raise ValueError("nonrepresentable-stock")
        return stock, unit

    pack = fixtures["fixedPack"]
    assert pack["issuedRule"]["id"] == pack["currentRule"]["id"]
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
    thirds_rule = {
        **pack["issuedRule"],
        "from": {"value": "3", "unit": "CASE"},
        "to": {"value": "1", "unit": "EA"},
    }
    for article, rule, expected_error in (
        (pack["article"], None, "missing-compatible-pack-rule"),
        ("SYN-OTHER-ARTICLE", pack["issuedRule"], "missing-compatible-pack-rule"),
        (pack["article"], thirds_rule, "nonrepresentable-stock"),
    ):
        try:
            fixed_stock(article, pack["purchased"], rule)
        except ValueError as error:
            assert str(error) == expected_error, error
        else:
            raise AssertionError(f"Fixed pack unexpectedly accepted {rule}")

    receipts = fixtures["measuredReceipts"]
    for receipt in receipts:
        for key in ("ordered", "observed", "acceptedStock"):
            check_round_trip("Quantity", receipt[key])
            assert Fraction(receipt[key]["value"]) > 0, receipt
        assert receipt["ordered"]["unit"] == receipt["observed"]["unit"] == "KG", receipt
        assert receipt["ordered"] != receipt["observed"], receipt
        assert receipt["acceptedStock"]["unit"] == "M3", receipt
        observation = receipt["observation"]
        assert observation["source"] and observation["methodRevision"], receipt
        assert datetime.fromisoformat(observation["at"]).tzinfo is not None, receipt
        assert Fraction(observation["rawMassKg"]) == Fraction(receipt["observed"]["value"]), receipt
        assert scale(observation["rawMassKg"]) > scale(receipt["observed"]["value"]), receipt
    first, second = receipts
    assert first["lot"] != second["lot"]
    assert first["observed"] == second["observed"]
    assert first["acceptedStock"] != second["acceptedStock"]
    assert sum(Fraction("0.1") for _ in range(3)) == Fraction("0.3")

    def half_even_posted_amount(exact, currency, digits):
        coefficient = round(exact * 10**digits)  # Fraction uses exact half-even.
        amount = decimal_text(coefficient, digits)
        if len(amount.lstrip("-").partition(".")[0]) > 18:
            raise ValueError("posted-overflow")
        return {"amount": amount, "currency": currency}

    for example in fixtures["pricing"]:
        conformance_only = example.get("conformanceOnly", False)
        minor_digits = conformance_currencies if conformance_only else operational_currencies
        quantity = example["quantity"]
        check_round_trip("Quantity", quantity)
        for price in example["prices"]:
            check_round_trip("UnitPrice", price, conformance_only=conformance_only)
            currency = price["currency"]
            digits = minor_digits[currency]
            try:
                if quantity["unit"] != price["per"]["unit"]:
                    raise ValueError("incompatible-price-unit")
                rate = Fraction(price["amount"]) / Fraction(price["per"]["value"])
                exact = Fraction(quantity["value"]) * rate
                posted = half_even_posted_amount(exact, currency, digits)
            except ValueError as error:
                assert str(error) == example.get("error"), (example, error)
                continue
            assert "error" not in example, example
            assert str(exact) == example["exactRatio"], example
            assert posted == example["posted"], example
            check_round_trip("Money", posted, conformance_only=conformance_only)
            if "twoLines" in example:
                sum_posted = 2 * Fraction(posted["amount"]) * 10**digits
                assert sum_posted.denominator == 1, example
                outcomes = {
                    "roundEachThenSum": {
                        "amount": decimal_text(sum_posted.numerator, digits),
                        "currency": currency,
                    },
                    "sumExactThenRound": half_even_posted_amount(2 * exact, currency, digits),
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
    print("Business values v1: exact round trips and contextual examples passed")
