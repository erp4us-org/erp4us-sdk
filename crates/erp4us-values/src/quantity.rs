use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Decimal, ValueError};

/// Unit code such as `EA`, `KG` or `H`: an uppercase letter followed by up to 15 of
/// `A-Z`, `0-9`, `_` or `-`. Its meaning and allowed scale come from the owning service.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct UnitCode(String);

impl UnitCode {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for UnitCode {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut bytes = text.bytes();
        let valid = text.len() <= 16
            && bytes.next().is_some_and(|b| b.is_ascii_uppercase())
            && bytes
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(ValueError::Syntax("unit"))
        }
    }
}

impl fmt::Display for UnitCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for UnitCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for UnitCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// An exact amount of something in a unit: `{"value": "2.5", "unit": "KG"}`.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quantity {
    pub value: Decimal,
    pub unit: UnitCode,
}

impl Quantity {
    pub fn new(value: Decimal, unit: UnitCode) -> Self {
        Self { value, unit }
    }

    /// Parses `value` and `unit` text, e.g. `Quantity::parse("3", "EA")`.
    pub fn parse(value: &str, unit: &str) -> Result<Self, ValueError> {
        Ok(Self::new(value.parse()?, unit.parse()?))
    }

    /// Orders, receipts and price bases need a positive quantity.
    pub fn require_positive(&self) -> Result<&Self, ValueError> {
        if self.value.is_positive() {
            Ok(self)
        } else {
            Err(ValueError::NonPositive)
        }
    }

    /// Adds a quantity in the same unit.
    pub fn checked_add(&self, other: &Self) -> Result<Self, ValueError> {
        if self.unit != other.unit {
            return Err(ValueError::IncompatibleUnit {
                quantity: other.unit.to_string(),
                price: self.unit.to_string(),
            });
        }
        Ok(Self::new(
            self.value.checked_add(&other.value)?,
            self.unit.clone(),
        ))
    }
}

impl fmt::Display for Quantity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.value, self.unit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_codes() {
        for ok in ["EA", "KG", "M3", "SYN_FINE", "A-1", "ABCDEFGHIJKLMNOP"] {
            assert!(ok.parse::<UnitCode>().is_ok(), "{ok}");
        }
        for bad in ["", "ea", "1EA", "E A", "ABCDEFGHIJKLMNOPQ", "KG\n"] {
            assert!(bad.parse::<UnitCode>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn json_shape() {
        let q: Quantity = serde_json::from_str(r#"{"value":"2.5","unit":"KG"}"#).unwrap();
        assert_eq!(q.to_string(), "2.5 KG");
        assert_eq!(
            serde_json::to_string(&q).unwrap(),
            r#"{"value":"2.5","unit":"KG"}"#
        );
        assert!(serde_json::from_str::<Quantity>(r#"{"value":"1","unit":"EA","x":1}"#).is_err());
    }

    #[test]
    fn addition_requires_same_unit() {
        let a = Quantity::parse("1", "EA").unwrap();
        assert_eq!(a.checked_add(&a).unwrap().to_string(), "2 EA");
        assert!(a.checked_add(&Quantity::parse("1", "KG").unwrap()).is_err());
    }
}
