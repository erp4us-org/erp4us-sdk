use crate::{Error, HeaderValue, Peer, Reference, Scope, valid_code};
use erp4us_owner_http::{Method, Request};
use uuid::Uuid;

/// A current owner decision about one reference in the verified actor's scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnerDecision {
    Allowed,
    /// Do not distinguish denied references from absent ones.
    Hidden,
    Unavailable,
}

/// Status-only HTTP adapter for one configured kind in a Documents owner.
///
/// The caller supplies the original verified bearer and its selected scope.
/// The entity owner still verifies its own grants. This adapter does not grant
/// Documents permissions, cache decisions or authorize a later request.
pub struct ReferenceOwner<'a> {
    peer: &'a Peer,
    kind: &'a str,
    read_path: &'a str,
    attach_path: Option<&'a str>,
}

impl<'a> ReferenceOwner<'a> {
    /// Use trusted configuration and the owner's published GET routes. Each
    /// template starts with `/v1/` and contains one `{id}` segment. Attach
    /// requires a separate, explicitly published route; omission is read-only.
    pub fn new(
        peer: &'a Peer,
        kind: &'a str,
        read_path: &'a str,
        attach_path: Option<&'a str>,
    ) -> Result<Self, Error> {
        if !valid_code(kind, 32)
            || !valid_path(read_path)
            || attach_path.is_some_and(|path| path == read_path || !valid_path(path))
        {
            return Err(Error::InvalidRequest);
        }
        Ok(Self {
            peer,
            kind,
            read_path,
            attach_path,
        })
    }

    pub async fn check_read(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        reference: &Reference,
    ) -> OwnerDecision {
        if reference.kind != self.kind || reference.id.is_nil() {
            return OwnerDecision::Hidden;
        }
        self.check(bearer, scope, self.read_path, reference.id, 200)
            .await
    }

    /// Check both read and attach in order. A successful read alone never
    /// allows attachment.
    pub async fn check_attach(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        reference: &Reference,
    ) -> OwnerDecision {
        let Some(path) = self.attach_path else {
            return OwnerDecision::Hidden;
        };
        match self.check_read(bearer, scope, reference).await {
            OwnerDecision::Allowed => self.check(bearer, scope, path, reference.id, 204).await,
            decision => decision,
        }
    }

    async fn check(
        &self,
        bearer: &HeaderValue,
        scope: Scope,
        template: &str,
        id: Uuid,
        success: u16,
    ) -> OwnerDecision {
        let request = Request {
            method: Method::Get,
            path: template.replace("{id}", &id.to_string()),
            query: None,
            body: None,
        };
        match self
            .peer
            .send(bearer, scope, request, 0, &[])
            .await
            .map(|response| response.response.status)
        {
            Ok(status) if status == success => OwnerDecision::Allowed,
            Ok(401 | 403 | 404) => OwnerDecision::Hidden,
            _ => OwnerDecision::Unavailable,
        }
    }
}

fn valid_path(path: &str) -> bool {
    let Some(suffix) = path.strip_prefix("/v1/") else {
        return false;
    };
    let mut segments = suffix.split('/');
    segments
        .clone()
        .filter(|segment| *segment == "{id}")
        .count()
        == 1
        && segments.all(|segment| {
            segment == "{id}"
                || (!segment.is_empty()
                    && segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)))
        })
}
