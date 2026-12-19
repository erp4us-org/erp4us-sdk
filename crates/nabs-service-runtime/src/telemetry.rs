//! Optional JSON tracing setup for service entry points.

use thiserror::Error;

/// The process-wide subscriber could not be installed.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[error("could not initialize JSON tracing")]
pub struct InitError;

/// Install a JSON subscriber on stderr. Call once at startup.
///
/// This configures formatting; emit only allowlisted diagnostic fields. It does not
/// sanitize events produced by the service or by other dependencies.
pub fn init_json() -> Result<(), InitError> {
    tracing_subscriber::fmt()
        .json()
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(|_| InitError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_install_is_an_error_not_a_panic() {
        assert_eq!(init_json(), Ok(()));
        assert_eq!(init_json(), Err(InitError));
    }
}
