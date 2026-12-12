use crate::id;
use serde::{Deserialize, Deserializer, de};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
pub struct PurchaseLineKey {
    #[serde(deserialize_with = "id")]
    pub purchase_order_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub purchase_line_id: Uuid,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum Unit {
    #[serde(rename = "EA")]
    Each,
}

/// Procurement v1 positive whole EA, encoded as a canonical decimal string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pieces(u32);

impl Pieces {
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl<'de> Deserialize<'de> for Pieces {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let text = String::deserialize(input)?;
        parse_pieces(&text)
            .filter(|pieces| *pieces > 0)
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected 1 to 1000000 whole pieces"))
    }
}

pub(crate) fn parse_pieces(text: &str) -> Option<u32> {
    if (text.len() > 1 && text.starts_with('0')) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|pieces| *pieces <= 1_000_000)
}
