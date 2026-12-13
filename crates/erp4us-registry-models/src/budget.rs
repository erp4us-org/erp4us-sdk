use serde::{Deserialize, Deserializer};
use std::fmt;

/// A nonnegative EUR amount in the owner's canonical six-decimal form.
///
/// The wire schema does not bound the number of whole digits. Keep the exact
/// text so no amount is rounded or narrowed to a fixed-size number.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "String")]
pub struct Euro(String);

impl Euro {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Euro {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl TryFrom<String> for Euro {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let Some((whole, fraction)) = value.split_once('.') else {
            return Err("invalid six-decimal EUR amount");
        };
        if whole.is_empty()
            || (whole.len() > 1 && whole.starts_with('0'))
            || !whole.bytes().all(|byte| byte.is_ascii_digit())
            || fraction.len() != 6
            || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err("invalid six-decimal EUR amount");
        }
        Ok(Self(value))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(try_from = "BudgetWire")]
pub struct Budget {
    pub currency: Currency,
    pub limit: Option<Euro>,
    pub demo_ceiling: Option<Euro>,
    pub state: BudgetState,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum Currency {
    #[serde(rename = "EUR")]
    Eur,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BudgetState {
    Known {
        /// UTC accounting month (`YYYY-MM`), as reported by Registry.
        month: String,
        spent: Euro,
        reserved: Euro,
        available: Euro,
        warning: bool,
    },
    Unknown {
        reason: BudgetUnknownReason,
    },
    NotConfigured,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BudgetUnknownReason {
    InvalidBudget,
    NotPersistent,
    LedgerMissing,
    LedgerLocked,
    LedgerUnavailable,
    LedgerUnsettled,
    LedgerUncertain,
    MonthRolloverPending,
}

#[derive(Deserialize)]
struct BudgetWire {
    currency: Currency,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    limit: Option<Euro>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    demo_ceiling: Option<Euro>,
    state: State,
    #[serde(default, deserialize_with = "present")]
    month: Option<String>,
    #[serde(default, deserialize_with = "present")]
    spent: Option<Euro>,
    #[serde(default, deserialize_with = "present")]
    reserved: Option<Euro>,
    #[serde(default, deserialize_with = "present")]
    available: Option<Euro>,
    #[serde(default, deserialize_with = "present")]
    warning: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    reason: Option<BudgetUnknownReason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Known,
    Unknown,
    NotConfigured,
}

// These fields must be absent in states that do not declare them. A present
// null is rejected rather than being treated as an absent field.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

impl TryFrom<BudgetWire> for Budget {
    type Error = &'static str;

    fn try_from(wire: BudgetWire) -> Result<Self, Self::Error> {
        let amounts = (wire.spent, wire.reserved, wire.available, wire.warning);
        let state = match (wire.state, wire.month, amounts, wire.reason) {
            (
                State::Known,
                Some(month),
                (Some(spent), Some(reserved), Some(available), Some(warning)),
                None,
            ) if valid_month(&month) => BudgetState::Known {
                month,
                spent,
                reserved,
                available,
                warning,
            },
            (State::Unknown, None, (None, None, None, None), Some(reason)) => {
                BudgetState::Unknown { reason }
            }
            (State::NotConfigured, None, (None, None, None, None), None) => {
                BudgetState::NotConfigured
            }
            _ => return Err("invalid Registry budget state"),
        };
        Ok(Self {
            currency: wire.currency,
            limit: wire.limit,
            demo_ceiling: wire.demo_ceiling,
            state,
        })
    }
}

fn valid_month(value: &str) -> bool {
    let Some((year, month)) = value.split_once('-') else {
        return false;
    };
    year.len() == 4
        && year.bytes().all(|byte| byte.is_ascii_digit())
        && matches!(month.as_bytes(), [b'0', b'1'..=b'9'] | [b'1', b'0'..=b'2'])
}
