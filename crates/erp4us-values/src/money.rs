use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::decimal::{INTEGER_DIGITS, format_units, split};
use crate::{Currency, ValueError};

/// An amount at exactly the currency's minor-unit scale: `{"amount": "12.50", "currency": "EUR"}`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Money {
    /// Amount in minor units (cents for EUR).
    minor: i128,
    currency: Currency,
}

impl Money {
    /// Amount in minor units, e.g. `Money::from_minor(1250, Currency::EUR)` is 12.50 EUR.
    pub fn from_minor(minor: i128, currency: Currency) -> Result<Self, ValueError> {
        let digits = currency
            .minor_digits()
            .ok_or_else(|| ValueError::UnsupportedCurrency(currency.to_string()))?;
        if minor.unsigned_abs() >= 10u128.pow(INTEGER_DIGITS as u32 + u32::from(digits)) {
            return Err(ValueError::Overflow);
        }
        Ok(Self { minor, currency })
    }

    pub fn zero(currency: Currency) -> Result<Self, ValueError> {
        Self::from_minor(0, currency)
    }

    /// Parses an amount text for a currency, e.g. `Money::parse("12.50", "EUR")`.
    pub fn parse(amount: &str, currency: &str) -> Result<Self, ValueError> {
        let currency: Currency = currency.parse()?;
        let syntax = ValueError::Syntax("money");
        let (negative, whole, fraction) = split(amount).ok_or(syntax.clone())?;
        let fraction = fraction.unwrap_or("");
        if whole.len() > INTEGER_DIGITS || fraction.len() > 3 {
            return Err(syntax);
        }
        let magnitude: i128 = format!("{whole}{fraction}")
            .parse()
            .map_err(|_| syntax.clone())?;
        if negative && magnitude == 0 {
            return Err(syntax);
        }
        let digits = currency
            .minor_digits()
            .ok_or_else(|| ValueError::UnsupportedCurrency(currency.to_string()))?;
        if fraction.len() != usize::from(digits) {
            return Err(ValueError::CurrencyScale {
                currency: currency.to_string(),
                digits,
            });
        }
        Self::from_minor(if negative { -magnitude } else { magnitude }, currency)
    }

    pub fn currency(&self) -> Currency {
        self.currency
    }

    pub fn minor_units(&self) -> i128 {
        self.minor
    }

    pub fn is_zero(&self) -> bool {
        self.minor == 0
    }

    /// The amount text with exactly the currency's minor digits, e.g. `12.50`.
    pub fn amount(&self) -> String {
        format_units(self.minor, self.currency.minor_digits().unwrap_or(0))
    }

    /// Adds an amount in the same currency.
    pub fn checked_add(&self, other: &Self) -> Result<Self, ValueError> {
        if self.currency != other.currency {
            return Err(ValueError::MixedCurrency {
                expected: self.currency.to_string(),
                actual: other.currency.to_string(),
            });
        }
        let minor = self
            .minor
            .checked_add(other.minor)
            .ok_or(ValueError::Overflow)?;
        Self::from_minor(minor, self.currency)
    }

    /// Sums amounts of one document. An empty list is zero in `currency`.
    pub fn sum<'a>(
        currency: Currency,
        amounts: impl IntoIterator<Item = &'a Money>,
    ) -> Result<Self, ValueError> {
        amounts
            .into_iter()
            .try_fold(Self::zero(currency)?, |total, next| total.checked_add(next))
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.amount(), self.currency)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    amount: String,
    currency: String,
}

impl Serialize for Money {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Wire {
            amount: self.amount(),
            currency: self.currency.to_string(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Money {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = Wire::deserialize(deserializer)?;
        Self::parse(&wire.amount, &wire.currency).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_minor_digits() {
        assert_eq!(
            Money::parse("12.50", "EUR").unwrap().to_string(),
            "12.50 EUR"
        );
        assert_eq!(Money::parse("-0.02", "EUR").unwrap().minor_units(), -2);
        assert_eq!(Money::parse("123", "JPY").unwrap().amount(), "123");
        assert_eq!(Money::parse("1.234", "KWD").unwrap().amount(), "1.234");
        assert!(matches!(
            Money::parse("12.5", "EUR"),
            Err(ValueError::CurrencyScale { .. })
        ));
        assert!(matches!(
            Money::parse("-0.00", "EUR"),
            Err(ValueError::Syntax(_))
        ));
        assert!(matches!(
            Money::parse("1.00", "ZZZ"),
            Err(ValueError::UnsupportedCurrency(_))
        ));
    }

    #[test]
    fn sums_one_currency() {
        let a = Money::parse("0.01", "EUR").unwrap();
        let b = Money::parse("1.99", "EUR").unwrap();
        assert_eq!(
            Money::sum(Currency::EUR, [&a, &b]).unwrap().amount(),
            "2.00"
        );
        let usd = Money::parse("1.00", "USD").unwrap();
        assert!(matches!(
            a.checked_add(&usd),
            Err(ValueError::MixedCurrency { .. })
        ));
    }

    #[test]
    fn json_strings_only() {
        let m: Money = serde_json::from_str(r#"{"amount":"1.00","currency":"CHF"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&m).unwrap(),
            r#"{"amount":"1.00","currency":"CHF"}"#
        );
        assert!(serde_json::from_str::<Money>(r#"{"amount":1.25,"currency":"EUR"}"#).is_err());
    }
}
