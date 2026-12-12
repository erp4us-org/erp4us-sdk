use crate::{
    ConfirmOrder, Confirmation, CreateDraft, DIRECTORY_PATH, DirectoryPage, DirectoryQuery, Method,
    ORDERS_PATH, Order, OrderState, Request, Response, Scope, ScopedTransport, ValidationError,
    check_id,
};
use erp4us_owner_http::{ExchangeError, exchange_with};
use serde::Serialize;
use std::fmt;
use uuid::Uuid;

/// Adapter response. Preserve every occurrence of `Sales-Order-Number`,
/// matched case-insensitively, as its raw value. A combined or duplicate
/// value is invalid. An empty vector means the header was absent.
pub struct SalesResponse {
    pub response: Response,
    pub order_number_headers: Vec<Vec<u8>>,
}

#[non_exhaustive]
pub enum Error<E> {
    InvalidInput(ValidationError),
    Encode,
    Transport(E),
    InvalidResponse,
    MalformedRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    PayloadTooLarge,
    UnsupportedMediaType,
    Ineligible,
    Unavailable,
    UnexpectedStatus(u16),
}

impl<E> Error<E> {
    fn from_exchange(error: ExchangeError<E>) -> Self {
        match error {
            ExchangeError::Transport(error) => Self::Transport(error),
            ExchangeError::Status(status) => match status {
                400 => Self::MalformedRequest,
                401 => Self::Unauthorized,
                403 => Self::Forbidden,
                404 => Self::NotFound,
                409 => Self::Conflict,
                413 => Self::PayloadTooLarge,
                415 => Self::UnsupportedMediaType,
                422 => Self::Ineligible,
                503 => Self::Unavailable,
                _ => Self::UnexpectedStatus(status),
            },
        }
    }
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidInput(error) => return error.fmt(f),
            Self::Encode => "could not encode Sales request",
            Self::Transport(_) => "Sales transport failed",
            Self::InvalidResponse => "invalid Sales owner response",
            Self::MalformedRequest => "Sales rejected the request shape",
            Self::Unauthorized => "Sales requires authentication",
            Self::Forbidden => "Sales denied the operation",
            Self::NotFound => "Sales order not found in the selected scope",
            Self::Conflict => "Sales command conflicts with saved state",
            Self::PayloadTooLarge => "Sales command payload is too large",
            Self::UnsupportedMediaType => "Sales command media type is unsupported",
            Self::Ineligible => "Sales rejected the command input",
            Self::Unavailable => "Sales or its dependency is unavailable",
            Self::UnexpectedStatus(status) => {
                return write!(f, "unexpected Sales HTTP status {status}");
            }
        };
        f.write_str(message)
    }
}

impl<E> fmt::Debug for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<E> std::error::Error for Error<E> {}

/// The adapter selects the trusted Sales endpoint, supplies verified identity,
/// sends both scope headers exactly once, bounds the exchange and disables
/// caching, redirects and automatic write retries.
pub struct Client<T> {
    transport: ScopedTransport<T>,
}

impl Client<()> {
    pub fn with_transport<T, E>(
        transport: &mut ScopedTransport<T>,
    ) -> Client<impl FnMut(Scope, Request) -> Result<SalesResponse, E>>
    where
        T: FnMut(Scope, Request) -> Result<SalesResponse, E>,
    {
        Client::new(transport.scope(), move |_, request| transport.send(request))
    }
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<SalesResponse, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self {
            transport: ScopedTransport::with_requests(scope, send),
        }
    }

    pub fn create_draft(&mut self, command: &CreateDraft) -> Result<Order, Error<E>> {
        command.validate().map_err(Error::InvalidInput)?;
        let response = self.send(Method::Post, ORDERS_PATH.into(), Some(command), &[201, 200])?;
        let order = response
            .response
            .decode()
            .map_err(|_| Error::InvalidResponse)?;
        if !command.matches(&order) {
            return Err(Error::InvalidResponse);
        }
        Ok(order)
    }

    /// Reads the unchanged v1 body. Use the directory's `OrderId` filter
    /// when the current Sales number (or its explicit absence) is needed.
    pub fn order(&mut self, id: Uuid) -> Result<Order, Error<E>> {
        check_id(id).map_err(Error::InvalidInput)?;
        let response = self.send(
            Method::Get,
            format!("{ORDERS_PATH}/{id}"),
            None::<&()>,
            &[200],
        )?;
        let order: Order = response
            .response
            .decode()
            .map_err(|_| Error::InvalidResponse)?;
        if order.id != id {
            return Err(Error::InvalidResponse);
        }
        Ok(order)
    }

    /// Invokes the adapter exactly once. An uncertain reply may follow a
    /// committed write; retain the original command and context for replay.
    pub fn confirm(&mut self, id: Uuid, command: &ConfirmOrder) -> Result<Confirmation, Error<E>> {
        check_id(id)
            .and_then(|()| check_id(command.command_id))
            .map_err(Error::InvalidInput)?;
        let response = self.send(
            Method::Post,
            format!("{ORDERS_PATH}/{id}/confirmation"),
            Some(command),
            &[200],
        )?;
        let order: Order = response
            .response
            .decode()
            .map_err(|_| Error::InvalidResponse)?;
        if order.id != id
            || order.state == OrderState::Draft
            || command.expected_revision.get().checked_add(1) != Some(order.state.revision())
        {
            return Err(Error::InvalidResponse);
        }
        let order_number = match response.order_number_headers.as_slice() {
            [] => None,
            [header] => Some(
                std::str::from_utf8(header)
                    .map_err(|_| Error::InvalidResponse)?
                    .parse()
                    .map_err(|_| Error::InvalidResponse)?,
            ),
            _ => return Err(Error::InvalidResponse),
        };
        Ok(Confirmation {
            order,
            order_number,
        })
    }

    pub fn directory(&mut self, query: &DirectoryQuery) -> Result<DirectoryPage, Error<E>> {
        let response = self.send(Method::Get, DIRECTORY_PATH.into(), Some(query), &[200])?;
        let wire = response
            .response
            .decode()
            .map_err(|_| Error::InvalidResponse)?;
        DirectoryPage::validated(self.transport.scope(), query, wire).ok_or(Error::InvalidResponse)
    }

    pub fn next_page(&mut self, page: &DirectoryPage) -> Result<Option<DirectoryPage>, Error<E>> {
        page.next(self.transport.scope())
            .map_err(Error::InvalidInput)?
            .map(|query| self.directory(query))
            .transpose()
    }

    fn send(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        expected: &[u16],
    ) -> Result<SalesResponse, Error<E>> {
        let scope = self.transport.scope();
        if scope.tenant_id.is_nil() || scope.organization_id.is_nil() {
            return Err(Error::InvalidInput(ValidationError::Scope));
        }
        let request = Request::encode(method, path, payload).map_err(|_| Error::Encode)?;
        exchange_with(
            || self.transport.send(request),
            |reply| reply.response.status,
            expected,
        )
        .map_err(Error::from_exchange)
    }
}
