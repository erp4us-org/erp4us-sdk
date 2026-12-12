use crate::{Details, Notification, Producer};
use erp4us_identity::Scope as IdentityScope;
use erp4us_messaging::{
    Actor, Contract, Envelope, Error as WireError, HeaderMap, JetStream, PublishAck, Scope,
    StreamMessage, Version,
};
use std::marker::PhantomData;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

const MAX_BODY_BYTES: usize = 7 * 1024;
const V1: Version = Version::new(1, 0, 0);

/// Categories safe to report without input bytes or broker error details.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid notification binding")]
    InvalidBinding,
    #[error("notification scope denied")]
    ScopeDenied,
    #[error("notification producer denied")]
    ProducerDenied,
    #[error("invalid notification correlation")]
    InvalidCorrelation,
    #[error("invalid notification envelope, headers or payload")]
    InvalidWire,
    #[error("unsupported notification protocol version")]
    UnsupportedProtocol,
    #[error("unsupported notification schema version")]
    UnsupportedSchema,
    #[error("notification body exceeds the allowed size")]
    BodyTooLarge,
    #[error("notification publication was not confirmed")]
    UnconfirmedPublication,
}

impl From<WireError> for Error {
    fn from(error: WireError) -> Self {
        match error {
            WireError::UnsupportedProtocol => Self::UnsupportedProtocol,
            WireError::UnsupportedSchema => Self::UnsupportedSchema,
            _ => Self::InvalidWire,
        }
    }
}

pub enum Correlation {
    Root,
    /// IDs from the already validated triggering fact.
    CausedBy {
        correlation_id: Uuid,
        message_id: Uuid,
    },
}

/// Local policy for one authorized tenant, organization and service actor.
///
/// The owner resolves the service grant from trusted configuration or verified
/// identity. On receive, broker ACLs/account isolation independently establish
/// who can publish to the exact subject. This guard checks claims against that
/// binding; a NATS message does not carry an authenticated principal.
pub struct Binding<P> {
    service_scope: IdentityScope,
    subject: String,
    source: String,
    producer: PhantomData<fn() -> P>,
}

impl<P: Producer> Binding<P> {
    /// `service_scope.actor` is the producer's service UUID. Never pass selectors
    /// or actor IDs taken from an unverified request, envelope or manifest.
    pub fn new(service_scope: IdentityScope) -> Result<Self, Error> {
        if service_scope.organization.is_nil() || service_scope.actor.is_nil() {
            return Err(Error::InvalidBinding);
        }
        let subject = Notification::<P>::ROUTE
            .subject(V1.major, Scope::Tenant(service_scope.tenant), V1.major)
            .map_err(|_| Error::InvalidBinding)?;
        Ok(Self {
            service_scope,
            subject,
            source: format!("erp4us.{}", P::DOMAIN),
            producer: PhantomData,
        })
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Prepare a fact for the committed owner record in this binding's scope.
    /// Persist the result once; retries reuse its IDs, timestamp and content.
    pub fn prepare(
        &self,
        details: Details,
        occurred_at: OffsetDateTime,
        service_version: Version,
        correlation: Correlation,
    ) -> Result<Envelope<Notification<P>>, Error> {
        let message_id = Uuid::new_v4();
        let (correlation_id, causation_id) = match correlation {
            Correlation::Root => (message_id, None),
            Correlation::CausedBy {
                correlation_id,
                message_id,
            } => (correlation_id, Some(message_id)),
        };
        let envelope = Envelope {
            message_id,
            message_type: self.subject.clone(),
            protocol_version: V1,
            schema_version: V1,
            service_version,
            timestamp: occurred_at
                .format(&Rfc3339)
                .map_err(|_| Error::InvalidWire)?,
            source_service: self.source.clone(),
            tenant_id: Some(self.service_scope.tenant),
            organization_id: Some(self.service_scope.organization),
            actor: Some(Actor {
                id: self.service_scope.actor.to_string(),
                kind: "service".into(),
            }),
            correlation_id,
            causation_id,
            traceparent: None,
            tracestate: None,
            payload: Notification(details, PhantomData),
        };
        self.check_for_send(&envelope)?;
        Ok(envelope)
    }

    /// Validate a delivery before any effect. Error strings and Debug are redacted.
    pub fn decode(
        &self,
        subject: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Envelope<Notification<P>>, Error> {
        check_size(body.len())?;
        let envelope = Envelope::decode(subject, headers, body)?;
        self.check_binding(&envelope)?;
        Ok(envelope)
    }

    /// Use the provisioned JetStream connection selected for this binding.
    pub async fn publish(
        &self,
        jetstream: &JetStream,
        envelope: &Envelope<Notification<P>>,
    ) -> Result<PublishAck, Error> {
        self.check_for_send(envelope)?;
        jetstream
            .publish(envelope)
            .await
            .map_err(|_| Error::UnconfirmedPublication)
    }

    /// After operator authorization and lookup of the original stream record,
    /// recheck the binding and reuse the protocol's native replay behavior.
    pub async fn replay(
        &self,
        jetstream: &JetStream,
        original: &StreamMessage,
    ) -> Result<PublishAck, Error> {
        self.decode(
            original.subject.as_str(),
            &original.headers,
            &original.payload,
        )?;
        if original.sequence == 0 {
            return Err(Error::InvalidWire);
        }
        jetstream
            .replay::<Notification<P>>(original)
            .await
            .map_err(|_| Error::UnconfirmedPublication)
    }

    fn check_for_send(&self, envelope: &Envelope<Notification<P>>) -> Result<(), Error> {
        self.check_binding(envelope)?;
        envelope.validate()?;
        check_size(
            serde_json::to_vec(envelope)
                .map_err(|_| Error::InvalidWire)?
                .len(),
        )
    }

    fn check_binding(&self, envelope: &Envelope<Notification<P>>) -> Result<(), Error> {
        if envelope.tenant_id != Some(self.service_scope.tenant)
            || envelope.organization_id != Some(self.service_scope.organization)
        {
            return Err(Error::ScopeDenied);
        }
        if envelope.source_service != self.source
            || !envelope.actor.as_ref().is_some_and(|actor| {
                actor.kind == "service" && actor.id == self.service_scope.actor.to_string()
            })
        {
            return Err(Error::ProducerDenied);
        }
        match envelope.causation_id {
            None if envelope.correlation_id == envelope.message_id => {}
            Some(cause)
                if cause != envelope.message_id
                    && envelope.correlation_id != envelope.message_id => {}
            _ => return Err(Error::InvalidCorrelation),
        }
        if envelope.tracestate.is_some() {
            return Err(Error::InvalidWire);
        }
        Ok(())
    }
}

fn check_size(size: usize) -> Result<(), Error> {
    if size > MAX_BODY_BYTES {
        return Err(Error::BodyTooLarge);
    }
    Ok(())
}
