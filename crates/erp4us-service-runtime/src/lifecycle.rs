//! Coordinate startup, live dependency probes, and graceful shutdown.

use std::time::Duration;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadinessError {
    Starting,
    Stopping,
    Unavailable,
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
