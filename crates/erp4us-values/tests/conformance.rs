//! Runs the ADR 0009 review fixtures in contracts/examples/wp1-business-values.

use erp4us_values::{
    Currency, Money, Quantity, Rounding, UnitCode, UnitPrice, ValueContext, ValueError, line_net,
    line_ratio,
};
use serde_json::Value;

const EXAMPLES: &str =
    include_str!("../../../contracts/examples/wp1-business-values/examples.json");
const HALF_UP: &str =
    include_str!("../../../contracts/examples/wp1-business-values/proposed-half-up.json");

fn fixtures() -> Value {
    serde_json::from_str(EXAMPLES).expect("examples.json")
}

fn context(fixtures: &Value, conformance: bool) -> ValueContext {
    let mut context = ValueContext::new();
    let ctx = &fixtures["context"];
    for (unit, scale) in ctx["unitMaxScale"].as_object().expect("units") {
        let scale = u8::try_from(scale.as_u64().expect("scale")).expect("small scale");
        context = context.with_unit(unit.parse::<UnitCode>().expect("unit"), scale);
    }
    let mut currencies = vec!["operationalCurrencyMinorDigits"];
    if conformance {
        currencies.push("conformanceCurrencyMinorDigits");
    }
    for key in currencies {
        for (code, digits) in ctx[key].as_object().expect("currencies") {
            let currency: Currency = code.parse().expect("currency");
            assert_eq!(
                u64::from(currency.minor_digits().expect("known")),
                digits.as_u64().unwrap()
            );
            context = context.with_currency(currency).expect("enabled");
        }
    }
    context
}

/// Parses and checks one fixture value, returning the error code the fixtures use.
fn check(case: &Value, context: &ValueContext) -> Result<(), &'static str> {
    let value = case["value"].clone();
    let code = |error: ValueError| match error {
        ValueError::Syntax(_) | ValueError::Overflow => "schema",
        ValueError::UnknownUnit(_) => "unknown-unit",
        ValueError::UnitScale { .. } => "unit-scale",
        ValueError::NonPositive => "nonpositive-quantity",
        ValueError::UnsupportedCurrency(_) => "unsupported-currency",
        ValueError::CurrencyScale { .. } => "currency-scale",
        ValueError::MixedCurrency { .. } => "mixed-currency",
        ValueError::IncompatibleUnit { .. } => "incompatible-price-unit",
    };
    // Deserialization failures are reported through serde; recover the typed error by
    // re-parsing the text where the fixture shape allows it.
    match case["type"].as_str().expect("type") {
        "Quantity" => {
            let quantity: Quantity = serde_json::from_value(value).map_err(|_| "schema")?;
            context.check_quantity(&quantity).map_err(code)?;
            if case["requirePositive"].as_bool() == Some(true) {
                quantity.require_positive().map_err(code)?;
            }
        }
        "Money" => {
            let (Some(amount), Some(currency)) =
                (value["amount"].as_str(), value["currency"].as_str())
            else {
                return Err("schema");
            };
            let money = Money::parse(amount, currency).map_err(code)?;
            context.check_money(&money).map_err(code)?;
            if let Some(document) = case["documentCurrency"].as_str() {
                let document: Currency = document.parse().map_err(code)?;
                Money::zero(document)
                    .map_err(code)?
                    .checked_add(&money)
                    .map_err(code)?;
            }
        }
        "UnitPrice" => {
            let price: UnitPrice = serde_json::from_value(value).map_err(|_| "schema")?;
            context.check_price(&price).map_err(code)?;
        }
        other => panic!("unexpected type {other}"),
    }
    Ok(())
}

fn conformance(case: &Value) -> bool {
    case["conformanceOnly"].as_bool() == Some(true)
}

#[test]
fn accepts_valid_values() {
    let fixtures = fixtures();
    for case in fixtures["values"].as_array().unwrap() {
        if case["type"] == "BusinessDate" {
            continue;
        }
        let context = context(&fixtures, conformance(case));
        assert_eq!(check(case, &context), Ok(()), "{}", case["name"]);
    }
}

#[test]
fn values_round_trip_unchanged() {
    let fixtures = fixtures();
    for case in fixtures["values"].as_array().unwrap() {
        let value = &case["value"];
        let back = match case["type"].as_str().unwrap() {
            "Quantity" => {
                serde_json::to_value(serde_json::from_value::<Quantity>(value.clone()).unwrap())
            }
            "Money" => {
                serde_json::to_value(serde_json::from_value::<Money>(value.clone()).unwrap())
            }
            "UnitPrice" => {
                serde_json::to_value(serde_json::from_value::<UnitPrice>(value.clone()).unwrap())
            }
            _ => continue,
        }
        .unwrap();
        assert_eq!(&back, value, "{}", case["name"]);
    }
}

#[test]
fn rejects_invalid_values_with_the_expected_error() {
    let fixtures = fixtures();
    for case in fixtures["rejections"].as_array().unwrap() {
        if case["type"] == "BusinessDate" {
            continue;
        }
        let context = context(&fixtures, conformance(case));
        let expected = case["error"].as_str().unwrap();
        assert_eq!(check(case, &context), Err(expected), "{case}");
    }
}

#[test]
fn prices_lines_exactly() {
    let fixtures = fixtures();
    for case in fixtures["pricing"].as_array().unwrap() {
        let name = &case["name"];
        let quantity: Quantity = serde_json::from_value(case["quantity"].clone()).unwrap();
        for price in case["prices"].as_array().unwrap() {
            let price: UnitPrice = serde_json::from_value(price.clone()).unwrap();
            let result = line_net(&quantity, &price, Rounding::HalfEven);
            if let Some(error) = case["error"].as_str() {
                let actual = match result {
                    Err(ValueError::Overflow) => "posted-overflow",
                    Err(ValueError::IncompatibleUnit { .. }) => "incompatible-price-unit",
                    other => panic!("{name}: unexpected {other:?}"),
                };
                assert_eq!(actual, error, "{name}");
                continue;
            }
            let ratio = line_ratio(&quantity, &price).unwrap();
            assert_eq!(
                ratio.to_string(),
                case["exactRatio"].as_str().unwrap(),
                "{name}"
            );
            let posted: Money = serde_json::from_value(case["posted"].clone()).unwrap();
            assert_eq!(result.unwrap(), posted, "{name}");
        }
        if let Some(two) = case.get("twoLines") {
            let price: UnitPrice = serde_json::from_value(case["prices"][0].clone()).unwrap();
            let line = line_net(&quantity, &price, Rounding::HalfEven).unwrap();
            let total = Money::sum(line.currency(), [&line, &line]).unwrap();
            let expected: Money = serde_json::from_value(two["roundEachThenSum"].clone()).unwrap();
            assert_eq!(total, expected, "{name}");
        }
    }
}

#[test]
fn half_up_midpoints() {
    let fixture: Value = serde_json::from_str(HALF_UP).unwrap();
    for case in fixture["midpoints"].as_array().unwrap() {
        let exact = case["exact"].as_str().unwrap();
        let price = UnitPrice::new(
            exact.trim_start_matches('-').parse().unwrap(),
            Currency::EUR,
            Quantity::parse("1", "EA").unwrap(),
        )
        .unwrap();
        let sign = if exact.starts_with('-') { "-1" } else { "1" };
        let quantity = Quantity::parse(sign, "EA").unwrap();
        let posted: Money = serde_json::from_value(case["posted"].clone()).unwrap();
        assert_eq!(
            line_net(&quantity, &price, Rounding::HalfUp).unwrap(),
            posted,
            "{exact}"
        );
    }
}
