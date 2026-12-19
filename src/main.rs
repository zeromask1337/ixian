//! ixian - a lightweight HTTP service for yt-dlp.
mod api;
mod cache;
mod config;
mod cookies;
mod download;
mod error;
mod jobs;
mod request;
mod scratch;

use api::app_with_jobs;
use config::Config;
use jobs::Jobs;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::{info, warn};

async fn shutdown_signal() {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(error) => {
                warn!(%error, "cannot listen for ctrl-c");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                warn!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ixian=info,tower_http=info".into()),
        )
        .init();

    let mut config = tokio::task::spawn_blocking(Config::from_env)
        .await
        .expect("loading configuration");
    config.ytdlp_version = download::ytdlp_version(&config).await;
    let config = Arc::new(config);
    let jobs = Arc::new(Jobs::new(&config));
    jobs.clone().spawn_cleanup();
    let listener = TcpListener::bind((config.host.as_str(), config.port))
        .await
        .unwrap_or_else(|error| {
            panic!("cannot listen on {}:{}: {error}", config.host, config.port)
        });
    scratch::init_root(&config.tmp).expect("cannot initialize private scratch directory");
    scratch::sweep(&config, true).await;
    tokio::spawn(scratch::run_reaper(Arc::clone(&config)));
    let maintenance = tokio::spawn(cache::maintain(Arc::clone(&config)));
    info!(
        address = %format!("{}:{}", config.host, config.port),
        version = env!("CARGO_PKG_VERSION"),
        "ixian listening"
    );

    let draining = Arc::new(tokio::sync::Notify::new());
    let shutdown = {
        let config = Arc::clone(&config);
        let draining = Arc::clone(&draining);
        async move {
            shutdown_signal().await;
            config.shutdown.cancel();
            draining.notify_one();
        }
    };
    let server =
        axum::serve(listener, app_with_jobs(config.clone(), jobs)).with_graceful_shutdown(shutdown);
    let grace = config.shutdown_grace;
    tokio::select! {
        result = async {
            let result = server.await;
            config.shutdown.cancel();
            let _ = maintenance.await;
            result
        } => {
            if let Err(error) = result {
                panic!("server error: {error}");
            }
            info!("server stopped");
        }
        _ = async {
            draining.notified().await;
            tokio::time::sleep(grace).await;
        } => {
            warn!(grace_ms = grace.as_millis(), "shutdown grace period expired");
        }
    }
}

#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod tear_props;
