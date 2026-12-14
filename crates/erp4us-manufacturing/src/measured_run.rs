//! Manufacturing's v2 measured-material contract, also referenced by Inventory v2.

use crate::{
    AsyncClient, Error, InputError, ProblemCode, ProductionRunError, RunConflict, RunWriteOutcome,
    Scope,
    client::{check_revision, check_scope, check_sku},
    production_run::{decode_bounded, run_id},
};
use erp4us_owner_http::{Method, Request, ResponseWithMetadata, Uuid};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};
use std::{collections::HashSet, future::Future};

const MAX_INPUTS: usize = 16;
const MAX_RESIDUES: usize = 8;
const MAX_REPLY_BYTES: usize = 32 * 1024;
const MICRO: u128 = 1_000_000;

/// Nonnegative exact kilograms, serialized as `{"value":"…","unit":"KG"}`.
/// The contract allows up to 18 whole digits and six fractional digits.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct KgQuantity(u128);

impl KgQuantity {
    pub fn from_microunits(value: u128) -> Result<Self, InputError> {
        (value < 10_u128.pow(24))
            .then_some(Self(value))
            .ok_or(InputError::Quantity)
    }

    pub fn microunits(self) -> u128 {
        self.0
    }

    /// Parse the canonical decimal string, without conversion or rounding.
    pub fn parse(value: &str) -> Result<Self, InputError> {
        let (whole, fraction) = match value.split_once('.') {
            Some((whole, fraction)) if !fraction.is_empty() && !fraction.ends_with('0') => {
                (whole, fraction)
            }
            Some(_) => return Err(InputError::Quantity),
            None => (value, ""),
        };
        if !(1..=18).contains(&whole.len())
            || (whole != "0" && whole.starts_with('0'))
            || fraction.len() > 6
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(InputError::Quantity);
        }
        format!("{whole}{fraction:0<6}")
            .parse()
            .map(Self)
            .map_err(|_| InputError::Quantity)
    }

    pub fn is_on_increment(self, increment: Self) -> bool {
        increment.0 > 0 && self.0.is_multiple_of(increment.0)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireQuantity {
    value: String,
    unit: Kilogram,
}

#[derive(Deserialize, Serialize)]
enum Kilogram {
    #[serde(rename = "KG")]
    Kg,
}

impl Serialize for KgQuantity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let whole = self.0 / MICRO;
        let fraction = self.0 % MICRO;
        let value = if fraction == 0 {
            whole.to_string()
        } else {
            format!("{whole}.{fraction:06}")
                .trim_end_matches('0')
                .to_owned()
        };
        WireQuantity {
            value,
            unit: Kilogram::Kg,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for KgQuantity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = WireQuantity::deserialize(deserializer)?;
        Self::parse(&wire.value).map_err(|_| serde::de::Error::custom("invalid exact KG quantity"))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredItem {
    pub sku: String,
    /// Null identifies unversioned stock. A revision identifies an exact good output.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub revision: Option<String>,
}

impl MeasuredItem {
    pub fn validate(&self) -> Result<(), InputError> {
        check_sku(&self.sku)?;
        if let Some(revision) = &self.revision {
            check_revision(revision)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeasuredMaterialRole {
    Input,
    GoodOutput,
    StockableResidue,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredMaterialPin {
    pub item: MeasuredItem,
    pub role: MeasuredMaterialRole,
    #[serde(deserialize_with = "run_id")]
    pub article_id: Uuid,
    pub unit_roles_revision: i32,
    pub stock_increment: KgQuantity,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseMeasuredDefinition {
    pub inputs: Vec<MeasuredItem>,
    pub stockable_residues: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredDefinition {
    pub sku: String,
    pub revision: String,
    #[serde(deserialize_with = "run_id")]
    pub released_by: Uuid,
    pub materials: Vec<MeasuredMaterialPin>,
}

impl ReleaseMeasuredDefinition {
    fn validate(&self, good_sku: &str) -> Result<(), InputError> {
        let mut skus = HashSet::from([good_sku]);
        if !(1..=MAX_INPUTS).contains(&self.inputs.len())
            || self.stockable_residues.len() > MAX_RESIDUES
            || self
                .inputs
                .iter()
                .any(|item| item.validate().is_err() || !skus.insert(&item.sku))
            || self
                .stockable_residues
                .iter()
                .any(|sku| check_sku(sku).is_err() || !skus.insert(sku))
        {
            return Err(InputError::MeasuredMaterials);
        }
        Ok(())
    }

    fn matches(&self, pins: &[MeasuredMaterialPin]) -> bool {
        self.inputs.len() + self.stockable_residues.len() + 1 == pins.len()
            && pins.iter().all(|pin| match pin.role {
                MeasuredMaterialRole::Input => self.inputs.contains(&pin.item),
                MeasuredMaterialRole::GoodOutput => true,
                MeasuredMaterialRole::StockableResidue => {
                    self.stockable_residues.contains(&pin.item.sku)
                }
            })
    }
}

impl MeasuredDefinition {
    fn valid_for(&self, sku: &str, revision: &str) -> bool {
        self.sku == sku
            && self.revision == revision
            && !self.released_by.is_nil()
            && valid_pins(sku, revision, self.materials.iter())
    }
}

fn valid_pins<'a>(
    sku: &str,
    revision: &str,
    pins: impl ExactSizeIterator<Item = &'a MeasuredMaterialPin>,
) -> bool {
    if !(2..=MAX_INPUTS + 1 + MAX_RESIDUES).contains(&pins.len())
        || check_sku(sku).is_err()
        || check_revision(revision).is_err()
    {
        return false;
    }
    let mut skus = HashSet::new();
    let (mut inputs, mut good, mut residues) = (0, 0, 0);
    for pin in pins {
        if pin.item.validate().is_err()
            || !skus.insert(&pin.item.sku)
            || pin.article_id.is_nil()
            || pin.unit_roles_revision < 1
            || pin.stock_increment.microunits() == 0
        {
            return false;
        }
        match pin.role {
            MeasuredMaterialRole::Input => inputs += 1,
            MeasuredMaterialRole::GoodOutput
                if pin.item.sku == sku && pin.item.revision.as_deref() == Some(revision) =>
            {
                good += 1;
            }
            MeasuredMaterialRole::StockableResidue if pin.item.revision.is_none() => residues += 1,
            _ => return false,
        }
    }
    (1..=MAX_INPUTS).contains(&inputs) && good == 1 && residues <= MAX_RESIDUES
}

impl<T, M, F, E> AsyncClient<T, M>
where
    T: Fn(Scope, Request<M>, usize) -> F,
    M: From<Method>,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    /// Read the immutable definition using `manufacturing.measured-run.read`.
    pub async fn measured_definition(
        &self,
        sku: &str,
        revision: &str,
    ) -> Result<MeasuredDefinition, Error<E>> {
        let request = measured_request(
            self.transport.scope(),
            Method::Get,
            definition_path(sku, revision)?,
            None::<&()>,
        )?;
        self.read_measured(request, |saved: &MeasuredDefinition| {
            saved.valid_for(sku, revision)
        })
        .await
    }

    /// Release once with the measured-run read and release grants. First release
    /// also requires the caller's Article and unit-role read grants in Master Data.
    /// On uncertainty, read the exact revision; retain the body, actor and scope
    /// for a deliberate replay at that revision.
    pub async fn release_measured_definition(
        &self,
        sku: &str,
        revision: &str,
        intent: &ReleaseMeasuredDefinition,
    ) -> Result<RunWriteOutcome<MeasuredDefinition>, ProductionRunError<E>> {
        let path = definition_path(sku, revision).map_err(ProductionRunError::Request)?;
        intent
            .validate(sku)
            .map_err(|error| ProductionRunError::Request(Error::InvalidInput(error)))?;
        let request = measured_request(self.transport.scope(), Method::Put, path, Some(intent))
            .map_err(ProductionRunError::Request)?;
        self.write_measured(request, |saved: &MeasuredDefinition| {
            saved.valid_for(sku, revision) && intent.matches(&saved.materials)
        })
        .await
    }

    async fn read_measured<R: DeserializeOwned>(
        &self,
        request: Request<M>,
        matches: impl FnOnce(&R) -> bool,
    ) -> Result<R, Error<E>> {
        let reply = self
            .transport
            .send(request, MAX_REPLY_BYTES)
            .await
            .map_err(Error::Transport)?;
        if reply.response.status != 200 {
            return Err(measured_error(&reply));
        }
        decode_bounded(reply, MAX_REPLY_BYTES, matches)
    }

    async fn write_measured<R: DeserializeOwned>(
        &self,
        request: Request<M>,
        matches: impl FnOnce(&R) -> bool,
    ) -> Result<RunWriteOutcome<R>, ProductionRunError<E>> {
        let reply = self
            .transport
            .send(request, MAX_REPLY_BYTES)
            .await
            .map_err(|error| ProductionRunError::Uncertain(Error::Transport(error)))?;
        match reply.response.status {
            200 => decode_bounded(reply, MAX_REPLY_BYTES, matches).map(RunWriteOutcome::Replayed),
            201 => decode_bounded(reply, MAX_REPLY_BYTES, matches).map(RunWriteOutcome::Created),
            409 => match measured_error(&reply) {
                Error::Conflict(problem) => {
                    let code = problem.map(|problem| match problem.code {
                        ProblemCode::Other(code) if code == "measured_record_exists" => {
                            RunConflict::MeasuredRecordExists
                        }
                        _ => RunConflict::Other,
                    });
                    return Err(ProductionRunError::Conflict(code));
                }
                error => Err(error),
            },
            400 | 401 | 403 | 404 | 413 | 415 | 422 => {
                return Err(ProductionRunError::Request(measured_error(&reply)));
            }
            _ => Err(measured_error(&reply)),
        }
        .map_err(ProductionRunError::Uncertain)
    }
}

fn definition_path<E>(sku: &str, revision: &str) -> Result<String, Error<E>> {
    check_sku(sku).map_err(Error::InvalidInput)?;
    check_revision(revision).map_err(Error::InvalidInput)?;
    Ok(format!(
        "/v2/manufacturing/measured-definitions/{sku}/{revision}"
    ))
}

fn measured_request<M: From<Method>, E>(
    scope: Scope,
    method: Method,
    path: String,
    payload: Option<&impl Serialize>,
) -> Result<Request<M>, Error<E>> {
    check_scope(scope)?;
    Request::encode(method, path, payload)
        .map(|request| request.with_method(method.into()))
        .map_err(|_| Error::Encode)
}

fn measured_error<E>(reply: &ResponseWithMetadata) -> Error<E> {
    if reply.response.body.len() > MAX_REPLY_BYTES {
        return Error::ResponseTooLarge;
    }
    Error::from_response(&reply.response)
}
