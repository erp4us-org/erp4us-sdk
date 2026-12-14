use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ValueError;

pub(crate) const INTEGER_DIGITS: usize = 18;
pub(crate) const FRACTION_DIGITS: u8 = 6;

/// Canonical exact decimal: `0`, `12`, `-0.125`. No exponent, sign `+`, leading zeros,
/// trailing fractional zeros or negative zero. At most 18 integer and 6 fractional digits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Decimal {
    /// Value × 10^scale. Fits easily: |units| < 10^24.
    units: i128,
    scale: u8,
}

impl Decimal {
    pub const ZERO: Self = Self { units: 0, scale: 0 };

    /// Builds `units × 10^-scale` and normalizes it to canonical form.
    pub fn new(units: i128, scale: u8) -> Result<Self, ValueError> {
        let (mut units, mut scale) = (units, scale);
        while scale > 0 && units % 10 == 0 {
            units /= 10;
            scale -= 1;
        }
        let value = Self { units, scale };
        if scale > FRACTION_DIGITS || value.integer_digits() > INTEGER_DIGITS {
            return Err(ValueError::Overflow);
        }
        Ok(value)
    }

    pub fn units(&self) -> i128 {
        self.units
    }

    /// Number of fractional digits in canonical form.
    pub fn scale(&self) -> u8 {
        self.scale
    }

    pub fn is_zero(&self) -> bool {
        self.units == 0
    }

    pub fn is_positive(&self) -> bool {
        self.units > 0
    }

    pub fn is_negative(&self) -> bool {
        self.units < 0
    }

    fn integer_digits(&self) -> usize {
        let whole = self.units.unsigned_abs() / 10u128.pow(u32::from(self.scale));
        whole.to_string().len()
    }

    pub fn checked_add(&self, other: &Self) -> Result<Self, ValueError> {
        let scale = self.scale.max(other.scale);
        let a = self.units * 10i128.pow(u32::from(scale - self.scale));
        let b = other.units * 10i128.pow(u32::from(scale - other.scale));
        Self::new(a + b, scale)
    }

    pub fn checked_sub(&self, other: &Self) -> Result<Self, ValueError> {
        self.checked_add(&other.negate())
    }

    pub fn negate(&self) -> Self {
        Self {
            units: -self.units,
            scale: self.scale,
        }
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let scale = self.scale.max(other.scale);
        let a = self.units * 10i128.pow(u32::from(scale - self.scale));
        let b = other.units * 10i128.pow(u32::from(scale - other.scale));
        a.cmp(&b)
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Splits `[-]digits[.digits]` into its parts. Only ASCII digits are accepted.
pub(crate) fn split(text: &str) -> Option<(bool, &str, Option<&str>)> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (rest, None),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || fraction.is_some_and(|f| !digits(f)) {
        return None;
    }
    if whole.len() > 1 && whole.starts_with('0') {
        return None;
    }
    Some((negative, whole, fraction))
}

impl FromStr for Decimal {
    type Err = ValueError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let syntax = ValueError::Syntax("decimal");
        let (negative, whole, fraction) = split(text).ok_or(syntax.clone())?;
        let fraction = fraction.unwrap_or("");
        if whole.len() > INTEGER_DIGITS
            || fraction.len() > usize::from(FRACTION_DIGITS)
            || fraction.ends_with('0')
        {
            return Err(syntax);
        }
        let units: i128 = format!("{whole}{fraction}")
            .parse()
            .map_err(|_| syntax.clone())?;
        if negative && units == 0 {
            return Err(syntax);
        }
        let scale = u8::try_from(fraction.len()).map_err(|_| syntax)?;
        Ok(Self {
            units: if negative { -units } else { units },
            scale,
        })
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_units(self.units, self.scale))
    }
}

/// Formats `units × 10^-scale` with exactly `scale` fractional digits.
pub(crate) fn format_units(units: i128, scale: u8) -> String {
    let sign = if units < 0 { "-" } else { "" };
    let digits = units.unsigned_abs().to_string();
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let scale = usize::from(scale);
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    format!("{sign}{whole}.{fraction}")
}

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_round_trip() {
        for text in [
            "0",
            "1",
            "-2",
            "0.125",
            "-0.000001",
            "999999999999999999.999999",
        ] {
            assert_eq!(text.parse::<Decimal>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn rejects_non_canonical() {
        for text in [
            "",
            "-",
            "-0",
            "+1",
            "01",
            "1.",
            ".5",
            "1.50",
            "1e3",
            "2,5",
            " 1",
            "1\n",
            "0.0000001",
            "1000000000000000000",
            "-0.0",
        ] {
            assert!(text.parse::<Decimal>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn arithmetic_normalizes() {
        let a: Decimal = "0.25".parse().unwrap();
        let b: Decimal = "0.75".parse().unwrap();
        assert_eq!(a.checked_add(&b).unwrap().to_string(), "1");
        assert_eq!(a.checked_sub(&b).unwrap().to_string(), "-0.5");
        assert!(a < b);
    }

    #[test]
    fn rejects_json_numbers() {
        assert!(serde_json::from_str::<Decimal>("1.5").is_err());
        assert_eq!(
            serde_json::from_str::<Decimal>("\"1.5\"")
                .unwrap()
                .to_string(),
            "1.5"
        );
    }
}
