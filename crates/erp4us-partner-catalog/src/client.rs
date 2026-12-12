use crate::{
    BROWSE_PATH, Browse, BrowsePage, EditPartner, Partner, REGISTER_PATH, RegisterPartner,
    partner_path,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::fmt;
use uuid::Uuid;

/// Scope selectors, not authorization. The owner checks the caller's grants.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Scope {
    pub tenant_id: Uuid,
    pub organization_id: Uuid,
}

impl Scope {
    pub fn headers(self) -> [(&'static str, String); 2] {
        [
            ("X-Erp4us-Tenant", self.tenant_id.to_string()),
            ("X-Erp4us-Organization", self.organization_id.to_string()),
        ]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Serialize)]
pub struct Request {
    pub method: Method,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OwnerError {
    MalformedRequest,
    Unauthorized,
    Forbidden,
    NotFound,
    /// The v1 problem body has no machine-readable conflict reason.
    Conflict,
    PayloadTooLarge,
    UnsupportedMediaType,
    Validation,
    Internal,
    Unavailable,
    UnexpectedStatus(u16),
}

impl OwnerError {
    pub fn from_status(status: u16) -> Self {
        match status {
            400 => Self::MalformedRequest,
            401 => Self::Unauthorized,
            403 => Self::Forbidden,
            404 => Self::NotFound,
            409 => Self::Conflict,
            413 => Self::PayloadTooLarge,
            415 => Self::UnsupportedMediaType,
            422 => Self::Validation,
            500 => Self::Internal,
            503 => Self::Unavailable,
            _ => Self::UnexpectedStatus(status),
        }
    }
}

#[non_exhaustive]
pub enum ClientError<E> {
    Owner(OwnerError),
    Transport(E),
    Encode,
    InvalidResponse,
    InvalidPosition,
    ScopeMismatch,
}

impl<E> fmt::Display for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Avoid including response contents or adapter errors (which may contain secrets).
        match self {
            Self::Owner(error) => write!(formatter, "partner owner: {error:?}"),
            Self::Transport(_) => formatter.write_str("partner transport failed"),
            Self::Encode => formatter.write_str("could not encode partner request"),
            Self::InvalidResponse => formatter.write_str("invalid partner owner response"),
            Self::InvalidPosition => formatter.write_str("invalid partner catalog position"),
            Self::ScopeMismatch => formatter.write_str("partner operation has a different scope"),
        }
    }
}

impl<E> fmt::Debug for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for ClientError<E> {}

/// One authorized adapter bound to one scope. The adapter supplies the bearer
/// identity, URL-encodes query parameters and sends POST bodies as JSON. It must
/// enforce deadlines and avoid redirects or automatic write retries.
pub struct Client<T> {
    scope: Scope,
    send: T,
}

#[derive(Debug)]
pub struct Page {
    pub items: Vec<Partner>,
    pub next: Option<Browse>,
}

#[derive(Debug)]
pub struct Registration {
    pub partner: Partner,
    pub location: String,
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self { scope, send }
    }

    pub fn browse(&mut self, browse: &Browse) -> Result<Page, ClientError<E>> {
        if browse
            .continuation_scope
            .is_some_and(|scope| scope != self.scope)
        {
            return Err(ClientError::ScopeMismatch);
        }
        let response = self.exchange(
            Request {
                method: Method::Get,
                path: BROWSE_PATH.into(),
                query: Some(serde_json::to_value(browse).map_err(|_| ClientError::Encode)?),
                body: None,
            },
            200,
        )?;
        let page: BrowsePage = self.decode(response)?;
        for partner in &page.items {
            self.check_partner(partner)?;
        }
        let next = browse
            .next(&page)
            .map_err(|_| ClientError::InvalidPosition)?;
        Ok(Page {
            items: page.items,
            next,
        })
    }

    pub fn detail(&mut self, id: Uuid) -> Result<Partner, ClientError<E>> {
        let response = self.exchange(
            Request {
                method: Method::Get,
                path: partner_path(id),
                query: None,
                body: None,
            },
            200,
        )?;
        let partner: Partner = self.decode(response)?;
        self.check_partner(&partner)?;
        if partner.id != id {
            return Err(ClientError::InvalidResponse);
        }
        Ok(partner)
    }

    pub fn register(&mut self, command: &RegisterPartner) -> Result<Registration, ClientError<E>> {
        let mut response = self.post(REGISTER_PATH.into(), command, 201)?;
        let location = response
            .location
            .take()
            .ok_or(ClientError::InvalidResponse)?;
        let partner: Partner = self.decode(response)?;
        self.check_partner(&partner)?;
        // Never follow an arbitrary Location using the caller's credentials.
        if location != partner_path(partner.id) {
            return Err(ClientError::InvalidResponse);
        }
        Ok(Registration { partner, location })
    }

    /// A successful response is 204 without a record. Read back before another
    /// edit, also after a conflict or an uncertain result. No automatic retry.
    pub fn edit(&mut self, command: &EditPartner) -> Result<(), ClientError<E>> {
        if command.scope != self.scope {
            return Err(ClientError::ScopeMismatch);
        }
        self.post(command.path(), command, 204)?;
        Ok(())
    }

    fn post(
        &mut self,
        path: String,
        body: &impl Serialize,
        status: u16,
    ) -> Result<Response, ClientError<E>> {
        self.exchange(
            Request {
                method: Method::Post,
                path,
                query: None,
                body: Some(serde_json::to_value(body).map_err(|_| ClientError::Encode)?),
            },
            status,
        )
    }

    fn exchange(&mut self, request: Request, status: u16) -> Result<Response, ClientError<E>> {
        let response = (self.send)(self.scope, request).map_err(ClientError::Transport)?;
        if response.status != status {
            return Err(ClientError::Owner(OwnerError::from_status(response.status)));
        }
        Ok(response)
    }

    fn decode<R: DeserializeOwned>(&self, response: Response) -> Result<R, ClientError<E>> {
        serde_json::from_slice(&response.body).map_err(|_| ClientError::InvalidResponse)
    }

    fn check_partner(&self, partner: &Partner) -> Result<(), ClientError<E>> {
        if partner.scope() != self.scope {
            return Err(ClientError::ScopeMismatch);
        }
        if partner.schema_version != 1 || partner.revision == 0 {
            return Err(ClientError::InvalidResponse);
        }
        Ok(())
    }
}
