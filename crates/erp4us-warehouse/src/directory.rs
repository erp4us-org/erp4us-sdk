use crate::{
    Item, Page, Quantities, Scope, Unit, ValidationError,
    browse::{WirePage, check_limit, valid_stock_cursor},
    check, check_id, id, nullable_id, valid_code, valid_name,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StockPlacement {
    Located,
    Pool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StockSort {
    Article,
    Physical,
    Available,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StockOrder {
    Asc,
    Desc,
}

/// Filters for one verified tenant and organization. Omitted settings use
/// the owner's defaults: nonempty rows, article ascending, 50 rows per page.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StockDirectoryQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sku: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sku_prefix: Option<String>,
    /// Requires an exact SKU. If omitted, all revisions of a matching SKU
    /// are eligible, including the unrevisioned item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub warehouse_id: Option<Uuid>,
    /// Matches the location itself, without descendants.
    #[serde(
        default,
        deserialize_with = "nullable_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub location_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<StockPlacement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_empty: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<StockSort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<StockOrder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u8>,
}

/// Start with `new` and pass `Page::next` unchanged to the same scoped client.
/// The continuation retains the filters and sort. Each page is a new committed
/// snapshot; the traversal does not freeze stock across requests.
#[derive(Clone, Debug, Default, Serialize)]
pub struct StockDirectoryBrowse {
    #[serde(flatten)]
    query: StockDirectoryQuery,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<String>,
    #[serde(skip)]
    pub(crate) scope: Option<Scope>,
}

impl StockDirectoryBrowse {
    pub fn new(query: StockDirectoryQuery) -> Result<Self, ValidationError> {
        check_limit(query.limit)?;
        check(
            (query.sku_prefix.is_none() || query.sku.is_none())
                && (query.revision.is_none() || query.sku.is_some())
                && (query.location_id.is_none() || query.placement != Some(StockPlacement::Pool)),
            ValidationError::StockDirectoryFilters,
        )?;
        if let Some(sku) = query.sku.as_ref().or(query.sku_prefix.as_ref()) {
            Item::validate_identity(sku, query.revision.as_deref())?;
        }
        if let Some(warehouse_id) = query.warehouse_id {
            check_id(warehouse_id)?;
        }
        if let Some(location_id) = query.location_id {
            check_id(location_id)?;
        }
        Ok(Self {
            query,
            ..Self::default()
        })
    }

    pub(crate) fn page(
        &self,
        wire: WirePage<StockDirectoryRow>,
        scope: Scope,
    ) -> Option<Page<StockDirectoryRow, Self>> {
        let limit = usize::from(self.query.limit.unwrap_or(50));
        if wire.rows.len() > limit || !wire.rows.iter().all(|row| row.valid_for(&self.query)) {
            return None;
        }
        if let Some(after) = &wire.next_after
            && (wire.rows.len() != limit
                || self.after.as_ref() == Some(after)
                || !valid_stock_cursor(after))
        {
            return None;
        }
        Some(Page {
            rows: wire.rows,
            next: wire.next_after.map(|after| Self {
                after: Some(after),
                scope: Some(scope),
                ..self.clone()
            }),
        })
    }
}

/// One catalog bucket in Inventory. Missing layout metadata stays null.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StockDirectoryRow {
    #[serde(deserialize_with = "id")]
    pub warehouse_id: Uuid,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub warehouse_code: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub warehouse_name: Option<String>,
    /// `None` is the unlocated pool.
    #[serde(deserialize_with = "nullable_id")]
    pub location_id: Option<Uuid>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub location_code: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub location_name: Option<String>,
    /// Location codes in root-to-leaf order.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub location_path: Option<Vec<String>>,
    pub sku: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
    pub unit: Unit,
    /// Physical and reserved are explicitly unknown for uncounted pool rows.
    #[serde(flatten)]
    pub quantities: Quantities,
}

impl StockDirectoryRow {
    fn valid_for(&self, query: &StockDirectoryQuery) -> bool {
        let quantities = self.quantities;
        Item::validate_identity(&self.sku, self.revision.as_deref()).is_ok()
            && quantities.valid()
            && quantities.physical.unwrap_or(quantities.available).get() <= 9_999_999_999
            && self.warehouse_code.as_deref().is_none_or(valid_code)
            && self.warehouse_name.as_deref().is_none_or(valid_name)
            && match self.location_id {
                Some(_) => {
                    quantities.physical.is_some() && query.placement != Some(StockPlacement::Pool)
                }
                None => {
                    self.location_code.is_none()
                        && self.location_name.is_none()
                        && self.location_path.is_none()
                        && query.placement != Some(StockPlacement::Located)
                }
            }
            && self
                .location_path
                .as_ref()
                .is_none_or(|path| !path.is_empty())
            && query.warehouse_id.is_none_or(|id| id == self.warehouse_id)
            && query
                .location_id
                .is_none_or(|id| Some(id) == self.location_id)
            && query.sku.as_ref().is_none_or(|sku| *sku == self.sku)
            && query
                .sku_prefix
                .as_ref()
                .is_none_or(|prefix| self.sku.starts_with(prefix))
            && query
                .revision
                .as_ref()
                .is_none_or(|revision| Some(revision) == self.revision.as_ref())
    }
}
