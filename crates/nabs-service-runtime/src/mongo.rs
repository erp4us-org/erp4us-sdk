//! MongoDB client bootstrap, read-only readiness and bounded shutdown.

use mongodb::{Client, Database, bson::doc, error::ErrorKind};
use std::time::Duration;
use thiserror::Error;
use tokio::{sync::Mutex, task::JoinHandle, time::timeout};

/// Safe error categories. Driver errors may contain connection details and are discarded.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum MongoError {
    #[error("invalid MongoDB client configuration")]
    InvalidConfiguration,
    #[error("could not initialize the MongoDB client")]
    OpenFailed,
    #[error("MongoDB client initialization timed out")]
    OpenTimedOut,
    #[error("MongoDB ping failed")]
    PingFailed,
    #[error("MongoDB shutdown timed out")]
    ShutdownTimedOut,
    #[error("MongoDB shutdown failed")]
    ShutdownFailed,
}

/// Open a reusable client with an initialization deadline, including any URI DNS lookup.
///
/// The driver retains the URI's topology, TLS, credentials and timeout options. It connects
/// lazily, so opening the client does not establish database readiness.
pub async fn open_client(uri: &str, deadline: Duration) -> Result<Client, MongoError> {
    if deadline.is_zero() {
        return Err(MongoError::OpenTimedOut);
    }
    timeout(deadline, Client::with_uri_str(uri))
        .await
        .map_err(|_| MongoError::OpenTimedOut)?
        .map_err(|error| match error.kind.as_ref() {
            ErrorKind::InvalidArgument { .. } | ErrorKind::InvalidTlsConfig { .. } => {
                MongoError::InvalidConfiguration
            }
            _ => MongoError::OpenFailed,
        })
}

/// One shared ping probe per service database. Pinging proves server responsiveness;
/// the owner must check any additional initialization or role-specific requirements.
pub struct Ping {
    database: Database,
    in_flight: Mutex<Option<JoinHandle<Result<(), MongoError>>>>,
}

impl Ping {
    pub fn new(database: Database) -> Self {
        Self {
            database,
            in_flight: Mutex::new(None),
        }
    }

    /// Run a ping without caching past results. Safe to use with a caller deadline.
    ///
    /// If the caller stops waiting, retain at most one outstanding driver operation and let
    /// it finish; MongoDB driver futures should not be cancelled mid-operation.
    pub async fn check(&self) -> Result<(), MongoError> {
        let mut in_flight = self.in_flight.lock().await;
        if in_flight.as_ref().is_some_and(JoinHandle::is_finished) {
            *in_flight = None;
        }
        let task = in_flight.get_or_insert_with(|| {
            let database = self.database.clone();
            tokio::spawn(async move {
                database
                    .run_command(doc! { "ping": 1 })
                    .await
                    .map(|_| ())
                    .map_err(|_| MongoError::PingFailed)
            })
        });
        let result = task.await;
        *in_flight = None;
        result.unwrap_or(Err(MongoError::PingFailed))
    }
}

/// Wait for client shutdown after the owner has stopped work and dropped cursors and sessions.
///
/// If the wait times out, driver cleanup continues for as long as the runtime stays alive.
pub async fn shutdown(client: Client, deadline: Duration) -> Result<(), MongoError> {
    let task = tokio::spawn(async move { client.shutdown().await });
    timeout(deadline, task)
        .await
        .map_err(|_| MongoError::ShutdownTimedOut)?
        .map_err(|_| MongoError::ShutdownFailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[tokio::test]
    async fn malformed_uri_error_does_not_expose_input_or_driver_error() {
        let Err(error) = open_client(
            "wrong-scheme://fixture-user:fixture-password@127.0.0.1",
            Duration::from_secs(1),
        )
        .await
        else {
            panic!("invalid URI was accepted");
        };
        assert_eq!(error, MongoError::InvalidConfiguration);
        assert_eq!(error.to_string(), "invalid MongoDB client configuration");
        assert_eq!(format!("{error:?}"), "InvalidConfiguration");
        assert!(error.source().is_none());
    }
}
