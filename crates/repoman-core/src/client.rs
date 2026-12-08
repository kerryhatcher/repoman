//! Socket client for the repoman service, with daemon auto-start.
//!
//! Every call opens its own connection, sends `Hello`, sends one request,
//! reads its reply and closes, so [`Client`] is `Clone` and holds no state.

use std::io::ErrorKind as IoErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::io::BufReader;
use tokio::net::UnixStream;

use crate::model::{DraftFilter, PullRequest, Repo, RepoSummary, Source, SourceKind};
use crate::paths::Paths;
use crate::protocol::{
    ApiError, ErrorKind, Event, FrameError, PROTOCOL_VERSION, Request, ResponseBody, ServerFrame,
    read_frame, write_frame,
};
use crate::secrets::Token;

/// How often `connect_or_start_with` pings a freshly spawned service.
const START_POLL: Duration = Duration::from_millis(100);
/// How long `connect_or_start_with` waits for a spawned service to answer.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Errors from talking to the service.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the repoman service is not running")]
    NotRunning,
    #[error("could not start the repoman service: {0}")]
    StartFailed(String),
    #[error("socket i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Frame(#[from] FrameError),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("{0}")]
    Api(#[from] ApiError),
}

fn unexpected(body: &ResponseBody) -> ClientError {
    ClientError::Protocol(format!("unexpected response {body:?}"))
}

/// One open connection that has completed the `Hello` handshake.
struct Conn {
    r: BufReader<tokio::net::unix::OwnedReadHalf>,
    w: tokio::net::unix::OwnedWriteHalf,
}

impl Conn {
    /// Sends `req` and reads its reply. `Ok(None)` is a clean EOF instead of a reply.
    async fn request(&mut self, req: &Request) -> Result<Option<ResponseBody>, ClientError> {
        write_frame(&mut self.w, req).await?;
        match read_frame::<_, ServerFrame>(&mut self.r).await? {
            None => Ok(None),
            Some(ServerFrame::Response { result }) => Ok(Some(result?)),
            Some(ServerFrame::Event { event }) => Err(ClientError::Protocol(format!(
                "expected a response, got event {event:?}"
            ))),
        }
    }

    /// Like [`Conn::request`], but EOF is an error.
    async fn call(&mut self, req: &Request) -> Result<ResponseBody, ClientError> {
        self.request(req).await?.ok_or_else(|| {
            ClientError::Protocol("the service closed the connection without replying".into())
        })
    }
}

/// A handle on the service's socket.
#[derive(Clone, Debug)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(paths: &Paths) -> Client {
        Client {
            socket: paths.socket.clone(),
        }
    }

    /// Connects and completes the `Hello` handshake.
    async fn open(&self) -> Result<Conn, ClientError> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|e| match e.kind() {
                IoErrorKind::NotFound | IoErrorKind::ConnectionRefused => ClientError::NotRunning,
                _ => ClientError::Io(e),
            })?;
        let (r, w) = stream.into_split();
        let mut conn = Conn {
            r: BufReader::new(r),
            w,
        };
        let hello = Request::Hello {
            version: PROTOCOL_VERSION,
        };
        match conn.call(&hello).await? {
            ResponseBody::Unit => Ok(conn),
            other => Err(unexpected(&other)),
        }
    }

    /// Sends one request on a fresh connection and returns its reply.
    pub async fn call(&self, req: Request) -> Result<ResponseBody, ClientError> {
        self.open().await?.call(&req).await
    }

    async fn unit(&self, req: Request) -> Result<(), ClientError> {
        match self.call(req).await? {
            ResponseBody::Unit => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// The service's version.
    pub async fn ping(&self) -> Result<String, ClientError> {
        match self.call(Request::Ping).await? {
            ResponseBody::Pong { version } => Ok(version),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn add_source(
        &self,
        name: String,
        kind: SourceKind,
        host: Option<String>,
        api_url: Option<String>,
        token: Token,
    ) -> Result<Source, ClientError> {
        let req = Request::AddSource {
            name,
            kind,
            host,
            api_url,
            token,
        };
        match self.call(req).await? {
            ResponseBody::Source(s) => Ok(s),
            other => Err(unexpected(&other)),
        }
    }

    /// Replaces a source's token. The service replies with the updated source.
    pub async fn set_token(&self, name: String, token: Token) -> Result<(), ClientError> {
        match self.call(Request::SetToken { name, token }).await? {
            ResponseBody::Source(_) => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn sources(&self) -> Result<Vec<Source>, ClientError> {
        match self.call(Request::ListSources).await? {
            ResponseBody::Sources(s) => Ok(s),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn remove_source(&self, name: String) -> Result<(), ClientError> {
        self.unit(Request::RemoveSource { name }).await
    }

    pub async fn add_repo(&self, source: String, full_name: String) -> Result<Repo, ClientError> {
        match self.call(Request::AddRepo { source, full_name }).await? {
            ResponseBody::Repo(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn remove_repo(&self, repo_id: i64) -> Result<(), ClientError> {
        self.unit(Request::RemoveRepo { repo_id }).await
    }

    pub async fn repos(&self) -> Result<Vec<RepoSummary>, ClientError> {
        match self.call(Request::ListRepos).await? {
            ResponseBody::Repos(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn prs(
        &self,
        repo_id: i64,
        filter: DraftFilter,
    ) -> Result<Vec<PullRequest>, ClientError> {
        match self.call(Request::ListPrs { repo_id, filter }).await? {
            ResponseBody::Prs(p) => Ok(p),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn pr(&self, repo_id: i64, number: u64) -> Result<PullRequest, ClientError> {
        match self.call(Request::GetPr { repo_id, number }).await? {
            ResponseBody::Pr(p) => Ok(p),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn diff(&self, repo_id: i64, number: u64) -> Result<String, ClientError> {
        match self.call(Request::GetDiff { repo_id, number }).await? {
            ResponseBody::Diff(d) => Ok(d),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn refresh(&self, repo_id: Option<i64>) -> Result<(), ClientError> {
        self.unit(Request::Refresh { repo_id }).await
    }

    /// Asks the service to stop. A clean EOF instead of the reply counts as
    /// success, since the service may exit before its reply is read.
    pub async fn shutdown(&self) -> Result<(), ClientError> {
        match self.open().await?.request(&Request::Shutdown).await? {
            None | Some(ResponseBody::Unit) => Ok(()),
            Some(other) => Err(unexpected(&other)),
        }
    }

    /// The watched repo `source` `full_name`, matched case-insensitively.
    pub async fn find_repo(&self, source: &str, full_name: &str) -> Result<Repo, ClientError> {
        self.repos()
            .await?
            .into_iter()
            .map(|s| s.repo)
            .find(|r| {
                r.source_name.eq_ignore_ascii_case(source)
                    && r.full_name().eq_ignore_ascii_case(full_name)
            })
            .ok_or_else(|| {
                ClientError::Api(ApiError {
                    kind: ErrorKind::NotFound,
                    message: format!("no watched repo {source} {full_name}"),
                })
            })
    }

    /// Opens a connection that receives every event the service emits.
    pub async fn subscribe(&self) -> Result<EventStream, ClientError> {
        let mut conn = self.open().await?;
        match conn.call(&Request::Subscribe).await? {
            ResponseBody::Unit => Ok(EventStream { conn }),
            other => Err(unexpected(&other)),
        }
    }
}

/// Events pushed by the service after [`Client::subscribe`].
pub struct EventStream {
    conn: Conn,
}

impl EventStream {
    /// The next event, or `None` once the service closes the connection.
    pub async fn next(&mut self) -> Option<Result<Event, ClientError>> {
        match read_frame::<_, ServerFrame>(&mut self.conn.r).await {
            Ok(None) => None,
            Ok(Some(ServerFrame::Event { event })) => Some(Ok(event)),
            Ok(Some(ServerFrame::Response { result })) => Some(Err(ClientError::Protocol(
                format!("expected an event, got response {result:?}"),
            ))),
            Err(e) => Some(Err(e.into())),
        }
    }
}

/// The `repoman-service` binary to start: `REPOMAN_SERVICE_BIN` if set, else
/// `repoman-service` beside the current executable if it exists, else
/// `repoman-service` looked up through `PATH`.
pub fn service_binary() -> PathBuf {
    if let Some(bin) = std::env::var_os("REPOMAN_SERVICE_BIN") {
        return PathBuf::from(bin);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join("repoman-service");
        if beside.is_file() {
            return beside;
        }
    }
    PathBuf::from("repoman-service")
}

/// Connects to the service, starting [`service_binary`] if it is not running.
pub async fn connect_or_start(paths: &Paths) -> Result<Client, ClientError> {
    connect_or_start_with(paths, &service_binary()).await
}

/// Connects to the service, starting `bin` if it is not running.
pub async fn connect_or_start_with(paths: &Paths, bin: &Path) -> Result<Client, ClientError> {
    let client = Client::new(paths);
    match client.ping().await {
        Ok(_) => return Ok(client),
        Err(ClientError::NotRunning) => {}
        Err(e) => return Err(e),
    }
    spawn_service(paths, bin)?;
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        tokio::time::sleep(START_POLL).await;
        match client.ping().await {
            Ok(_) => return Ok(client),
            Err(ClientError::NotRunning) if Instant::now() < deadline => {}
            Err(ClientError::NotRunning) => {
                return Err(ClientError::StartFailed(format!(
                    "{} did not answer within {} s; see {}",
                    bin.display(),
                    START_TIMEOUT.as_secs(),
                    paths.log.display()
                )));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Spawns `bin` detached, with stderr appended to the log, and reaps it on a
/// background thread so a long-lived caller leaves no zombie.
fn spawn_service(paths: &Paths, bin: &Path) -> Result<(), ClientError> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    paths
        .ensure_dirs()
        .map_err(|e| ClientError::StartFailed(e.to_string()))?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .map_err(|e| {
            ClientError::StartFailed(format!("could not open {}: {e}", paths.log.display()))
        })?;
    let mut child = Command::new(bin)
        .env("REPOMAN_HOME", &paths.home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|e| ClientError::StartFailed(format!("could not run {}: {e}", bin.display())))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;
    use crate::protocol::{ApiError, ErrorKind, Event};
    use crate::testing::{TestDaemon, within};

    #[tokio::test]
    async fn client_round_trips_against_test_daemon() {
        let d = TestDaemon::start().await;
        assert_eq!(d.client().ping().await.unwrap(), env!("CARGO_PKG_VERSION"));
        assert!(d.client().sources().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn api_errors_surface_as_client_api_errors() {
        let d = TestDaemon::start().await;
        let e = d
            .client()
            .add_repo("nope".into(), "a/b".into())
            .await
            .unwrap_err();
        assert!(matches!(
            e,
            ClientError::Api(ApiError {
                kind: ErrorKind::NotFound,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn missing_socket_is_not_running() {
        let t = tempfile::tempdir().unwrap();
        assert!(matches!(
            Client::new(&Paths::in_dir(t.path())).ping().await,
            Err(ClientError::NotRunning)
        ));
    }

    #[tokio::test]
    async fn event_stream_yields_events_and_ends_on_shutdown() {
        let d = TestDaemon::start().await;
        let mut ev = d.client().subscribe().await.unwrap();
        d.service.emit(Event::SourcesChanged);
        assert!(matches!(
            within(ev.next()).await,
            Some(Ok(Event::SourcesChanged))
        ));
        d.client().shutdown().await.unwrap();
        assert!(within(ev.next()).await.is_none());
    }
}
