//! The daemon's Unix socket server: binds the socket and runs one task per connection.

use std::io::ErrorKind as IoErrorKind;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;

use crate::paths::{Paths, PathsError};
use crate::protocol::{
    ApiError, ErrorKind, Event, FrameError, PROTOCOL_VERSION, Request, ResponseBody, ServerFrame,
    read_frame, write_frame,
};
use crate::service::{Service, stopped};

/// How long `serve` waits for open connections to finish after shutdown.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
/// Pause after a failed `accept`, so a persistent error (such as running out
/// of file descriptors) does not spin.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// Errors from binding the socket.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("a repoman service is already running")]
    AlreadyRunning,
    #[error("{0}")]
    SocketPathTooLong(#[source] PathsError),
    #[error("socket i/o error: {0}")]
    Io(#[from] std::io::Error),
}

/// Binds the socket at `paths.socket` and makes it owner-only (`0600`).
///
/// A leftover file is removed if nothing answers on it. A live listener means
/// another service owns it: [`ServerError::AlreadyRunning`].
pub fn bind(paths: &Paths) -> Result<UnixListener, ServerError> {
    paths
        .check_socket_len()
        .map_err(ServerError::SocketPathTooLong)?;
    match std::fs::symlink_metadata(&paths.socket) {
        Err(e) if e.kind() == IoErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
        Ok(meta) => {
            if meta.file_type().is_socket() {
                match std::os::unix::net::UnixStream::connect(&paths.socket) {
                    Ok(_) => return Err(ServerError::AlreadyRunning),
                    Err(e) if e.kind() == IoErrorKind::ConnectionRefused => {}
                    Err(e) => return Err(e.into()),
                }
            }
            remove_if_present(&paths.socket)?;
        }
    }
    let listener = UnixListener::bind(&paths.socket)?;
    std::fs::set_permissions(&paths.socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn remove_if_present(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != IoErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A source of incoming connections; a seam so tests can inject accept errors.
trait Accept {
    fn accept_stream(&self) -> impl Future<Output = std::io::Result<UnixStream>> + Send;
}

impl Accept for UnixListener {
    async fn accept_stream(&self) -> std::io::Result<UnixStream> {
        self.accept().await.map(|(stream, _)| stream)
    }
}

/// Accepts connections until shutdown, then removes the socket and gives open
/// connections up to [`DRAIN_TIMEOUT`] to write their last replies.
///
/// A failed `accept` is logged and retried; only failing to remove the socket
/// is returned, and only after the drain.
pub async fn serve(listener: UnixListener, service: Arc<Service>) -> std::io::Result<()> {
    let socket = listener
        .local_addr()?
        .as_pathname()
        .map(std::path::Path::to_path_buf);
    serve_on(listener, socket, service).await
}

async fn serve_on(
    listener: impl Accept,
    socket: Option<std::path::PathBuf>,
    service: Arc<Service>,
) -> std::io::Result<()> {
    let mut rx = service.shutdown_signal();
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            () = stopped(&mut rx) => break,
            accepted = listener.accept_stream() => match accepted {
                Ok(stream) => {
                    tasks.spawn(connection(stream, Arc::clone(&service)));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "accepting a connection failed; retrying");
                    tokio::time::sleep(ACCEPT_RETRY).await;
                }
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    drop(listener);
    // Remove the socket first so new clients see the service as gone, but
    // drain before reporting a failure: dropping `tasks` would abort replies.
    let removed = socket.map_or(Ok(()), |s| remove_if_present(&s));
    if let Err(e) = &removed {
        tracing::warn!(error = %e, "removing the socket failed");
    }
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    removed
}

fn api_err(kind: ErrorKind, message: impl Into<String>) -> ApiError {
    ApiError {
        kind,
        message: message.into(),
    }
}

/// Writes one response. `false` means the client is gone.
async fn reply(w: &mut OwnedWriteHalf, result: Result<ResponseBody, ApiError>) -> bool {
    write_frame(w, &ServerFrame::Response { result })
        .await
        .is_ok()
}

/// What reading the next request produced.
enum Next {
    Request(Request),
    /// EOF, a read error, or shutdown: close without a reply.
    Close,
    /// A malformed frame: reply `Invalid`, then close.
    Malformed(String),
}

async fn next_request(
    r: &mut BufReader<OwnedReadHalf>,
    rx: &mut tokio::sync::watch::Receiver<bool>,
) -> Next {
    tokio::select! {
        () = stopped(rx) => Next::Close,
        frame = read_frame::<_, Request>(r) => match frame {
            Ok(Some(req)) => Next::Request(req),
            Ok(None) | Err(FrameError::Io(_)) => Next::Close,
            Err(e) => Next::Malformed(e.to_string()),
        },
    }
}

async fn connection(stream: UnixStream, service: Arc<Service>) {
    let mut rx = service.shutdown_signal();
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);

    match next_request(&mut r, &mut rx).await {
        Next::Request(Request::Hello { version }) if version == PROTOCOL_VERSION => {
            if !reply(&mut w, Ok(ResponseBody::Unit)).await {
                return;
            }
        }
        Next::Request(Request::Hello { version }) => {
            let message = format!("client protocol {version}, service protocol {PROTOCOL_VERSION}");
            reply(&mut w, Err(api_err(ErrorKind::VersionMismatch, message))).await;
            return;
        }
        Next::Request(_) => {
            reply(
                &mut w,
                Err(api_err(
                    ErrorKind::Invalid,
                    "the first request must be hello",
                )),
            )
            .await;
            return;
        }
        Next::Malformed(message) => {
            reply(&mut w, Err(api_err(ErrorKind::Invalid, message))).await;
            return;
        }
        Next::Close => return,
    }

    loop {
        match next_request(&mut r, &mut rx).await {
            Next::Request(Request::Subscribe) => {
                // Subscribe before replying, so no event emitted after the
                // client sees `Ok(Unit)` can be missed.
                let events = service.subscribe();
                if reply(&mut w, Ok(ResponseBody::Unit)).await {
                    forward_events(r, w, events, rx).await;
                }
                return;
            }
            Next::Request(req) => {
                let result = service.handle(req).await;
                if !reply(&mut w, result).await {
                    return;
                }
            }
            Next::Malformed(message) => {
                reply(&mut w, Err(api_err(ErrorKind::Invalid, message))).await;
                return;
            }
            Next::Close => return,
        }
    }
}

/// Sends events until the client disconnects, the channel closes or shutdown.
async fn forward_events(
    mut r: BufReader<OwnedReadHalf>,
    mut w: OwnedWriteHalf,
    mut events: tokio::sync::broadcast::Receiver<Event>,
    mut rx: tokio::sync::watch::Receiver<bool>,
) {
    // Clients send nothing after `Subscribe`; reading only detects disconnect.
    let mut discard = [0u8; 512];
    loop {
        let event = tokio::select! {
            () = stopped(&mut rx) => return,
            n = r.read(&mut discard) => match n {
                Ok(0) | Err(_) => return,
                Ok(_) => continue,
            },
            received = events.recv() => match received {
                Ok(event) => event,
                Err(RecvError::Lagged(_)) => Event::Resync,
                Err(RecvError::Closed) => return,
            },
        };
        if write_frame(&mut w, &ServerFrame::Event { event })
            .await
            .is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        ErrorKind, Event, PROTOCOL_VERSION, Request, ResponseBody, ServerFrame, read_frame,
        write_frame,
    };
    use crate::secrets::MemoryTokenStore;
    use crate::store::Store;
    use crate::testing::within;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;
    use tokio::io::BufReader;
    use tokio::net::UnixStream;
    use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::task::JoinHandle;

    struct Server {
        _dir: TempDir,
        paths: Paths,
        svc: Arc<Service>,
        task: JoinHandle<std::io::Result<()>>,
    }

    fn start() -> Server {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        let (svc, _poll) = Service::new(
            Store::open_in_memory().unwrap(),
            Arc::new(MemoryTokenStore::default()),
        );
        let listener = bind(&paths).unwrap();
        let task = tokio::spawn(serve(listener, Arc::clone(&svc)));
        Server {
            _dir: dir,
            paths,
            svc,
            task,
        }
    }

    struct Client {
        r: BufReader<OwnedReadHalf>,
        w: OwnedWriteHalf,
    }

    impl Client {
        async fn connect(paths: &Paths) -> Client {
            let (r, w) = UnixStream::connect(&paths.socket)
                .await
                .unwrap()
                .into_split();
            Client {
                r: BufReader::new(r),
                w,
            }
        }

        async fn send(&mut self, req: &Request) {
            write_frame(&mut self.w, req).await.unwrap();
        }

        async fn recv(&mut self) -> Option<ServerFrame> {
            within(read_frame(&mut self.r)).await.unwrap()
        }

        async fn call(&mut self, req: Request) -> Result<ResponseBody, crate::protocol::ApiError> {
            self.send(&req).await;
            match self.recv().await {
                Some(ServerFrame::Response { result }) => result,
                other => panic!("expected a response, got {other:?}"),
            }
        }

        async fn event(&mut self) -> Event {
            match self.recv().await {
                Some(ServerFrame::Event { event }) => event,
                other => panic!("expected an event, got {other:?}"),
            }
        }

        /// Connects and completes the `Hello` handshake.
        async fn ready(paths: &Paths) -> Client {
            let mut c = Client::connect(paths).await;
            let hello = Request::Hello {
                version: PROTOCOL_VERSION,
            };
            assert_eq!(c.call(hello).await.unwrap(), ResponseBody::Unit);
            c
        }
    }

    #[tokio::test]
    async fn hello_then_ping() {
        let s = start();
        let mut c = Client::ready(&s.paths).await;
        assert_eq!(
            c.call(Request::Ping).await.unwrap(),
            ResponseBody::Pong {
                version: env!("CARGO_PKG_VERSION").into()
            }
        );
    }

    #[tokio::test]
    async fn wrong_protocol_version_is_refused() {
        let s = start();
        let mut c = Client::connect(&s.paths).await;
        let err = c.call(Request::Hello { version: 99 }).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::VersionMismatch);
        assert_eq!(err.message, "client protocol 99, service protocol 1");
        assert_eq!(c.recv().await, None);
    }

    #[tokio::test]
    async fn requests_on_one_connection_are_answered_in_order() {
        let s = start();
        let mut c = Client::ready(&s.paths).await;
        for req in [Request::ListSources, Request::Ping, Request::ListRepos] {
            c.send(&req).await;
        }
        let mut bodies = Vec::new();
        for _ in 0..3 {
            match c.recv().await {
                Some(ServerFrame::Response { result }) => bodies.push(result.unwrap()),
                other => panic!("expected a response, got {other:?}"),
            }
        }
        assert_eq!(
            bodies,
            vec![
                ResponseBody::Sources(vec![]),
                ResponseBody::Pong {
                    version: env!("CARGO_PKG_VERSION").into()
                },
                ResponseBody::Repos(vec![]),
            ]
        );
    }

    #[tokio::test]
    async fn subscriber_receives_pushed_events() {
        let s = start();
        let mut a = Client::ready(&s.paths).await;
        assert_eq!(
            a.call(Request::Subscribe).await.unwrap(),
            ResponseBody::Unit
        );
        s.svc.emit(Event::RepoChanged { repo_id: 7 });
        assert_eq!(a.event().await, Event::RepoChanged { repo_id: 7 });
    }

    #[tokio::test]
    async fn lagging_subscriber_gets_resync() {
        let s = start();
        let mut a = Client::ready(&s.paths).await;
        assert_eq!(
            a.call(Request::Subscribe).await.unwrap(),
            ResponseBody::Unit
        );
        // No `.await` in this loop: on the current-thread runtime the connection
        // task cannot drain the 256-slot channel between sends, so it lags.
        for i in 0..300 {
            s.svc.emit(Event::RepoChanged { repo_id: i });
        }
        within(async {
            loop {
                match read_frame(&mut a.r).await.unwrap() {
                    Some(ServerFrame::Event {
                        event: Event::Resync,
                    }) => break,
                    Some(ServerFrame::Event { .. }) => {}
                    other => panic!("expected an event, got {other:?}"),
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn bind_replaces_stale_socket() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        drop(std::os::unix::net::UnixListener::bind(&paths.socket).unwrap());
        assert!(paths.socket.exists());
        bind(&paths).unwrap();
    }

    #[tokio::test]
    async fn bind_replaces_a_non_socket_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        std::fs::write(&paths.socket, b"not a socket").unwrap();
        bind(&paths).unwrap();
    }

    #[tokio::test]
    async fn bind_refuses_when_live_server_present() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        let _first = bind(&paths).unwrap();
        assert!(matches!(bind(&paths), Err(ServerError::AlreadyRunning)));
    }

    #[tokio::test]
    async fn bind_rejects_an_overlong_socket_path() {
        let paths = Paths::in_dir(std::path::Path::new(&format!("/tmp/{}", "x".repeat(120))));
        assert!(matches!(
            bind(&paths),
            Err(ServerError::SocketPathTooLong(_))
        ));
    }

    #[tokio::test]
    async fn socket_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        let _listener = bind(&paths).unwrap();
        let mode = std::fs::metadata(&paths.socket)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn malformed_frame_is_invalid_and_closes() {
        let s = start();
        let mut c = Client::ready(&s.paths).await;
        tokio::io::AsyncWriteExt::write_all(&mut c.w, b"{not json\n")
            .await
            .unwrap();
        match c.recv().await {
            Some(ServerFrame::Response { result: Err(e) }) => {
                assert_eq!(e.kind, ErrorKind::Invalid)
            }
            other => panic!("expected an Invalid error, got {other:?}"),
        }
        assert_eq!(c.recv().await, None);
    }

    #[tokio::test]
    async fn shutdown_stops_serve_and_removes_socket() {
        let s = start();
        let mut c = Client::ready(&s.paths).await;
        assert_eq!(c.call(Request::Shutdown).await.unwrap(), ResponseBody::Unit);
        within(s.task).await.unwrap().unwrap();
        assert!(!s.paths.socket.exists());
    }

    /// A listener whose first `fails` accepts return an error.
    struct Flaky {
        inner: UnixListener,
        fails: std::sync::atomic::AtomicUsize,
    }

    impl Accept for Flaky {
        async fn accept_stream(&self) -> std::io::Result<UnixStream> {
            let left = self.fails.load(std::sync::atomic::Ordering::SeqCst);
            if left > 0 {
                self.fails
                    .store(left - 1, std::sync::atomic::Ordering::SeqCst);
                return Err(std::io::Error::other("injected accept failure"));
            }
            self.inner.accept_stream().await
        }
    }

    #[tokio::test]
    async fn accept_error_does_not_stop_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::in_dir(dir.path());
        let (svc, _poll) = Service::new(
            Store::open_in_memory().unwrap(),
            Arc::new(MemoryTokenStore::default()),
        );
        let listener = Flaky {
            inner: bind(&paths).unwrap(),
            fails: 2.into(),
        };
        let task = tokio::spawn(serve_on(
            listener,
            Some(paths.socket.clone()),
            Arc::clone(&svc),
        ));
        let mut c = Client::ready(&paths).await;
        assert!(c.call(Request::Ping).await.is_ok());
        assert_eq!(c.call(Request::Shutdown).await.unwrap(), ResponseBody::Unit);
        within(task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn failed_socket_removal_still_drains_in_flight_requests() {
        let s = start();
        let gh = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::path("/user"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(crate::testing::user_json("octo"))
                    .set_delay(Duration::from_millis(500)),
            )
            .mount(&gh)
            .await;
        let mut slow = Client::ready(&s.paths).await;
        slow.send(&Request::AddSource {
            name: "gh".into(),
            kind: crate::model::SourceKind::GitHub,
            host: None,
            api_url: Some(gh.uri()),
            token: crate::secrets::Token::new("t1"),
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        // A read-only directory makes removing the socket fail.
        let home = s.paths.home.clone();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o500)).unwrap();
        let mut c = Client::ready(&s.paths).await;
        assert_eq!(c.call(Request::Shutdown).await.unwrap(), ResponseBody::Unit);
        let reply = slow.recv().await;
        let served = within(s.task).await.unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(reply, Some(ServerFrame::Response { result: Ok(_) })),
            "{reply:?}"
        );
        assert!(served.is_err(), "removal error should be reported");
    }

    #[tokio::test]
    async fn shutdown_closes_idle_and_subscribed_connections() {
        let s = start();
        let mut idle = Client::ready(&s.paths).await;
        let mut sub = Client::ready(&s.paths).await;
        assert_eq!(
            sub.call(Request::Subscribe).await.unwrap(),
            ResponseBody::Unit
        );
        let mut c = Client::ready(&s.paths).await;
        assert_eq!(c.call(Request::Shutdown).await.unwrap(), ResponseBody::Unit);
        assert_eq!(idle.recv().await, None);
        assert_eq!(sub.recv().await, None);
        within(s.task).await.unwrap().unwrap();
    }
}
