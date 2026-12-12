use crate::{LayoutRevision, Location, Scope, ValidationError, check, valid_code};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Start a browse with `new`, then pass the returned `Page::next` unchanged.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Browse {
    #[serde(skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<String>,
    #[serde(skip)]
    pub(crate) continuation: Option<Continuation>,
}

#[derive(Clone, Debug)]
pub(crate) struct Continuation {
    pub scope: Scope,
    pub warehouse_id: Option<Uuid>,
    pub warehouse_revision: Option<LayoutRevision>,
}

#[derive(Debug)]
pub struct Page<T, C = Browse> {
    pub rows: Vec<T>,
    pub next: Option<C>,
}

#[derive(Debug)]
pub struct LocationPage {
    pub page: Page<Location>,
    pub warehouse_revision: LayoutRevision,
}

#[derive(Deserialize)]
pub(crate) struct WirePage<T> {
    pub rows: Vec<T>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_after: Option<String>,
}

impl Browse {
    pub fn new(prefix: Option<String>, limit: Option<u8>) -> Result<Self, ValidationError> {
        check(
            prefix.as_deref().is_none_or(valid_code),
            ValidationError::Code,
        )?;
        check_limit(limit)?;
        Ok(Self {
            prefix,
            limit,
            ..Self::default()
        })
    }

    pub(crate) fn page<T>(
        &self,
        wire: WirePage<T>,
        continuation: Continuation,
        code: impl Fn(&T) -> &str,
    ) -> Option<Page<T>> {
        let limit = self.limit.unwrap_or(50) as usize;
        if wire.rows.len() > limit {
            return None;
        }
        let mut previous = self.after.as_deref();
        for row in &wire.rows {
            let current = code(row);
            if previous.is_some_and(|last| current <= last)
                || self
                    .prefix
                    .as_deref()
                    .is_some_and(|prefix| !current.starts_with(prefix))
            {
                return None;
            }
            previous = Some(current);
        }
        if let Some(after) = &wire.next_after
            && (wire.rows.len() != limit || Some(after.as_str()) != previous)
        {
            return None;
        }
        Some(Page {
            rows: wire.rows,
            next: wire.next_after.map(|after| Self {
                after: Some(after),
                continuation: Some(continuation),
                ..self.clone()
            }),
        })
    }
}

pub(crate) fn check_limit(limit: Option<u8>) -> Result<(), ValidationError> {
    check(
        limit.is_none_or(|value| (1..=50).contains(&value)),
        ValidationError::Limit,
    )
}

/// Check the owner's wire format without interpreting the opaque position.
pub(crate) fn valid_stock_cursor(after: &str) -> bool {
    (10..=1024).contains(&after.len())
        && after.len().is_multiple_of(2)
        && after
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}
