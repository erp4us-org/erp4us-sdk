use std::fmt;

use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use num_traits::{One, Signed, ToPrimitive, Zero};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{Currency, Decimal, Money, Quantity, ValueError};

/// Price per positive quantity basis: `{"amount": "0.45", "currency": "EUR",
/// "per": {"value": "100", "unit": "EA"}}`. The amount may have up to 6 fractional digits.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize)]
pub struct UnitPrice {
    pub amount: Decimal,
    pub currency: Currency,
    pub per: Quantity,
}

impl UnitPrice {
    pub fn new(amount: Decimal, currency: Currency, per: Quantity) -> Result<Self, ValueError> {
        if !per.value.is_positive() {
            return Err(ValueError::Syntax("price basis"));
        }
        Ok(Self {
            amount,
            currency,
            per,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    amount: Decimal,
    currency: Currency,
    per: Quantity,
}

impl<'de> Deserialize<'de> for UnitPrice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.amount, wire.currency, wire.per).map_err(serde::de::Error::custom)
    }
}

/// How an exact amount is rounded to the currency scale. Rounding happens once per amount.
///
/// Every new calculation uses [`Rounding::COMMERCIAL`]. `HalfEven` only exists to check amounts
/// that were saved before ADR 0009 settled on commercial rounding; never recalculate those.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Rounding {
    /// Midpoints go to the even neighbour. Historical: only for amounts saved under it.
    HalfEven,
    /// Midpoints go away from zero (commercial rounding, ADR 0009).
    #[default]
    HalfUp,
}

impl Rounding {
    /// The one rule for new amounts: half-up, ties away from zero (0.125 → 0.13, −0.125 → −0.13).
    pub const COMMERCIAL: Self = Self::HalfUp;
}

/// An exact, reduced fraction, displayed as `27/2000` or `300`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExactRatio {
    numerator: BigInt,
    denominator: BigInt,
}

impl fmt::Display for ExactRatio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.denominator.is_one() {
            write!(f, "{}", self.numerator)
        } else {
            write!(f, "{}/{}", self.numerator, self.denominator)
        }
    }
}

fn big(decimal: &Decimal) -> BigInt {
    BigInt::from(decimal.units())
}

fn pow10(exponent: u32) -> BigInt {
    BigInt::from(10u8).pow(exponent)
}

/// Exact `quantity × price.amount / price.per`, without rounding.
pub fn line_ratio(quantity: &Quantity, price: &UnitPrice) -> Result<ExactRatio, ValueError> {
    if quantity.unit != price.per.unit {
        return Err(ValueError::IncompatibleUnit {
            quantity: quantity.unit.to_string(),
            price: price.per.unit.to_string(),
        });
    }
    let (q, p, b) = (&quantity.value, &price.amount, &price.per.value);
    let numerator = big(q) * big(p) * pow10(u32::from(b.scale()));
    let denominator = big(b) * pow10(u32::from(q.scale()) + u32::from(p.scale()));
    let divisor = numerator.gcd(&denominator);
    if divisor.is_zero() {
        return Err(ValueError::Syntax("price basis"));
    }
    Ok(ExactRatio {
        numerator: numerator / &divisor,
        denominator: denominator / divisor,
    })
}

/// The net amount of a line: `quantity × price / basis`, rounded once to the currency's minor
/// digits. The quantity must use the unit of the price basis; convert it first otherwise.
pub fn line_net(
    quantity: &Quantity,
    price: &UnitPrice,
    rounding: Rounding,
) -> Result<Money, ValueError> {
    let ratio = line_ratio(quantity, price)?;
    let digits = price
        .currency
        .minor_digits()
        .ok_or_else(|| ValueError::UnsupportedCurrency(price.currency.to_string()))?;
    let scaled = &ratio.numerator * pow10(u32::from(digits));
    let minor = round(&scaled, &ratio.denominator, rounding);
    let minor = minor.to_i128().ok_or(ValueError::Overflow)?;
    Money::from_minor(minor, price.currency)
}

/// `amount × percent / 100`, exact and rounded once to the currency's minor digits; for a
/// document discount or a tax amount on an already posted base.
pub fn percent_of(
    amount: &Money,
    percent: &Decimal,
    rounding: Rounding,
) -> Result<Money, ValueError> {
    let scaled = BigInt::from(amount.minor_units()) * big(percent);
    let denominator = BigInt::from(100u8) * pow10(u32::from(percent.scale()));
    let minor = round(&scaled, &denominator, rounding)
        .to_i128()
        .ok_or(ValueError::Overflow)?;
    Money::from_minor(minor, amount.currency())
}

/// Divides `n / d` (d > 0) to an integer with the given midpoint rule.
fn round(n: &BigInt, d: &BigInt, rounding: Rounding) -> BigInt {
    let (quotient, remainder) = n.abs().div_rem(d);
    let twice = remainder * 2u8;
    let up = match twice.cmp(d) {
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => match rounding {
            Rounding::HalfUp => true,
            Rounding::HalfEven => quotient.is_odd(),
        },
    };
    let magnitude = if up { quotient + 1u8 } else { quotient };
    if n.sign() == Sign::Minus {
        -magnitude
    } else {
        magnitude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price(amount: &str, per: &str, unit: &str) -> UnitPrice {
        UnitPrice::new(
            amount.parse().unwrap(),
            Currency::EUR,
            Quantity::parse(per, unit).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn rounds_once_per_line() {
        let q = Quantity::parse("3", "EA").unwrap();
        let p = price("0.45", "100", "EA");
        assert_eq!(line_ratio(&q, &p).unwrap().to_string(), "27/2000");
        assert_eq!(
            line_net(&q, &p, Rounding::HalfEven).unwrap().amount(),
            "0.01"
        );
    }

    #[test]
    fn midpoints() {
        let one = Quantity::parse("1", "EA").unwrap();
        let minus = Quantity::parse("-1", "EA").unwrap();
        let p = price("1.005", "1", "EA");
        assert_eq!(
            line_net(&one, &p, Rounding::HalfEven).unwrap().amount(),
            "1.00"
        );
        assert_eq!(
            line_net(&one, &p, Rounding::HalfUp).unwrap().amount(),
            "1.01"
        );
        assert_eq!(
            line_net(&minus, &p, Rounding::HalfUp).unwrap().amount(),
            "-1.01"
        );
    }

    fn net(quantity: &str, unit: &str, price: UnitPrice) -> String {
        let quantity = Quantity::parse(quantity, unit).unwrap();
        line_net(&quantity, &price, Rounding::COMMERCIAL)
            .unwrap()
            .amount()
            .to_owned()
    }

    #[test]
    fn commercial_rounding_is_the_default_and_rounds_ties_away_from_zero() {
        assert_eq!(Rounding::default(), Rounding::COMMERCIAL);
        // 0.125 → 0.13 (a customer's calculator), not 0.12.
        assert_eq!(net("1", "EA", price("0.125", "1", "EA")), "0.13");
        assert_eq!(net("-1", "EA", price("0.125", "1", "EA")), "-0.13");
        // 3 × 0.333 = 0.999 → 1.00; 3 × (1/3 per EA) = 1 exactly, rounded once.
        assert_eq!(net("3", "EA", price("0.333", "1", "EA")), "1.00");
        assert_eq!(net("3", "EA", price("1", "3", "EA")), "1.00");
        // Decimal quantities: 0.125 KG × 0.1 / KG = 0.0125 → 0.01; 2.5 KG × 0.333 = 0.8325 → 0.83.
        assert_eq!(net("0.125", "KG", price("0.1", "1", "KG")), "0.01");
        assert_eq!(net("2.5", "KG", price("0.333", "1", "KG")), "0.83");
        // 1.5 H × 0.33 = 0.495 → 0.50 (half-even would print 0.50 too); 0.5 × 0.05 = 0.025 → 0.03.
        assert_eq!(net("1.5", "H", price("0.33", "1", "H")), "0.50");
        assert_eq!(net("0.5", "H", price("0.05", "1", "H")), "0.03");
    }

    #[test]
    fn percentages_round_once_on_the_posted_amount() {
        let pct = |amount: &str, percent: &str| {
            percent_of(
                &Money::parse(amount, "EUR").unwrap(),
                &percent.parse().unwrap(),
                Rounding::COMMERCIAL,
            )
            .unwrap()
            .amount()
            .to_owned()
        };
        // VAT-like: 0.50 × 19 % = 0.095 → 0.10; 0.06 × 19 % = 0.0114 → 0.01; 7 % of 1.50 = 0.105.
        assert_eq!(pct("0.50", "19"), "0.10");
        assert_eq!(pct("0.06", "19"), "0.01");
        assert_eq!(pct("1.50", "7"), "0.11");
        // Discount: 4.50 × 5 % = 0.225 → 0.23; 10.01 × 2.5 % = 0.25025 → 0.25; credits mirror.
        assert_eq!(pct("4.50", "5"), "0.23");
        assert_eq!(pct("10.01", "2.5"), "0.25");
        assert_eq!(pct("-4.50", "5"), "-0.23");
        assert_eq!(pct("4.50", "0"), "0.00");
        assert_eq!(
            percent_of(
                &Money::parse("4.50", "EUR").unwrap(),
                &"5".parse().unwrap(),
                Rounding::HalfEven
            )
            .unwrap()
            .amount(),
            "0.22"
        );
    }

    #[test]
    fn rejects_zero_basis_and_other_units() {
        assert!(
            UnitPrice::new(
                Decimal::ZERO,
                Currency::EUR,
                Quantity::parse("0", "EA").unwrap()
            )
            .is_err()
        );
        let q = Quantity::parse("3", "CASE").unwrap();
        assert!(matches!(
            line_net(&q, &price("1", "1", "EA"), Rounding::HalfEven),
            Err(ValueError::IncompatibleUnit { .. })
        ));
    }
}
