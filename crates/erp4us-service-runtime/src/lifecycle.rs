//! Coordinate startup, live dependency probes, and graceful shutdown.

use std::time::Duration;
use thiserror::Error;
use tokio::{signal, sync::watch, time::timeout};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Running,
    Stopping,
}

/// A shared lifecycle for one service process, initially unready.
#[derive(Clone)]
pub struct Lifecycle(watch::Sender<Phase>);

impl Default for Lifecycle {
    fn default() -> Self {
        Self(watch::channel(Phase::Starting).0)
    }
}

impl Lifecycle {
    /// Call after the owner has finished initialization. Returns false if already started or stopping.
    pub fn mark_started(&self) -> bool {
        self.0.send_if_modified(|phase| {
            if *phase != Phase::Starting {
                return false;
            }
            *phase = Phase::Running;
            true
        })
    }

    /// Make the service unready and notify all shutdown waiters, including late arrivals.
    pub fn begin_shutdown(&self) {
        self.0.send_if_modified(|phase| {
            if *phase == Phase::Stopping {
                return false;
            }
            *phase = Phase::Stopping;
            true
        });
    }

    /// Wait until shutdown begins. May be used as an HTTP server's graceful shutdown trigger.
    pub async fn stopping(&self) {
        // The sender remains alive for the lifetime of this borrow.
        let _ = self
            .0
            .subscribe()
            .wait_for(|phase| *phase == Phase::Stopping)
            .await;
    }

    /// Run a fresh, read-only probe of all dependencies required by this service role.
    ///
    /// The caller sets one deadline for the entire check. A zero deadline is an immediate
    /// timeout. Shutdown cancels pending probes. Dependency errors are reduced to a category;
    /// keep the probe cancellation-safe and free of side effects.
    pub async fn readiness<E>(
        &self,
        deadline: Duration,
        check: impl AsyncFnOnce() -> Result<(), E>,
    ) -> Result<(), ReadinessError> {
        match *self.0.borrow() {
            Phase::Starting => return Err(ReadinessError::Starting),
            Phase::Stopping => return Err(ReadinessError::Stopping),
            Phase::Running => {}
        }
        if deadline.is_zero() {
            return Err(ReadinessError::TimedOut);
        }
        let result = tokio::select! {
            biased;
            () = self.stopping() => return Err(ReadinessError::Stopping),
            result = timeout(deadline, async { check().await }) => result,
        };
        if *self.0.borrow() == Phase::Stopping {
            return Err(ReadinessError::Stopping);
        }
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(ReadinessError::Unavailable),
            Err(_) => Err(ReadinessError::TimedOut),
        }
    }
}

/// Safe readiness outcomes for status mapping or structured diagnostics.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum ReadinessError {
    #[error("service is starting")]
    Starting,
    #[error("service is stopping")]
    Stopping,
    #[error("a required dependency is unavailable")]
    Unavailable,
    #[error("readiness check timed out")]
    TimedOut,
}

/// A process shutdown source. Install once from within a Tokio runtime, before serving.
pub struct ShutdownSignal {
    #[cfg(unix)]
    interrupt: signal::unix::Signal,
    #[cfg(unix)]
    terminate: signal::unix::Signal,
    #[cfg(windows)]
    interrupt: signal::windows::CtrlC,
}

impl ShutdownSignal {
    /// Register SIGINT and SIGTERM on Unix or Ctrl-C on Windows.
    pub fn install() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use signal::unix::{SignalKind, signal};
            Ok(Self {
                interrupt: signal(SignalKind::interrupt())?,
                terminate: signal(SignalKind::terminate())?,
            })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                interrupt: signal::windows::ctrl_c()?,
            })
        }
    }

    /// Wait for a signal. Then let the service stop accepting work and drain what it owns.
    pub async fn recv(mut self) {
        #[cfg(unix)]
        tokio::select! {
            _ = self.interrupt.recv() => {},
            _ = self.terminate.recv() => {},
        }
        #[cfg(windows)]
        let _ = self.interrupt.recv().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{convert::Infallible, future::pending};
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn startup_gates_probes_and_readiness_can_recover() {
        let lifecycle = Lifecycle::default();
        let deadline = Duration::from_secs(2);
        assert_eq!(
            lifecycle
                .readiness::<Infallible>(deadline, async || panic!("startup ran the probe"))
                .await,
            Err(ReadinessError::Starting)
        );
        assert!(lifecycle.mark_started());
        assert!(!lifecycle.mark_started());

        assert_eq!(
            lifecycle
                .readiness(deadline, async || Ok::<_, Infallible>(()))
                .await,
            Ok(())
        );
        assert_eq!(
            lifecycle
                .readiness(deadline, async || Err("synthetic private detail"))
                .await,
            Err(ReadinessError::Unavailable)
        );
        assert_eq!(
            lifecycle
                .readiness(deadline, async || Ok::<_, Infallible>(()))
                .await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn a_never_completing_probe_times_out() {
        let lifecycle = Lifecycle::default();
        assert!(lifecycle.mark_started());
        assert_eq!(
            lifecycle
                .readiness(Duration::from_millis(5), pending::<Result<(), Infallible>>)
                .await,
            Err(ReadinessError::TimedOut)
        );
    }

    #[tokio::test]
    async fn shutdown_cancels_pending_readiness_and_cannot_restart() {
        let lifecycle = Lifecycle::default();
        assert!(lifecycle.mark_started());
        let probe_lifecycle = lifecycle.clone();
        let (entered, probe_started) = oneshot::channel();
        let probe = tokio::spawn(async move {
            probe_lifecycle
                .readiness(Duration::from_secs(30), async || {
                    entered.send(()).unwrap();
                    pending::<Result<(), Infallible>>().await
                })
                .await
        });

        let deadline = Duration::from_secs(2);
        timeout(deadline, probe_started).await.unwrap().unwrap();
        lifecycle.begin_shutdown();
        assert_eq!(
            timeout(deadline, probe).await.unwrap().unwrap(),
            Err(ReadinessError::Stopping)
        );
        assert!(!lifecycle.mark_started());
        timeout(deadline, lifecycle.stopping()).await.unwrap();
        assert_eq!(
            lifecycle
                .readiness::<Infallible>(deadline, async || panic!("shutdown ran the probe"))
                .await,
            Err(ReadinessError::Stopping)
        );
    }
}
