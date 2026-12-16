//! Exact business values shared by all erp4us services (ADR 0009).
//!
//! * [`Decimal`]: canonical signed base-10 text, at most 18 integer and 6 fractional digits.
//! * [`Quantity`]: a decimal with an explicit [`UnitCode`].
//! * [`Money`]: an amount at exactly the currency's minor-unit scale.
//! * [`UnitPrice`]: a price per positive [`Quantity`] basis.
//! * [`line_net`]: `quantity × price / basis`, computed exactly and rounded once.
//! * [`percent_of`]: `amount × percent / 100` (discounts, tax), exact and rounded once.
//! * [`Rounding::COMMERCIAL`]: the one rule for new amounts, half-up (ties away from zero).
//!
//! All values travel as JSON strings, never as JSON numbers. What a unit means and how many
//! fractional digits it allows is decided by the owning service through a [`ValueContext`].

mod context;
mod currency;
mod decimal;
mod money;
mod pricing;
mod quantity;

pub use context::ValueContext;
pub use currency::Currency;
pub use decimal::Decimal;
pub use money::Money;
pub use pricing::{ExactRatio, Rounding, UnitPrice, line_net, line_ratio, percent_of};
pub use quantity::{Quantity, UnitCode};

/// Why a value was rejected.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ValueError {
    /// The text does not have the canonical shape (JSON number, exponent, leading or
    /// trailing zeros, too many digits, negative zero, ...).
    #[error("invalid {0} syntax")]
    Syntax(&'static str),
    /// The unit is not known in this context.
    #[error("unknown unit {0}")]
    UnknownUnit(String),
    /// The quantity has more fractional digits than its unit allows.
    #[error("unit {unit} allows at most {max} fractional digits")]
    UnitScale { unit: String, max: u8 },
    /// The operation requires a positive quantity.
    #[error("quantity must be positive")]
    NonPositive,
    /// The currency is unknown or not enabled in this context.
    #[error("unsupported currency {0}")]
    UnsupportedCurrency(String),
    /// The amount does not use exactly the currency's minor digits.
    #[error("{currency} amounts need exactly {digits} fractional digits")]
    CurrencyScale { currency: String, digits: u8 },
    /// Two values in one document use different currencies.
    #[error("expected {expected}, got {actual}")]
    MixedCurrency { expected: String, actual: String },
    /// The quantity and the price basis use different units; a conversion is needed first.
    #[error("price is per {price}, quantity is in {quantity}")]
    IncompatibleUnit { quantity: String, price: String },
    /// The result does not fit into 18 integer digits.
    #[error("result exceeds 18 integer digits")]
    Overflow,
}
