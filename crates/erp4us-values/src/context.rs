use std::collections::{BTreeMap, BTreeSet};

use crate::{Currency, Money, Quantity, UnitCode, UnitPrice, ValueError};

/// What an owning service allows: its units with their maximum fractional digits and the
/// currencies it operates in. Validates values received over the wire.
#[derive(Clone, Debug, Default)]
pub struct ValueContext {
    units: BTreeMap<UnitCode, u8>,
    currencies: BTreeSet<Currency>,
}

impl ValueContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Allows a unit with at most `max_scale` fractional digits (`EA` 0, `KG` 3, ...).
    pub fn with_unit(mut self, unit: UnitCode, max_scale: u8) -> Self {
        self.units.insert(unit, max_scale);
        self
    }

    /// Enables a currency. Its minor digits must be known.
    pub fn with_currency(mut self, currency: Currency) -> Result<Self, ValueError> {
        currency
            .minor_digits()
            .ok_or_else(|| ValueError::UnsupportedCurrency(currency.to_string()))?;
        self.currencies.insert(currency);
        Ok(self)
    }

    /// Checks that the unit is known and the value has no more digits than it allows.
    pub fn check_quantity(&self, quantity: &Quantity) -> Result<(), ValueError> {
        let max = *self
            .units
            .get(&quantity.unit)
            .ok_or_else(|| ValueError::UnknownUnit(quantity.unit.to_string()))?;
        if quantity.value.scale() > max {
            return Err(ValueError::UnitScale {
                unit: quantity.unit.to_string(),
                max,
            });
        }
        Ok(())
    }

    /// Like [`Self::check_quantity`], and the quantity must be greater than zero.
    pub fn check_positive(&self, quantity: &Quantity) -> Result<(), ValueError> {
        self.check_quantity(quantity)?;
        quantity.require_positive().map(|_| ())
    }

    pub fn check_currency(&self, currency: Currency) -> Result<(), ValueError> {
        if self.currencies.contains(&currency) {
            Ok(())
        } else {
            Err(ValueError::UnsupportedCurrency(currency.to_string()))
        }
    }

    pub fn check_money(&self, money: &Money) -> Result<(), ValueError> {
        self.check_currency(money.currency())
    }

    pub fn check_price(&self, price: &UnitPrice) -> Result<(), ValueError> {
        self.check_currency(price.currency)?;
        self.check_positive(&price.per)
    }
}
