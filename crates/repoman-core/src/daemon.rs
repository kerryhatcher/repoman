//! Runs the repoman service: lock, database, socket server and poll loop.

use std::future::Future;
use std::sync::Arc;

use tokio::signal::unix::{SignalKind, signal};

use crate::paths::{Paths, PathsError};
use crate::poller;
use crate::protocol::Request;
use crate::secrets::TokenStore;
use crate::server::{self, ServerError};
use crate::service::Service;
use crate::store::{Store, StoreError};

/// Errors that stop the service from starting or running.
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("repoman-service is already running")]
    AlreadyRunning,
    #[error("{0}")]
    Paths(#[from] PathsError),
    #[error("{0}")]
    Store(#[from] StoreError),
    #[error("{0}")]
    Server(#[source] ServerError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ServerError> for ServiceError {
    fn from(e: ServerError) -> Self {
        match e {
            ServerError::AlreadyRunning => ServiceError::AlreadyRunning,
            other => ServiceError::Server(other),
        }
    }
}

/// Runs the service in `paths.home` until a `Shutdown` request or `stop` completes.
///
/// Holds an exclusive lock on `paths.lock` while running, so a second service
/// on the same home returns [`ServiceError::AlreadyRunning`].
pub async fn run_service(
    paths: Paths,
    tokens: Arc<dyn TokenStore>,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServiceError> {
    paths.ensure_dirs()?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&paths.lock)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err(ServiceError::AlreadyRunning),
        Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
    }

    let store = Store::open(&paths.db)?;
    let (service, poll_rx) = Service::new(store, tokens);
    let listener = server::bind(&paths)?;

    let poll = tokio::spawn(poller::run(Arc::clone(&service), poll_rx));
    let stopper = {
        let service = Arc::clone(&service);
        tokio::spawn(async move {
            stop.await;
            let _ = service.handle(Request::Shutdown).await;
        })
    };

    let result = server::serve(listener, service).await;
    stopper.abort();
    poll.abort();
    drop(lock);
    result.map_err(ServiceError::from)
}

/// Registers SIGINT and SIGTERM handlers now and returns a future that
/// completes when either arrives. Must be called inside a tokio runtime.
pub fn shutdown_signal() -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}
