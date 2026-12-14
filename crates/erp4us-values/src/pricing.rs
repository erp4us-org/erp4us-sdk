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

/// How the exact line value is rounded to the currency scale. Rounding happens once per line.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Rounding {
    /// Midpoints go to the even neighbour (ADR 0009 default).
    #[default]
    HalfEven,
    /// Midpoints go away from zero.
    HalfUp,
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
