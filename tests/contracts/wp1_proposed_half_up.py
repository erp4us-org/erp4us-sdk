"""Check synthetic examples for the proposed policy, without an owner runtime."""

import json
from fractions import Fraction

from wp1_business_values import FIXTURES, decimal_text, scale


def half_up_text(exact, digits):
    scaled = abs(exact) * 10**digits
    coefficient, remainder = divmod(scaled.numerator, scaled.denominator)
    if 2 * remainder >= scaled.denominator:
        coefficient += 1
    return decimal_text(-coefficient if exact < 0 else coefficient, digits)


def check_proposed_half_up(validator):
    fixtures = json.loads((FIXTURES / "proposed-half-up.json").read_text())
    historical = json.loads((FIXTURES / "examples.json").read_text())
    validators = {
        kind: validator(f"business-values-v1.json#/$defs/{kind}")
        for kind in ("Decimal", "Quantity", "UnitPrice", "Money")
    }
    minor_digits = historical["context"]["operationalCurrencyMinorDigits"]

    def check_money(value):
        validators["Money"].validate(value)
        assert scale(value["amount"]) == minor_digits[value["currency"]], value

    assert fixtures["status"] == "non-normative"
    policy = fixtures["proposedQuotePolicy"]
    assert policy == {
        "policy": "supplier-quote-net-line", "revision": 2, "mode": "half-up", "scale": 2,
    }

    def check_quote_net(exact, posted, currency):
        check_money(posted)
        assert posted["currency"] == currency
        assert policy["scale"] == minor_digits[currency]
        assert posted["amount"] == half_up_text(exact, policy["scale"]), posted

    proposed_midpoints = {}
    for midpoint in fixtures["midpoints"]:
        validators["Decimal"].validate(midpoint["exact"])
        exact = Fraction(midpoint["exact"])
        check_quote_net(exact, midpoint["posted"], "EUR")
        proposed_midpoints[exact] = midpoint["posted"]
    assert proposed_midpoints.keys() == {
        Fraction("1.005"), Fraction("-1.005"), Fraction("0.025"), Fraction("-0.025"),
    }

    # check_values already verifies the historical snapshots under half-even.
    # The same signed 0.025 inputs distinguish the two policies.
    replayed_midpoints = {
        Fraction(case["exactRatio"]): case["posted"]
        for case in historical["pricing"]
        if case["name"] in ("signed credit at a midpoint", "charge at a midpoint")
    }
    assert replayed_midpoints == {
        Fraction("0.025"): {"amount": "0.02", "currency": "EUR"},
        Fraction("-0.025"): {"amount": "-0.02", "currency": "EUR"},
    }
    for exact, posted in replayed_midpoints.items():
        assert posted != proposed_midpoints[exact], exact

    pack_quote = fixtures["packQuote"]
    assert pack_quote["packSource"] == "examples.json#fixedPack"
    # The historical check derives this quantity from the issued 12 EA rule.
    frozen_stock = historical["fixedPack"]["expectedHistoricalStock"]
    nonterminating = fixtures["nonterminatingQuote"]
    for quote, quantity in ((pack_quote, frozen_stock), (nonterminating, nonterminating["quantity"])):
        validators["Quantity"].validate(quantity)
        price = quote["price"]
        validators["UnitPrice"].validate(price)
        assert quantity["unit"] == price["per"]["unit"], quote
        rate = Fraction(price["amount"]) / Fraction(price["per"]["value"])
        exact = Fraction(quantity["value"]) * rate
        assert str(exact) == quote["exactRatio"], quote
        check_quote_net(exact, quote["posted"], price["currency"])

    for case in fixtures["unitIncrementCases"]:
        validators["Quantity"].validate(case["quantity"])
        validators["Decimal"].validate(case["increment"])
        increment = Fraction(case["increment"])
        assert increment > 0, case
        steps = Fraction(case["quantity"]["value"]) / increment
        assert (steps.denominator == 1) == case["accepted"], case

    def matches_document_currency(line_nets, currency):
        for net in line_nets:
            check_money(net)
        return all(net["currency"] == currency for net in line_nets)

    for case in fixtures["documentCurrencyCases"]:
        matches = matches_document_currency(case["lineNets"], case["documentCurrency"])
        assert matches == case["accepted"], case

    # One future invoice category/rate group; independent of the quote policy.
    vat = fixtures["futureInvoiceVat"]
    assert vat["category"] == "S"
    assert matches_document_currency(vat["lineNets"], "EUR")
    for key in ("taxableBase", "categoryVat", "incorrectSumOfRoundedLineVat"):
        check_money(vat[key])
        assert vat[key]["currency"] == "EUR", vat
    line_amounts = [Fraction(net["amount"]) for net in vat["lineNets"]]
    base = sum(line_amounts)
    assert base == Fraction(vat["taxableBase"]["amount"]), vat
    validators["Decimal"].validate(vat["ratePercent"])
    rate = Fraction(vat["ratePercent"]) / 100
    digits = minor_digits["EUR"]
    assert str(base * rate) == vat["exactTaxRatio"], vat
    assert half_up_text(base * rate, digits) == vat["categoryVat"]["amount"], vat
    line_vat = sum(Fraction(half_up_text(net * rate, digits)) for net in line_amounts)
    assert line_vat == Fraction(vat["incorrectSumOfRoundedLineVat"]["amount"]), vat
    assert vat["categoryVat"] != vat["incorrectSumOfRoundedLineVat"], vat
    print("WP1 proposed half-up: exact quotes, historical comparison, and future invoice example passed")
