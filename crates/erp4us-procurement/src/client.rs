use crate::{
    DirectoryBrowse, DirectoryPage, ExpectedPurchaseSupply, IssuedPurchaseBatch, Method,
    PurchaseLineKey, PurchaseReceiptSource, PurchaseReceiptStatus, Request, Response, Scope,
    ScopedTransport,
    receipt::{line_path, purchase_path},
    sku,
};
use erp4us_owner_http::{AsyncScopedTransport, DecodeError, MetadataError, ResponseWithMetadata};
use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, future::Future};
use uuid::Uuid;

/// SDK limit for collected commercial and status reads. Apply it in the adapter
/// during collection as well. Receipt source has a separate owner limit.
pub const PURCHASE_READ_MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OwnerError {
    MalformedRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Unavailable,
    UnexpectedStatus(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ReadError {
    InvalidInput,
    ScopeMismatch,
    Owner(OwnerError),
    InvalidResponse,
    ResponseMetadata(MetadataError),
    ResponseTooLarge,
}

impl fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Procurement read: {self:?}")
    }
}

impl std::error::Error for ReadError {}

#[non_exhaustive]
pub enum Error<E> {
    Read(ReadError),
    Transport(E),
}

impl<E> From<ReadError> for Error<E> {
    fn from(error: ReadError) -> Self {
        Self::Read(error)
    }
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => error.fmt(formatter),
            Self::Transport(_) => formatter.write_str("Procurement transport failed"),
        }
    }
}

impl<E> fmt::Debug for Error<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for Error<E> {}

/// The adapter must use a configured trusted Procurement endpoint, supply
/// the same verified caller and both scope headers, and encode queries once.
/// Set a total exchange deadline and cap bytes during collection. Avoid
/// redirects, caching and automatic retries. Scope selectors grant no access.
pub struct Client<T> {
    transport: ScopedTransport<T>,
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self::with_transport(ScopedTransport::new(scope, send))
    }

    pub fn with_transport(transport: ScopedTransport<T>) -> Self {
        Self { transport }
    }

    pub fn receipt_source(&mut self, plan_id: Uuid) -> Result<PurchaseReceiptSource, Error<E>> {
        let response = self.send(PurchaseReceiptSource::request(plan_id)?)?;
        Ok(PurchaseReceiptSource::decode(plan_id, &response)?)
    }

    pub fn directory(&mut self, browse: &DirectoryBrowse) -> Result<DirectoryPage, Error<E>> {
        let scope = self.transport.scope();
        let page = self.read(browse.request(scope)?)?;
        Ok(browse.page(scope, page)?)
    }

    pub fn issued_batch(&mut self, plan_id: Uuid) -> Result<IssuedPurchaseBatch, Error<E>> {
        let batch: IssuedPurchaseBatch = self.get(purchase_path(plan_id)?, None::<&()>)?;
        if !batch.valid(plan_id) {
            return Err(ReadError::InvalidResponse.into());
        }
        Ok(batch)
    }

    /// Opt-in, eventually consistent owner evidence; not an authorization or
    /// a quantity check for a new receipt.
    pub fn receipt_status(
        &mut self,
        plan_id: Uuid,
        key: PurchaseLineKey,
    ) -> Result<PurchaseReceiptStatus, Error<E>> {
        let result: PurchaseReceiptStatus = self.get(
            format!("{}/receipt-status", line_path(plan_id, key)?),
            None::<&()>,
        )?;
        if !result.valid(key) {
            return Err(ReadError::InvalidResponse.into());
        }
        Ok(result)
    }

    /// Issuance and recorded supplier dates for one exact SKU. The owner
    /// explicitly leaves outstanding quantity unavailable.
    pub fn expected_supply(
        &mut self,
        plan_id: Uuid,
        item_sku: &str,
    ) -> Result<ExpectedPurchaseSupply, Error<E>> {
        #[derive(Serialize)]
        struct Query<'a> {
            sku: &'a str,
        }
        if !sku(item_sku) {
            return Err(ReadError::InvalidInput.into());
        }
        let result: ExpectedPurchaseSupply = self.get(
            format!("{}/expected-supply", purchase_path(plan_id)?),
            Some(&Query { sku: item_sku }),
        )?;
        if !result.valid(plan_id, item_sku) {
            return Err(ReadError::InvalidResponse.into());
        }
        Ok(result)
    }

    fn get<R: DeserializeOwned>(
        &mut self,
        path: String,
        query: Option<&impl Serialize>,
    ) -> Result<R, Error<E>> {
        self.read(Request::encode(Method::Get, path, query).map_err(|_| ReadError::InvalidInput)?)
    }

    fn read<R: DeserializeOwned>(&mut self, request: Request) -> Result<R, Error<E>> {
        Ok(decode(&self.send(request)?, PURCHASE_READ_MAX_BYTES)?)
    }

    fn send(&mut self, request: Request) -> Result<Response, Error<E>> {
        check_scope(self.transport.scope())?;
        self.transport.send(request).map_err(Error::Transport)
    }
}

/// Awaitable Procurement v1 receipt-source read with strict response metadata.
pub struct AsyncClient<T> {
    transport: AsyncScopedTransport<T>,
}

impl<T, F, E> AsyncClient<T>
where
    T: Fn(Scope, Request, usize) -> F,
    F: Future<Output = Result<ResponseWithMetadata, E>>,
{
    pub fn with_transport(transport: AsyncScopedTransport<T>) -> Self {
        Self { transport }
    }

    pub async fn receipt_source(&self, plan_id: Uuid) -> Result<PurchaseReceiptSource, Error<E>> {
        let request = PurchaseReceiptSource::request(plan_id)?;
        check_scope(self.transport.scope())?;
        let response = self
            .transport
            .send(request, crate::RECEIPT_SOURCE_MAX_BYTES)
            .await
            .map_err(Error::Transport)?;
        Ok(PurchaseReceiptSource::decode_with_metadata(
            plan_id, &response,
        )?)
    }
}

fn check_scope(scope: Scope) -> Result<(), ReadError> {
    if scope.tenant_id.is_nil() || scope.organization_id.is_nil() {
        return Err(ReadError::InvalidInput);
    }
    Ok(())
}

pub(crate) fn decode<T: DeserializeOwned>(
    response: &Response,
    max_bytes: usize,
) -> Result<T, ReadError> {
    if response.status != 200 {
        return Err(ReadError::Owner(match response.status {
            400 => OwnerError::MalformedRequest,
            401 => OwnerError::Unauthorized,
            403 => OwnerError::Forbidden,
            404 => OwnerError::NotFound,
            503 => OwnerError::Unavailable,
            status => OwnerError::UnexpectedStatus(status),
        }));
    }
    response
        .decode_bounded(max_bytes)
        .map_err(|error| match error {
            DecodeError::TooLarge => ReadError::ResponseTooLarge,
            DecodeError::InvalidPayload => ReadError::InvalidResponse,
        })
}
