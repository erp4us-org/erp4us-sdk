//! A loopback service with independent liveness and fresh MongoDB readiness.

use axum::{
    Router,
    http::{StatusCode, header},
    routing::get,
};
use erp4us_service_runtime::{
    config,
    lifecycle::{Lifecycle, ShutdownSignal},
    mongo::{self, Ping},
    telemetry,
};
use std::{
    error::Error,
    future::IntoFuture,
    io,
    net::{Ipv4Addr, SocketAddr},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

const STARTUP: Duration = Duration::from_secs(5);
const DRAIN: Duration = Duration::from_secs(5);

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if let Err(error) = telemetry::init_json() {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    if let Err(error) = serve().await {
        tracing::error!(error = %error, "Example service failed");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let bind = config::parse_or(
        "ERP4US_RUNTIME_BIND",
        SocketAddr::from((Ipv4Addr::LOCALHOST, 8080)),
    )?;
    if !bind.ip().is_loopback() {
        return Err(io::Error::other("example requires a loopback bind").into());
    }
    let probe_timeout =
        Duration::from_millis(config::parse_or("ERP4US_RUNTIME_READINESS_MS", 1_000u64)?);
    let uri = config::required("ERP4US_RUNTIME_MONGO_URI")?;
    let signal = ShutdownSignal::install().map_err(|_| io::Error::other("signal setup failed"))?;

    let listener = TcpListener::bind(bind)
        .await
        .map_err(|_| io::Error::other("listener bind failed"))?;
    let address = listener
        .local_addr()
        .map_err(|_| io::Error::other("listener address unavailable"))?;
    let client = mongo::open_client(&uri, STARTUP).await?;
    let lifecycle = Lifecycle::default();
    let router = routes(
        lifecycle.clone(),
        Ping::new(client.database("runtime_example")),
        probe_timeout,
    );
    // A real owner completes its own initialization (e.g. index checks) before starting.
    lifecycle.mark_started();
    tracing::info!(%address, "Example service listening");

    let stopping = lifecycle.clone();
    let server = axum::serve(listener, router)
        .with_graceful_shutdown(async move { stopping.stopping().await })
        .into_future();
    tokio::pin!(server);
    let served = tokio::select! {
        biased;
        () = signal.recv() => {
            lifecycle.begin_shutdown();
            tracing::info!("Example service draining");
            timeout(DRAIN, &mut server).await.map_err(|_| io::Error::other("HTTP drain timed out"))?
        }
        served = &mut server => served,
    };
    served.map_err(|_| io::Error::other("HTTP server failed"))?;
    mongo::shutdown(client, DRAIN).await?;
    tracing::info!("Example service stopped");
    Ok(())
}

fn routes(lifecycle: Lifecycle, ping: Ping, probe_timeout: Duration) -> Router {
    let ping = Arc::new(ping);
    Router::new()
        .route(
            "/health/live",
            get(|| async { health(StatusCode::NO_CONTENT) }),
        )
        .route(
            "/health/ready",
            get(move || {
                let lifecycle = lifecycle.clone();
                let ping = ping.clone();
                async move {
                    let status = match lifecycle
                        .readiness(probe_timeout, async || ping.check().await)
                        .await
                    {
                        Ok(()) => StatusCode::NO_CONTENT,
                        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
                    };
                    health(status)
                }
            }),
        )
}

fn health(status: StatusCode) -> (StatusCode, [(header::HeaderName, &'static str); 1]) {
    (status, [(header::CACHE_CONTROL, "no-store")])
}
