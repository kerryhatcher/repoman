//! The repoman background service. Wiring only; the logic lives in `repoman-core`.

use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;

use repoman_core::daemon::{self, ServiceError};
use repoman_core::paths::Paths;
use repoman_core::secrets::KeyringTokenStore;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => match e.downcast_ref::<ServiceError>() {
            Some(ServiceError::AlreadyRunning) => {
                println!("repoman-service is already running");
                ExitCode::SUCCESS
            }
            _ => {
                eprintln!("repoman-service: {e:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let stop = daemon::shutdown_signal()?;
        tracing::info!(home = %paths.home.display(), "repoman-service starting");
        daemon::run_service(paths, Arc::new(KeyringTokenStore::new()), stop).await?;
        tracing::info!("repoman-service stopped");
        Ok(())
    })
}
