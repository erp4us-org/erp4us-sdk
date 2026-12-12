use crate::{
    BomDetail, BomStatus, CreateDraft, DetailInclude, DirectoryCursor, DirectoryPage,
    DirectoryQuery, DraftProperties, Error, Explosion, ExplosionQuery, ExplosionView, InputError,
    LineChange, Response, Scope, ScopedTransport, ValidationReport, VersionToken, WhereUsedItem,
    WhereUsedMode, WhereUsedPage, WhereUsedQuery,
};
use serde::{Serialize, de::DeserializeOwned};
use std::num::NonZeroU64;

const BOMS: &str = "/v1/manufacturing/boms";
const EXPLOSIONS: &str = "/v1/manufacturing/explosions";
const WHERE_USED: &str = "/v1/manufacturing/where-used";

/// Apply this ceiling while collecting an HTTP response as well as at decode.
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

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
        let page: DirectoryPage = self.json(Method::Get, BOMS.into(), Some(&params), 200)?;
        if page.items.len() > query.limit.unwrap_or(25) as usize
            || page.next_after.as_ref().is_some_and(|next| {
                after == Some(next)
                    || page.items.last().is_none_or(|last| {
                        next.sku != last.summary.sku || next.revision != last.summary.revision
                    })
            })
        {
            return Err(Error::InvalidResponse);
        }
        Ok(page)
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

    pub fn create_draft(&mut self, command: &CreateDraft) -> Result<BomDetail, Error<E>> {
        check_sku(&command.sku)
            .and_then(|()| check_revision(&command.revision))
            .map_err(Error::InvalidInput)?;
        let detail = self.json(Method::Post, BOMS.into(), Some(command), 201)?;
        Self::check_pin(&detail, &command.sku, &command.revision)?;
        Self::check_state(&detail, BomStatus::Draft, Some(1))?;
        Ok(detail)
    }

    pub fn update_properties(
        &mut self,
        sku: &str,
        revision: &str,
        command: &DraftProperties,
    ) -> Result<BomDetail, Error<E>> {
        let path = Self::bom_path(sku, revision)?;
        let detail = self.json(Method::Patch, path, Some(command), 200)?;
        Self::check_pin(&detail, sku, revision)?;
        Self::check_change(&detail, BomStatus::Draft, command.expected_version)?;
        Ok(detail)
    }

    pub fn set_line(
        &mut self,
        sku: &str,
        revision: &str,
        component: &str,
        command: &LineChange,
    ) -> Result<BomDetail, Error<E>> {
        let path = Self::line_path(sku, revision, component)?;
        let detail = self.json(Method::Put, path, Some(command), 200)?;
        Self::check_pin(&detail, sku, revision)?;
        Self::check_change(&detail, BomStatus::Draft, command.expected_version)?;
        Ok(detail)
    }

    pub fn remove_line(
        &mut self,
        sku: &str,
        revision: &str,
        component: &str,
        version: VersionToken,
    ) -> Result<BomDetail, Error<E>> {
        let path = Self::line_path(sku, revision, component)?;
        let detail = self.json(Method::Delete, path, Some(&version), 200)?;
        Self::check_pin(&detail, sku, revision)?;
        Self::check_change(&detail, BomStatus::Draft, version.expected_version)?;
        Ok(detail)
    }

    pub fn discard_draft(
        &mut self,
        sku: &str,
        revision: &str,
        version: VersionToken,
    ) -> Result<(), Error<E>> {
        let path = Self::bom_path(sku, revision)?;
        self.send(Method::Delete, path, Some(&version), 204)?;
        Ok(())
    }

    /// Inspect the draft without mutating it. Use the report's version if
    /// releasing the inspected draft; the owner checks it again at release.
    pub fn validate_draft(
        &mut self,
        sku: &str,
        revision: &str,
    ) -> Result<ValidationReport, Error<E>> {
        let path = Self::bom_path(sku, revision)?;
        self.json(Method::Post, format!("{path}/validate"), None::<&()>, 200)
    }

    /// Release once at the expected version. After an uncertain reply,
    /// read the revision to reconcile the outcome before issuing a write.
    pub fn release(
        &mut self,
        sku: &str,
        revision: &str,
        version: VersionToken,
    ) -> Result<BomDetail, Error<E>> {
        let path = Self::bom_path(sku, revision)?;
        let detail = self.json(Method::Post, format!("{path}/release"), Some(&version), 200)?;
        Self::check_pin(&detail, sku, revision)?;
        Self::check_change(&detail, BomStatus::Released, version.expected_version)?;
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
        let expected = match query.view.unwrap_or(ExplosionView::Full) {
            ExplosionView::Full => (true, true, true),
            ExplosionView::Tree => (true, false, false),
            ExplosionView::Summary => (false, true, true),
        };
        if result.root.assembly.sku != query.sku
            || query
                .revision
                .as_ref()
                .is_some_and(|revision| *revision != result.root.assembly.revision)
            || result.quantity.get() != query.quantity.map_or(1, crate::WholeEa::get)
            || result.as_of != query.as_of
            || (
                result.tree.is_some(),
                result.materials.is_some(),
                result.assemblies.is_some(),
            ) != expected
            || result.depth > 16
            || result.edges > 1024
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
            || page.as_of != query.as_of
            || page.complete != page.incomplete_reason.is_none()
            || page
                .incomplete_reason
                .as_ref()
                .is_some_and(String::is_empty)
            || page.items.len() > query.limit.unwrap_or(25) as usize
            || page
                .items
                .windows(2)
                .any(|items| items[0].cursor() >= items[1].cursor())
            || page.items.first().is_some_and(|item| {
                query
                    .after
                    .as_deref()
                    .is_some_and(|after| item.cursor() <= after)
            })
            || page
                .next_after
                .as_deref()
                .is_some_and(|next| page.items.last().map(WhereUsedItem::cursor) != Some(next))
            || !page.items.iter().all(|item| {
                !item.cursor().is_empty()
                    && matches!(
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

    fn line_path(sku: &str, revision: &str, component: &str) -> Result<String, Error<E>> {
        let path = Self::bom_path(sku, revision)?;
        check_sku(component).map_err(Error::InvalidInput)?;
        Ok(format!("{path}/lines/{component}"))
    }

    fn check_pin(detail: &BomDetail, sku: &str, revision: &str) -> Result<(), Error<E>> {
        if detail.summary.sku != sku || detail.summary.revision != revision {
            return Err(Error::InvalidResponse);
        }
        Ok(())
    }

    fn check_change(
        detail: &BomDetail,
        status: BomStatus,
        expected_version: NonZeroU64,
    ) -> Result<(), Error<E>> {
        Self::check_state(detail, status, expected_version.get().checked_add(1))
    }

    fn check_state(
        detail: &BomDetail,
        status: BomStatus,
        version: Option<u64>,
    ) -> Result<(), Error<E>> {
        if detail.summary.status != status || Some(detail.summary.version) != version {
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
        if response.body.len() > MAX_RESPONSE_BYTES {
            return Err(Error::ResponseTooLarge);
        }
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
