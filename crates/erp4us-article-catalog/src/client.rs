use crate::{
    ArticleDetail, ArticleManagement, BROWSE_PATH, Browse, BrowsePage, CATALOG_PATH, CatalogPage,
    CatalogRequest, ClassifiedBrowse, ClassifiedPage, ClassifiedSearch, ClassifiedSearchPage,
    ContinuationScope, ImageHttp, InitialLifecycle, LifecycleChange, ManagementHistory,
    ManagementHistoryRequest, OwnerError, PolicyChange, REGISTER_PATH, RegisterArticle,
    RenameArticle, SEARCH_PAGE_PATH, SEARCH_PATH, Search, SearchPage, SearchPageRequest,
    SearchResults, ValidationError, article_path, valid_sku,
};
use erp4us_owner_http::{self as http, ExchangeError, ScopedTransport};
use serde::{Serialize, de::DeserializeOwned};
use std::{fmt, ops::Deref};
use uuid::Uuid;

pub use erp4us_owner_http::{Method, Response, Scope};

mod images;
mod substitutions;

/// An SDK-built Article request. Image-aware adapters must inspect
/// [`Self::image_http`] before sending the request.
#[derive(Debug, Serialize)]
pub struct Request {
    #[serde(flatten)]
    http: http::Request,
    #[serde(skip_serializing_if = "Option::is_none")]
    opt_in_header: Option<(&'static str, &'static str)>,
    #[serde(skip)]
    image_http: Option<ImageHttp>,
}

impl Request {
    /// Path, JSON body and query data. For an [`ImageHttp::Delete`] request,
    /// send DELETE instead of the GET used to encode its query parameters.
    pub fn http(&self) -> &http::Request {
        &self.http
    }

    pub fn opt_in_header(&self) -> Option<(&'static str, &'static str)> {
        self.opt_in_header
    }

    /// In-process adapter instructions, intentionally absent from Serde output.
    pub fn image_http(&self) -> Option<&ImageHttp> {
        self.image_http.as_ref()
    }
}

#[non_exhaustive]
pub enum ClientError<E> {
    Owner(OwnerError),
    Transport(E),
    Encode,
    InvalidResponse,
    InvalidPosition,
    InvalidRequest(ValidationError),
    ScopeMismatch,
    UnboundContinuation,
    ImageHttpUnsupported,
}

impl<E> fmt::Display for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owner(error) => error.fmt(formatter),
            Self::Transport(_) => formatter.write_str("Article transport failed"),
            Self::Encode => formatter.write_str("could not encode Article request"),
            Self::InvalidResponse => formatter.write_str("invalid Article owner response"),
            Self::InvalidPosition => ValidationError::Position.fmt(formatter),
            Self::InvalidRequest(error) => error.fmt(formatter),
            Self::ScopeMismatch => formatter.write_str("Article operation has a different scope"),
            Self::UnboundContinuation => formatter.write_str("Article continuation has no scope"),
            Self::ImageHttpUnsupported => {
                formatter.write_str("Article adapter has not opted into image HTTP")
            }
        }
    }
}

impl<E> fmt::Debug for ClientError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for ClientError<E> {}

#[non_exhaustive]
pub enum WriteError<E> {
    /// Local error, before invoking the adapter.
    NotSent(ClientError<E>),
    /// An explicit owner rejection. After a conflict, read back before editing.
    Rejected(OwnerError),
    /// The caller cannot establish the outcome from this exchange. Reconcile
    /// with a fresh scoped read before deciding on any further write.
    Uncertain(ClientError<E>),
}

impl<E> fmt::Display for WriteError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSent(error) => write!(formatter, "Article write not sent: {error}"),
            Self::Rejected(error) => error.fmt(formatter),
            Self::Uncertain(error) => write!(formatter, "Article write outcome uncertain: {error}"),
        }
    }
}

impl<E> fmt::Debug for WriteError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl<E> std::error::Error for WriteError<E> {}

#[derive(Debug)]
pub struct Page<P, R> {
    pub page: P,
    /// Continue with the same scope and request settings. `None` ends paging,
    /// even if an older classified-search owner reports truncation.
    pub next: Option<R>,
}

#[derive(Debug)]
pub struct Registration {
    pub detail: ArticleDetail,
    /// Validated relative detail path. The client never follows it.
    pub location: String,
}

/// An owner read or acknowledgement bound to the client's selected scope.
/// The contained snapshot is read-only so an edit cannot be retargeted.
#[derive(Clone, Debug)]
pub struct Scoped<R> {
    scope: Scope,
    value: R,
}

impl<R> Scoped<R> {
    pub fn scope(&self) -> Scope {
        self.scope
    }
}

impl<R> Deref for Scoped<R> {
    type Target = R;

    fn deref(&self) -> &R {
        &self.value
    }
}

/// A Master Data client using a caller-supplied scoped transport. The adapter
/// selects a trusted owner endpoint, supplies identity and both scope headers,
/// URL-encodes the query once, sends JSON bodies, and applies the optional
/// classification header to this operation only. Use bounded deadlines and
/// response sizes, without redirects, caching or automatic write retries.
pub struct Client<T> {
    transport: ScopedTransport<T, Request>,
    image_http: bool,
}

impl<T, E> Client<T>
where
    T: FnMut(Scope, Request) -> Result<Response, E>,
{
    pub fn new(scope: Scope, send: T) -> Self {
        Self::with_transport(ScopedTransport::with_requests(scope, send))
    }

    pub fn with_transport(transport: ScopedTransport<T, Request>) -> Self {
        Self {
            transport,
            image_http: false,
        }
    }

    /// Opt in after implementing all [`ImageHttp`] instructions in the same
    /// authenticated adapter. JSON-only adapters can still list and edit
    /// metadata, reorder images and make an image primary.
    #[must_use]
    pub fn with_image_http(mut self) -> Self {
        self.image_http = true;
        self
    }

    pub fn scope(&self) -> Scope {
        self.transport.scope()
    }

    pub fn browse(&mut self, browse: &Browse) -> Result<Page<BrowsePage, Browse>, ClientError<E>> {
        self.check_continuation(browse.continuation)?;
        let page = self.read(Method::Get, BROWSE_PATH.into(), Some(browse), None)?;
        self.page(
            page,
            |page| browse.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn search(&mut self, search: &Search) -> Result<SearchResults, ClientError<E>> {
        self.read(Method::Post, SEARCH_PATH.into(), Some(search), None)
    }

    pub fn search_page(
        &mut self,
        search: &SearchPageRequest,
    ) -> Result<Page<SearchPage, SearchPageRequest>, ClientError<E>> {
        self.check_continuation(search.continuation)?;
        let page = self.read(Method::Post, SEARCH_PAGE_PATH.into(), Some(search), None)?;
        self.page(
            page,
            |page| search.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn classified_browse(
        &mut self,
        browse: &ClassifiedBrowse,
    ) -> Result<Page<ClassifiedPage, ClassifiedBrowse>, ClientError<E>> {
        self.check_continuation(browse.continuation)?;
        let page = self.read(
            Method::Get,
            browse.path(),
            Some(browse.query()),
            browse.opt_in_header(),
        )?;
        self.page(
            page,
            |page| browse.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn classified_search(
        &mut self,
        search: &ClassifiedSearch,
    ) -> Result<Page<ClassifiedSearchPage, ClassifiedSearch>, ClientError<E>> {
        self.check_continuation(search.continuation)?;
        let page = self.read(
            Method::Post,
            search.path(),
            Some(search),
            search.opt_in_header(),
        )?;
        self.page(
            page,
            |page| search.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn catalog(
        &mut self,
        request: &CatalogRequest,
    ) -> Result<Page<CatalogPage, CatalogRequest>, ClientError<E>> {
        self.check_continuation(request.continuation)?;
        let page = self.read(
            Method::Post,
            CATALOG_PATH.into(),
            Some(request),
            request.opt_in_header(),
        )?;
        self.page(
            page,
            |page| request.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn management(&mut self, id: Uuid) -> Result<Scoped<ArticleManagement>, ClientError<E>> {
        let facts: ArticleManagement = self.read(
            Method::Get,
            format!("{}/management", article_path(id)),
            None::<&()>,
            None,
        )?;
        if facts.article_id != id || facts.article_revision == 0 {
            return Err(ClientError::InvalidResponse);
        }
        Ok(self.scoped(facts))
    }

    pub fn management_history(
        &mut self,
        request: &ManagementHistoryRequest,
    ) -> Result<Page<ManagementHistory, ManagementHistoryRequest>, ClientError<E>> {
        self.check_continuation(request.continuation)?;
        let page = self.read(
            Method::Get,
            format!("{}/management-history", article_path(request.article_id)),
            Some(request),
            None,
        )?;
        self.page(
            page,
            |page| request.next(page),
            |next| &mut next.continuation,
        )
    }

    pub fn change_lifecycle(
        &mut self,
        current: &Scoped<ArticleManagement>,
        change: &LifecycleChange,
    ) -> Result<Scoped<ArticleManagement>, WriteError<E>> {
        let updated = self.write_management(current, "change-lifecycle", change)?;
        if updated.facts.lifecycle != change.lifecycle {
            return Err(WriteError::Uncertain(ClientError::InvalidResponse));
        }
        Ok(updated)
    }

    pub fn set_policy(
        &mut self,
        current: &Scoped<ArticleManagement>,
        change: &PolicyChange,
    ) -> Result<Scoped<ArticleManagement>, WriteError<E>> {
        let updated = self.write_management(current, "set-policy", change)?;
        if updated.facts.standard_kind != change.standard_kind
            || updated.facts.preferred != change.preferred
        {
            return Err(WriteError::Uncertain(ClientError::InvalidResponse));
        }
        Ok(updated)
    }

    fn write_management(
        &mut self,
        current: &Scoped<ArticleManagement>,
        operation: &str,
        change: &impl Serialize,
    ) -> Result<Scoped<ArticleManagement>, WriteError<E>> {
        self.check_scope(current.scope())
            .map_err(WriteError::NotSent)?;
        let next = next_revision(current.article_revision)?;
        #[derive(Serialize)]
        struct Command<C> {
            expected_revision: u32,
            #[serde(flatten)]
            change: C,
        }
        let updated: ArticleManagement = self.write_json(
            Method::Post,
            format!("{}/{operation}", article_path(current.article_id)),
            &Command {
                expected_revision: current.article_revision,
                change,
            },
            200,
        )?;
        if updated.article_id != current.article_id || updated.article_revision != next {
            return Err(WriteError::Uncertain(ClientError::InvalidResponse));
        }
        Ok(self.scoped(updated))
    }

    pub fn detail(&mut self, id: Uuid) -> Result<ArticleDetail, ClientError<E>> {
        let detail: ArticleDetail = self.read(Method::Get, article_path(id), None::<&()>, None)?;
        self.check_detail(&detail)?;
        if detail.article.id != id {
            return Err(ClientError::InvalidResponse);
        }
        Ok(detail)
    }

    /// Case-sensitive lookup for reconciling an uncertain registration.
    /// Finding the SKU establishes current state, not which request created it.
    pub fn find_by_sku(&mut self, sku: &str) -> Result<ArticleDetail, ClientError<E>> {
        if !valid_sku(sku) {
            return Err(ClientError::InvalidRequest(ValidationError::Sku));
        }
        #[derive(Serialize)]
        struct SkuQuery<'a> {
            sku: &'a str,
        }
        let detail: ArticleDetail = self.read(
            Method::Get,
            "/v1/articles:find-by-sku".into(),
            Some(&SkuQuery { sku }),
            None,
        )?;
        self.check_detail(&detail)?;
        if detail.article.sku != sku {
            return Err(ClientError::InvalidResponse);
        }
        Ok(detail)
    }

    pub fn register(&mut self, command: &RegisterArticle) -> Result<Registration, WriteError<E>> {
        self.register_payload(command, command)
    }

    pub fn register_with_lifecycle(
        &mut self,
        command: &RegisterArticle,
        lifecycle: InitialLifecycle,
    ) -> Result<Registration, WriteError<E>> {
        #[derive(Serialize)]
        struct Command<'a> {
            #[serde(flatten)]
            article: &'a RegisterArticle,
            lifecycle: InitialLifecycle,
        }
        self.register_payload(
            command,
            &Command {
                article: command,
                lifecycle,
            },
        )
    }

    fn register_payload(
        &mut self,
        command: &RegisterArticle,
        payload: &impl Serialize,
    ) -> Result<Registration, WriteError<E>> {
        let response = self.write(Method::Post, REGISTER_PATH.into(), payload, 201)?;
        let detail = self.write_detail(&response)?;
        let location = article_path(detail.article.id);
        if response.location.as_deref() != Some(location.as_str())
            || detail.article.sku != command.sku
            || detail.article.name != command.name
            || detail.article.revision != 1
        {
            return Err(WriteError::Uncertain(ClientError::InvalidResponse));
        }
        Ok(Registration { detail, location })
    }

    /// Send exactly one rename using the detail's scope and expected revision.
    /// On success the body acknowledges the write. Use `readback` for a fresh
    /// observation or `detail` to reconcile a conflict or uncertain outcome.
    pub fn rename(&mut self, command: &RenameArticle) -> Result<ArticleDetail, WriteError<E>> {
        self.check_scope(command.scope)
            .map_err(WriteError::NotSent)?;
        let response = self.write(Method::Post, command.path(), command, 200)?;
        let detail = self.write_detail(&response)?;
        if detail.article.id != command.id
            || detail.article.sku != command.sku
            || detail.article.name != command.name
            || detail.article.revision != command.expected_revision + 1
        {
            return Err(WriteError::Uncertain(ClientError::InvalidResponse));
        }
        Ok(detail)
    }

    /// Fresh scoped GET after a successful write. A newer revision is valid
    /// and may show another edit. A failed read does not undo the acknowledged
    /// write; retain that acknowledgement and retry only the read if needed.
    pub fn readback(&mut self, written: &ArticleDetail) -> Result<ArticleDetail, ClientError<E>> {
        self.check_scope(written.scope())?;
        let latest = self.detail(written.article.id)?;
        if latest.article.sku != written.article.sku
            || latest.article.revision < written.article.revision
            || (latest.article.revision == written.article.revision && latest != *written)
        {
            return Err(ClientError::InvalidResponse);
        }
        Ok(latest)
    }

    fn page<P, R>(
        &self,
        page: P,
        next: impl FnOnce(&P) -> Result<Option<R>, ValidationError>,
        continuation: impl FnOnce(&mut R) -> &mut ContinuationScope,
    ) -> Result<Page<P, R>, ClientError<E>> {
        // The existing builders perform the owner-specific cursor checks.
        let mut next = next(&page).map_err(|_| ClientError::InvalidPosition)?;
        if let Some(request) = &mut next {
            *continuation(request) = ContinuationScope::Bound(self.scope());
        }
        Ok(Page { page, next })
    }

    fn check_continuation(&self, continuation: ContinuationScope) -> Result<(), ClientError<E>> {
        match continuation {
            ContinuationScope::FirstPage => Ok(()),
            ContinuationScope::Unbound => Err(ClientError::UnboundContinuation),
            ContinuationScope::Bound(scope) => self.check_scope(scope),
        }
    }

    fn check_scope(&self, scope: Scope) -> Result<(), ClientError<E>> {
        if scope != self.scope() {
            return Err(ClientError::ScopeMismatch);
        }
        Ok(())
    }

    fn scoped<R>(&self, value: R) -> Scoped<R> {
        Scoped {
            value,
            scope: self.scope(),
        }
    }

    fn check_detail(&self, detail: &ArticleDetail) -> Result<(), ClientError<E>> {
        self.check_scope(detail.scope())?;
        if detail.schema_version != 1 || detail.article.revision == 0 {
            return Err(ClientError::InvalidResponse);
        }
        Ok(())
    }

    fn read<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: Option<&impl Serialize>,
        opt_in_header: Option<(&'static str, &'static str)>,
    ) -> Result<R, ClientError<E>> {
        let http = http::Request::encode(method, path, payload).map_err(|_| ClientError::Encode)?;
        self.exchange(
            Request {
                http,
                opt_in_header,
                image_http: None,
            },
            200,
        )?
        .decode()
        .map_err(|_| ClientError::InvalidResponse)
    }

    fn write(
        &mut self,
        method: Method,
        path: String,
        payload: &impl Serialize,
        status: u16,
    ) -> Result<Response, WriteError<E>> {
        let http = http::Request::encode(method, path, Some(payload))
            .map_err(|_| WriteError::NotSent(ClientError::Encode))?;
        self.send_write(
            Request {
                http,
                opt_in_header: None,
                image_http: None,
            },
            status,
        )
    }

    fn send_write(&mut self, request: Request, status: u16) -> Result<Response, WriteError<E>> {
        self.exchange(request, status).map_err(|error| match error {
            ClientError::Owner(
                owner @ (OwnerError::MalformedRequest
                | OwnerError::Unauthorized
                | OwnerError::Forbidden
                | OwnerError::NotFound
                | OwnerError::Conflict
                | OwnerError::PayloadTooLarge
                | OwnerError::UnsupportedMediaType
                | OwnerError::Validation),
            ) => WriteError::Rejected(owner),
            error => WriteError::Uncertain(error),
        })
    }

    fn write_json<R: DeserializeOwned>(
        &mut self,
        method: Method,
        path: String,
        payload: &impl Serialize,
        status: u16,
    ) -> Result<R, WriteError<E>> {
        self.write(method, path, payload, status)?
            .decode()
            .map_err(|_| WriteError::Uncertain(ClientError::InvalidResponse))
    }

    fn write_detail(&self, response: &Response) -> Result<ArticleDetail, WriteError<E>> {
        let detail = response
            .decode()
            .map_err(|_| WriteError::Uncertain(ClientError::InvalidResponse))?;
        self.check_detail(&detail).map_err(WriteError::Uncertain)?;
        Ok(detail)
    }

    fn exchange(&mut self, request: Request, status: u16) -> Result<Response, ClientError<E>> {
        http::exchange(|| self.transport.send(request), &[status]).map_err(|error| match error {
            ExchangeError::Status(status) => ClientError::Owner(OwnerError::from_status(status)),
            ExchangeError::Transport(error) => ClientError::Transport(error),
        })
    }
}

fn next_revision<E>(current: u32) -> Result<u32, WriteError<E>> {
    current
        .checked_add(1)
        .ok_or(WriteError::NotSent(ClientError::InvalidRequest(
            ValidationError::Revision,
        )))
}
