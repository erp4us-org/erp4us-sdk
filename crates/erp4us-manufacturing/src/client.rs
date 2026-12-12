use crate::{
    BomDetail, DetailInclude, DirectoryCursor, DirectoryPage, DirectoryQuery, Error, Explosion,
    ExplosionQuery, InputError, Response, Scope, ScopedTransport, WhereUsedItem, WhereUsedMode,
    WhereUsedPage, WhereUsedQuery,
};
use serde::{Serialize, de::DeserializeOwned};

const BOMS: &str = "/v1/manufacturing/boms";
const EXPLOSIONS: &str = "/v1/manufacturing/explosions";
const WHERE_USED: &str = "/v1/manufacturing/where-used";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

pub type Request = erp4us_owner_http::Request<Method>;

/// The caller configures the trusted Manufacturing endpoint and supplies
/// identity and both scope headers. The adapter sends one bounded exchange,
/// without redirects, caching or automatic write retries.
pub struct Client<T> {
    transport: ScopedTransport<T, Request>,
}

impl Client<()> {
    pub fn with_transport<T, E>(
        transport: &mut ScopedTransport<T, Request>,
    ) -> Client<impl FnMut(Scope, Request) -> Result<Response, E>>
    where
        T: FnMut(Scope, Request) -> Result<Response, E>,
    {
        Client::new(transport.scope(), move |_, request| transport.send(request))
    }
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self {
            transport: ScopedTransport::with_requests(scope, send),
        }
    }

    pub fn directory(
        &mut self,
        query: &DirectoryQuery,
        after: Option<&DirectoryCursor>,
    ) -> Result<DirectoryPage, Error<E>> {
        #[derive(Serialize)]
        struct Parameters<'a> {
            #[serde(flatten)]
            query: &'a DirectoryQuery,
            #[serde(skip_serializing_if = "Option::is_none")]
            after_key: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            after_sku: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            after_revision: Option<&'a str>,
        }

        let params = Parameters {
            query,
            after_key: after.map(|cursor| cursor.key.as_str()),
            after_sku: after.map(|cursor| cursor.sku.as_str()),
            after_revision: after.map(|cursor| cursor.revision.as_str()),
        };
        self.json(Method::Get, BOMS.into(), Some(&params), 200)
    }

    pub fn detail(
        &mut self,
        sku: &str,
        revision: &str,
        include: Option<DetailInclude>,
    ) -> Result<BomDetail, Error<E>> {
        #[derive(Serialize)]
        struct Parameters {
            include: DetailInclude,
        }
        let path = Self::bom_path(sku, revision)?;
        let detail = self.json(
            Method::Get,
            path,
            include.map(|include| Parameters { include }).as_ref(),
            200,
        )?;
        Self::check_pin(&detail, sku, revision)?;
        Ok(detail)
    }

    pub fn explode(&mut self, query: &ExplosionQuery) -> Result<Explosion, Error<E>> {
        check_sku(&query.sku).map_err(Error::InvalidInput)?;
        if let Some(revision) = &query.revision {
            check_revision(revision).map_err(Error::InvalidInput)?;
        }
        if query
            .quantity
            .is_some_and(|quantity| quantity.get() > 1_000_000)
        {
            return Err(Error::InvalidInput(InputError::Quantity));
        }
        let result: Explosion = self.json(Method::Get, EXPLOSIONS.into(), Some(query), 200)?;
        if result.root.assembly.sku != query.sku
            || query
                .revision
                .as_ref()
                .is_some_and(|revision| *revision != result.root.assembly.revision)
            || result.quantity.get() != query.quantity.map_or(1, crate::WholeEa::get)
        {
            return Err(Error::InvalidResponse);
        }
        Ok(result)
    }

    pub fn where_used(
        &mut self,
        sku: &str,
        query: &WhereUsedQuery,
    ) -> Result<WhereUsedPage, Error<E>> {
        check_sku(sku).map_err(Error::InvalidInput)?;
        let component = if let Some(revision) = &query.revision {
            check_revision(revision).map_err(Error::InvalidInput)?;
            format!("{sku}/{revision}")
        } else {
            sku.to_owned()
        };
        let page: WhereUsedPage =
            self.json(Method::Get, format!("{WHERE_USED}/{sku}"), Some(query), 200)?;
        if page.component != component
            || page.mode != query.mode.unwrap_or_default()
            || page.complete == page.incomplete_reason.is_some()
            || !page.items.iter().all(|item| {
                matches!(
                    (page.mode, item),
                    (WhereUsedMode::Paths, WhereUsedItem::Path { .. })
                        | (WhereUsedMode::Direct, WhereUsedItem::Direct { .. })
                        | (WhereUsedMode::TopLevel, WhereUsedItem::TopLevel { .. })
                )
            })
        {
            return Err(Error::InvalidResponse);
        }
        Ok(page)
    }

    fn bom_path(sku: &str, revision: &str) -> Result<String, Error<E>> {
        check_sku(sku)
            .and_then(|()| check_revision(revision))
            .map_err(Error::InvalidInput)?;
        Ok(format!("{BOMS}/{sku}/{revision}"))
    }

    fn check_pin(detail: &BomDetail, sku: &str, revision: &str) -> Result<(), Error<E>> {
        if detail.summary.sku != sku || detail.summary.revision != revision {
            return Err(Error::InvalidResponse);
        }
        Ok(())
    }

    fn json<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        status: u16,
    ) -> Result<R, Error<E>> {
        self.send(method, path, payload, status)?
            .decode()
            .map_err(|_| Error::InvalidResponse)
    }

    fn send(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        status: u16,
    ) -> Result<Response, Error<E>> {
        let scope = self.transport.scope();
        if scope.tenant_id.is_nil() || scope.organization_id.is_nil() {
            return Err(Error::InvalidInput(InputError::Scope));
        }
        let payload_method = match method {
            Method::Get | Method::Delete => erp4us_owner_http::Method::Get,
            Method::Post | Method::Put | Method::Patch => erp4us_owner_http::Method::Post,
        };
        let request = erp4us_owner_http::Request::encode(payload_method, path, payload)
            .map_err(|_| Error::Encode)?
            .with_method(method);
        let response = self.transport.send(request).map_err(Error::Transport)?;
        if response.status != status {
            return Err(Error::from_response(&response));
        }
        Ok(response)
    }
}

fn check_sku(sku: &str) -> Result<(), InputError> {
    if (1..=32).contains(&sku.len())
        && sku
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
    {
        Ok(())
    } else {
        Err(InputError::Sku)
    }
}

fn check_revision(revision: &str) -> Result<(), InputError> {
    if (1..=32).contains(&revision.len())
        && !matches!(revision, "." | "..")
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    {
        Ok(())
    } else {
        Err(InputError::Revision)
    }
}
