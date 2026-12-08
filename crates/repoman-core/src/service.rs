//! Request handling for the daemon: one [`Service`] shared by every connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{broadcast, mpsc, watch};

use crate::github::{GitHub, GitHubError};
use crate::model::{
    DraftFilter, ModelError, SourceKind, api_url_for, parse_full_name, validate_source_name,
};
use crate::protocol::{ApiError, ErrorKind, Event, Request, ResponseBody};
use crate::secrets::{SecretsError, Token, TokenStore};
use crate::store::{NewSource, Store, StoreError};

const EVENT_CAPACITY: usize = 256;

/// What the poller should do next.
#[derive(Debug, Clone, PartialEq)]
pub enum PollCommand {
    /// Poll this repo now.
    Now(i64),
    /// A repo was added; start polling it.
    Added(i64),
    /// A repo was removed; stop polling it.
    Removed(i64),
    /// Poll every repo now.
    All,
}

/// Shared daemon state and the handler for every [`Request`] except
/// `Hello` and `Subscribe`, which belong to the server.
pub struct Service {
    store: Mutex<Store>,
    tokens: Arc<dyn TokenStore>,
    events: broadcast::Sender<Event>,
    /// One client per source, so rate-limit state stays per source.
    clients: Mutex<HashMap<i64, GitHub>>,
    poll: mpsc::UnboundedSender<PollCommand>,
    shutdown: watch::Sender<bool>,
    /// Held for the whole of `AddSource`, `SetToken` and `RemoveSource`, so two
    /// of them on one name cannot overwrite or delete each other's token.
    source_lock: tokio::sync::Mutex<()>,
}

/// Waits until shutdown is `true`, returning at once if it already is.
///
/// Use this, never a raw `rx.wait_for(..)`, inside `select!`: the raw output
/// holds a `watch::Ref` (not `Send`) across the other arms' awaits. This
/// drops it before returning.
pub async fn stopped(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|s| *s).await;
}

/// Maps a GitHub error for `source` to an API error.
pub fn api_error(e: GitHubError, source: &str) -> ApiError {
    match e {
        GitHubError::Unauthorized => err(
            ErrorKind::Auth,
            format!(
                "token rejected for source {source}; run repoman-cli source set-token {source}"
            ),
        ),
        GitHubError::RateLimited { reset_at } => err(
            ErrorKind::RateLimited,
            format!("rate limited on source {source} until {reset_at}"),
        ),
        GitHubError::DiffTooLarge => err(ErrorKind::DiffTooLarge, e.to_string()),
        other => err(ErrorKind::GitHub, other.to_string()),
    }
}

fn err(kind: ErrorKind, message: impl Into<String>) -> ApiError {
    ApiError {
        kind,
        message: message.into(),
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> ApiError {
        let kind = match e {
            StoreError::Conflict(_) => ErrorKind::Conflict,
            StoreError::NotFound(_) => ErrorKind::NotFound,
            StoreError::Sqlite(_) | StoreError::Corrupt(_) => ErrorKind::Internal,
        };
        err(kind, e.to_string())
    }
}

impl From<ModelError> for ApiError {
    fn from(e: ModelError) -> ApiError {
        err(ErrorKind::Invalid, e.to_string())
    }
}

fn secrets_error(e: SecretsError) -> ApiError {
    let kind = match e {
        SecretsError::Unavailable(_) => ErrorKind::Unavailable,
        SecretsError::Backend(_) => ErrorKind::Internal,
    };
    err(kind, e.to_string())
}

fn join_error(e: tokio::task::JoinError) -> ApiError {
    err(ErrorKind::Internal, format!("token store task failed: {e}"))
}

impl Service {
    pub fn new(
        store: Store,
        tokens: Arc<dyn TokenStore>,
    ) -> (Arc<Service>, mpsc::UnboundedReceiver<PollCommand>) {
        let (poll, poll_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let (shutdown, _) = watch::channel(false);
        let svc = Service {
            store: Mutex::new(store),
            tokens,
            events,
            clients: Mutex::new(HashMap::new()),
            poll,
            shutdown,
            source_lock: tokio::sync::Mutex::new(()),
        };
        (Arc::new(svc), poll_rx)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Sends `e` to every subscriber. Having none is fine.
    pub fn emit(&self, e: Event) {
        let _ = self.events.send(e);
    }

    /// A fresh receiver treats the current value as seen: wait on it with
    /// [`stopped`], never with `changed()`.
    pub fn shutdown_signal(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// The store. Never hold the guard across `.await`.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().expect("store lock poisoned")
    }

    fn clients(&self) -> MutexGuard<'_, HashMap<i64, GitHub>> {
        self.clients.lock().expect("client cache lock poisoned")
    }

    /// Poll commands are dropped when no poller runs (as in tests).
    fn request_poll(&self, cmd: PollCommand) {
        let _ = self.poll.send(cmd);
    }

    fn cached_client(&self, source_id: i64) -> Option<GitHub> {
        self.clients().get(&source_id).cloned()
    }

    /// The cached client for a source, or a new one from the stored URL and token.
    ///
    /// A cache miss holds `source_lock` while it reads the token, so a
    /// `SetToken` or `RemoveSource` cannot land between the read and the
    /// insert and leave a client with the old token cached.
    pub async fn github_for(&self, source_id: i64) -> Result<GitHub, ApiError> {
        if let Some(gh) = self.cached_client(source_id) {
            return Ok(gh);
        }
        let _guard = self.source_lock.lock().await;
        if let Some(gh) = self.cached_client(source_id) {
            return Ok(gh);
        }
        let source = self.store().source(source_id)?.ok_or_else(|| {
            err(
                ErrorKind::NotFound,
                format!("no source with id {source_id}"),
            )
        })?;
        let token = self.token_get(&source.name).await?.ok_or_else(|| {
            err(
                ErrorKind::Auth,
                format!(
                    "no token stored for source {0}; run repoman-cli source set-token {0}",
                    source.name
                ),
            )
        })?;
        let gh = GitHub::new(source.api_url, token).map_err(|e| api_error(e, &source.name))?;
        self.clients().insert(source_id, gh.clone());
        Ok(gh)
    }

    async fn token_set(&self, source: &str, token: Token) -> Result<(), ApiError> {
        let (tokens, source) = (Arc::clone(&self.tokens), source.to_owned());
        tokio::task::spawn_blocking(move || tokens.set(&source, &token))
            .await
            .map_err(join_error)?
            .map_err(secrets_error)
    }

    async fn token_get(&self, source: &str) -> Result<Option<Token>, ApiError> {
        let (tokens, source) = (Arc::clone(&self.tokens), source.to_owned());
        tokio::task::spawn_blocking(move || tokens.get(&source))
            .await
            .map_err(join_error)?
            .map_err(secrets_error)
    }

    async fn token_delete(&self, source: &str) -> Result<(), ApiError> {
        let (tokens, source) = (Arc::clone(&self.tokens), source.to_owned());
        tokio::task::spawn_blocking(move || tokens.delete(&source))
            .await
            .map_err(join_error)?
            .map_err(secrets_error)
    }

    pub async fn handle(&self, req: Request) -> Result<ResponseBody, ApiError> {
        match req {
            Request::Hello { .. } | Request::Subscribe => Err(err(
                ErrorKind::Invalid,
                "hello and subscribe are handled by the server",
            )),
            Request::Ping => Ok(ResponseBody::Pong {
                version: env!("CARGO_PKG_VERSION").to_owned(),
            }),
            Request::AddSource {
                name,
                kind,
                host,
                api_url,
                token,
            } => {
                self.add_source(name, kind, host.as_deref(), api_url.as_deref(), token)
                    .await
            }
            Request::SetToken { name, token } => self.set_token(&name, token).await,
            Request::ListSources => Ok(ResponseBody::Sources(self.store().sources()?)),
            Request::RemoveSource { name } => self.remove_source(&name).await,
            Request::AddRepo { source, full_name } => self.add_repo(&source, &full_name).await,
            Request::RemoveRepo { repo_id } => self.remove_repo(repo_id),
            Request::ListRepos => Ok(ResponseBody::Repos(self.store().repo_summaries()?)),
            Request::ListPrs { repo_id, filter } => self.list_prs(repo_id, filter),
            Request::GetPr { repo_id, number } => {
                let pr = self.store().pull_request(repo_id, number)?.ok_or_else(|| {
                    err(
                        ErrorKind::NotFound,
                        format!("no pull request #{number} in repo {repo_id}"),
                    )
                })?;
                Ok(ResponseBody::Pr(pr))
            }
            Request::GetDiff { repo_id, number } => self.get_diff(repo_id, number).await,
            Request::Refresh { repo_id } => {
                self.request_poll(repo_id.map_or(PollCommand::All, PollCommand::Now));
                Ok(ResponseBody::Unit)
            }
            Request::Shutdown => {
                // Not `send`: with no live receiver it would drop the value.
                self.shutdown.send_replace(true);
                Ok(ResponseBody::Unit)
            }
        }
    }

    async fn add_source(
        &self,
        name: String,
        kind: SourceKind,
        host: Option<&str>,
        api_url: Option<&str>,
        token: Token,
    ) -> Result<ResponseBody, ApiError> {
        validate_source_name(&name)?;
        let _guard = self.source_lock.lock().await;
        if self.store().source_by_name(&name)?.is_some() {
            return Err(err(
                ErrorKind::Conflict,
                format!("source {name} already exists"),
            ));
        }
        let api_url = api_url_for(kind, host, api_url)?;
        let gh = GitHub::new(api_url.clone(), token.clone()).map_err(|e| api_error(e, &name))?;
        let login = gh.current_user().await.map_err(|e| api_error(e, &name))?;
        self.token_set(&name, token).await?;
        let new = NewSource {
            name: name.clone(),
            kind,
            api_url,
        };
        let inserted = self.store().insert_source(&new, &login);
        let source = match inserted {
            Ok(s) => s,
            Err(e) => {
                let _ = self.token_delete(&name).await;
                return Err(e.into());
            }
        };
        self.clients().insert(source.id, gh);
        self.emit(Event::SourcesChanged);
        Ok(ResponseBody::Source(source))
    }

    async fn set_token(&self, name: &str, token: Token) -> Result<ResponseBody, ApiError> {
        let _guard = self.source_lock.lock().await;
        let source = self.source_named(name)?;
        let gh =
            GitHub::new(source.api_url.clone(), token.clone()).map_err(|e| api_error(e, name))?;
        let login = gh.current_user().await.map_err(|e| api_error(e, name))?;
        self.token_set(name, token).await?;
        // Drop the old client before anything else can fail.
        self.clients().remove(&source.id);
        self.store().set_source_login(source.id, &login)?;
        self.request_poll(PollCommand::All);
        self.emit(Event::SourcesChanged);
        let source = self.source_named(name)?;
        Ok(ResponseBody::Source(source))
    }

    async fn remove_source(&self, name: &str) -> Result<ResponseBody, ApiError> {
        let _guard = self.source_lock.lock().await;
        let source = self.source_named(name)?;
        // One guard, so no repo can be added between the read and the delete.
        let repo_ids: Vec<i64> = {
            let store = self.store();
            let ids = store
                .repos()?
                .into_iter()
                .filter(|r| r.source_id == source.id)
                .map(|r| r.id)
                .collect();
            store.delete_source(source.id)?;
            ids
        };
        self.clients().remove(&source.id);
        // The row is gone either way, so finish the cleanup before reporting
        // a token store failure.
        let deleted = self.token_delete(name).await;
        for id in &repo_ids {
            self.request_poll(PollCommand::Removed(*id));
        }
        self.emit(Event::SourcesChanged);
        for id in repo_ids {
            self.emit(Event::RepoRemoved { repo_id: id });
        }
        deleted?;
        Ok(ResponseBody::Unit)
    }

    async fn add_repo(&self, source: &str, full_name: &str) -> Result<ResponseBody, ApiError> {
        let (owner, name) = parse_full_name(full_name)?;
        let source = self.source_named(source)?;
        if self
            .store()
            .repo_by_name(source.id, &owner, &name)?
            .is_some()
        {
            return Err(err(
                ErrorKind::Conflict,
                format!(
                    "repository {full_name} is already watched on {}",
                    source.name
                ),
            ));
        }
        let gh = self.github_for(source.id).await?;
        let info = gh.get_repo(&owner, &name).await.map_err(|e| match e {
            GitHubError::NotFound => err(
                ErrorKind::NotFound,
                format!(
                    "repository {full_name} not found on {}, or the token cannot see it",
                    source.name
                ),
            ),
            other => api_error(other, &source.name),
        })?;
        let repo =
            self.store()
                .insert_repo(source.id, &info.owner, &info.name, &info.default_branch)?;
        self.request_poll(PollCommand::Added(repo.id));
        self.emit(Event::RepoChanged { repo_id: repo.id });
        Ok(ResponseBody::Repo(repo))
    }

    fn remove_repo(&self, repo_id: i64) -> Result<ResponseBody, ApiError> {
        {
            let store = self.store();
            if store.repo(repo_id)?.is_none() {
                return Err(repo_not_found(repo_id));
            }
            store.delete_repo(repo_id)?;
        }
        self.request_poll(PollCommand::Removed(repo_id));
        self.emit(Event::RepoRemoved { repo_id });
        Ok(ResponseBody::Unit)
    }

    fn list_prs(&self, repo_id: i64, filter: DraftFilter) -> Result<ResponseBody, ApiError> {
        let store = self.store();
        if store.repo(repo_id)?.is_none() {
            return Err(repo_not_found(repo_id));
        }
        Ok(ResponseBody::Prs(store.pull_requests(repo_id, filter)?))
    }

    async fn get_diff(&self, repo_id: i64, number: u64) -> Result<ResponseBody, ApiError> {
        let (repo, pr) = {
            let store = self.store();
            let repo = store
                .repo(repo_id)?
                .ok_or_else(|| repo_not_found(repo_id))?;
            let pr = store.pull_request(repo_id, number)?.ok_or_else(|| {
                err(
                    ErrorKind::NotFound,
                    format!("no pull request #{number} in {}", repo.full_name()),
                )
            })?;
            (repo, pr)
        };
        let gh = self.github_for(repo.source_id).await?;
        let diff = gh
            .get_pull_diff(&repo.owner, &repo.name, number)
            .await
            .map_err(|e| match e {
                GitHubError::DiffTooLarge => err(
                    ErrorKind::DiffTooLarge,
                    format!("diff too large for GitHub to return; open {}", pr.html_url),
                ),
                other => api_error(other, &repo.source_name),
            })?;
        Ok(ResponseBody::Diff(diff))
    }

    fn source_named(&self, name: &str) -> Result<crate::model::Source, ApiError> {
        self.store()
            .source_by_name(name)?
            .ok_or_else(|| err(ErrorKind::NotFound, format!("no source named {name}")))
    }
}

fn repo_not_found(repo_id: i64) -> ApiError {
    err(ErrorKind::NotFound, format!("no repo with id {repo_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DraftFilter, SourceKind};
    use crate::protocol::{ErrorKind, Event, Request, ResponseBody};
    use crate::secrets::{MemoryTokenStore, SecretsError, Token, TokenStore};
    use crate::store::{NewSource, PullInput, Store};
    use crate::testing::{repo_json, user_json};
    use chrono::Utc;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc;
    use wiremock::matchers::{any, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn setup() -> (
        MockServer,
        Arc<Service>,
        Arc<MemoryTokenStore>,
        mpsc::UnboundedReceiver<PollCommand>,
    ) {
        let gh = MockServer::start().await;
        let tokens = Arc::new(MemoryTokenStore::default());
        let (svc, rx) = Service::new(Store::open_in_memory().unwrap(), tokens.clone());
        (gh, svc, tokens, rx)
    }

    async fn mock_user(gh: &MockServer, login: &str) {
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json(login)))
            .mount(gh)
            .await;
    }

    async fn mock_repo(gh: &MockServer, req_path: &str, owner: &str, name: &str) {
        Mock::given(method("GET"))
            .and(path(req_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo_json(owner, name)))
            .mount(gh)
            .await;
    }

    fn add_source(name: &str, api_url: &str, token: &str) -> Request {
        Request::AddSource {
            name: name.into(),
            kind: SourceKind::GitHub,
            host: None,
            api_url: Some(api_url.into()),
            token: Token::new(token),
        }
    }

    fn add_repo(source: &str, full_name: &str) -> Request {
        Request::AddRepo {
            source: source.into(),
            full_name: full_name.into(),
        }
    }

    async fn sources(svc: &Service) -> Vec<crate::model::Source> {
        let ResponseBody::Sources(s) = svc.handle(Request::ListSources).await.unwrap() else {
            panic!("expected Sources");
        };
        s
    }

    /// Adds source "gh" (as "octo") and repo acme/widgets; returns the repo.
    async fn seed(gh: &MockServer, svc: &Service) -> crate::model::Repo {
        mock_user(gh, "octo").await;
        mock_repo(gh, "/repos/acme/widgets", "acme", "widgets").await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        let ResponseBody::Repo(repo) = svc.handle(add_repo("gh", "acme/widgets")).await.unwrap()
        else {
            panic!("expected Repo");
        };
        repo
    }

    #[tokio::test]
    async fn add_source_verifies_token_and_stores_it_outside_sqlite() {
        let (gh, svc, tokens, _rx) = setup().await;
        mock_user(&gh, "octo").await;
        let r = svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        let ResponseBody::Source(s) = r else { panic!() };
        assert_eq!(s.login.as_deref(), Some("octo"));
        assert_eq!(tokens.get("gh").unwrap().unwrap().expose(), "t1");
    }

    #[tokio::test]
    async fn rejected_token_stores_nothing() {
        let (gh, svc, tokens, _rx) = setup().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&gh)
            .await;
        let err = svc
            .handle(add_source("gh", &gh.uri(), "bad"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Auth, "{err:?}");
        assert!(err.message.contains("set-token gh"), "{err:?}");
        assert!(sources(&svc).await.is_empty());
        assert!(tokens.get("gh").unwrap().is_none());
    }

    #[tokio::test]
    async fn duplicate_source_is_conflict_without_calling_github() {
        let (gh, svc, _tokens, _rx) = setup().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
            .expect(1)
            .mount(&gh)
            .await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        let err = svc
            .handle(add_source("gh", &gh.uri(), "t2"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Conflict, "{err:?}");
    }

    #[tokio::test]
    async fn add_repo_uses_canonical_name_and_requests_a_poll() {
        let (gh, svc, _tokens, mut rx) = setup().await;
        mock_user(&gh, "octo").await;
        mock_repo(&gh, "/repos/ACME/widgets", "acme", "Widgets").await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        let ResponseBody::Repo(repo) = svc.handle(add_repo("gh", "ACME/widgets")).await.unwrap()
        else {
            panic!("expected Repo");
        };
        assert_eq!(repo.full_name(), "acme/Widgets");
        assert_eq!(rx.try_recv(), Ok(PollCommand::Added(repo.id)));
    }

    #[tokio::test]
    async fn add_repo_unknown_source_is_not_found() {
        let (gh, svc, _tokens, _rx) = setup().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&gh)
            .await;
        let err = svc.handle(add_repo("nope", "a/b")).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
    }

    #[tokio::test]
    async fn add_repo_rejects_unsafe_path_segments() {
        let (gh, svc, _tokens, _rx) = setup().await;
        mock_user(&gh, "octo").await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&gh)
            .await;
        for bad in [
            "./x", "x/.", "../x", "x/..", "a/b/c", "a b/c", "a/b\tc", "a@b/c", "a/b:c", "a:b/c",
        ] {
            let err = svc.handle(add_repo("gh", bad)).await.unwrap_err();
            assert_eq!(err.kind, ErrorKind::Invalid, "{bad}: {err:?}");
        }
    }

    #[tokio::test]
    async fn unreachable_github_on_add_source_is_not_auth() {
        let (_gh, svc, tokens, _rx) = setup().await;
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let err = svc
            .handle(add_source("gh", &format!("http://127.0.0.1:{port}"), "t1"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::GitHub, "{err:?}");
        assert!(sources(&svc).await.is_empty());
        assert!(tokens.get("gh").unwrap().is_none());
    }

    #[tokio::test]
    async fn set_token_updates_login_and_requests_full_poll() {
        let (gh, svc, tokens, mut rx) = setup().await;
        mock_user(&gh, "octo").await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        let mut ev = svc.subscribe();
        gh.reset().await;
        mock_user(&gh, "octo2").await;
        svc.handle(Request::SetToken {
            name: "gh".into(),
            token: Token::new("t2"),
        })
        .await
        .unwrap();
        assert_eq!(sources(&svc).await[0].login.as_deref(), Some("octo2"));
        assert_eq!(tokens.get("gh").unwrap().unwrap().expose(), "t2");
        assert_eq!(rx.try_recv(), Ok(PollCommand::All));
        assert_eq!(ev.try_recv(), Ok(Event::SourcesChanged));
    }

    /// A token store that can block one `get` or one `set` until released.
    /// A gated `get` reads the token first, so it returns the value from
    /// before any write that lands while it waits.
    #[derive(Default)]
    struct GatedTokens {
        inner: MemoryTokenStore,
        gate_get: std::sync::atomic::AtomicBool,
        gate_set: std::sync::atomic::AtomicBool,
        gate: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    }

    impl GatedTokens {
        /// Arms the gate; returns (entered, release) for the test side.
        fn arm(
            &self,
            on_get: bool,
        ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
            let (etx, erx) = std::sync::mpsc::channel();
            let (rtx, rrx) = std::sync::mpsc::channel();
            *self.gate.lock().unwrap() = Some((etx, rrx));
            let flag = if on_get {
                &self.gate_get
            } else {
                &self.gate_set
            };
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            (erx, rtx)
        }

        fn wait(&self) {
            let (etx, rrx) = self.gate.lock().unwrap().take().unwrap();
            etx.send(()).unwrap();
            rrx.recv().unwrap();
        }
    }

    impl TokenStore for GatedTokens {
        fn set(&self, source: &str, token: &Token) -> Result<(), SecretsError> {
            self.inner.set(source, token)?;
            if self
                .gate_set
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.wait();
            }
            Ok(())
        }
        fn get(&self, source: &str) -> Result<Option<Token>, SecretsError> {
            let t = self.inner.get(source)?;
            if self
                .gate_get
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.wait();
            }
            Ok(t)
        }
        fn delete(&self, source: &str) -> Result<(), SecretsError> {
            self.inner.delete(source)
        }
    }

    async fn wait_entered(erx: std::sync::mpsc::Receiver<()>) {
        tokio::task::spawn_blocking(move || erx.recv().unwrap())
            .await
            .unwrap();
    }

    /// Mounts `/user` answering only for `Bearer {token}`.
    async fn mock_user_for(gh: &MockServer, token: &str, login: &str) {
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", format!("Bearer {token}").as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json(login)))
            .mount(gh)
            .await;
    }

    #[tokio::test]
    async fn requests_after_set_token_use_the_new_token() {
        let (gh, svc, _tokens, _rx) = setup().await;
        mock_user(&gh, "octo").await;
        svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
        gh.reset().await;
        mock_user_for(&gh, "t2", "octo2").await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/widgets"))
            .and(header("authorization", "Bearer t2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo_json("acme", "widgets")))
            .mount(&gh)
            .await;
        svc.handle(Request::SetToken {
            name: "gh".into(),
            token: Token::new("t2"),
        })
        .await
        .unwrap();
        svc.handle(add_repo("gh", "acme/widgets")).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_token_during_a_token_read_does_not_cache_the_old_token() {
        let gh = MockServer::start().await;
        let tokens = Arc::new(GatedTokens::default());
        tokens.inner.set("gh", &Token::new("t1")).unwrap();
        let store = Store::open_in_memory().unwrap();
        let src = store
            .insert_source(
                &NewSource {
                    name: "gh".into(),
                    kind: SourceKind::GitHub,
                    api_url: gh.uri().parse().unwrap(),
                },
                "octo",
            )
            .unwrap();
        let (svc, _rx) = Service::new(store, tokens.clone());
        mock_user_for(&gh, "t2", "octo2").await;

        // A cache miss reads t1, then waits while SetToken runs.
        let (erx, release) = tokens.arm(true);
        let s = Arc::clone(&svc);
        let read = tokio::spawn(async move { s.github_for(src.id).await.map(|_| ()) });
        wait_entered(erx).await;
        let s = Arc::clone(&svc);
        let set = tokio::spawn(async move {
            s.handle(Request::SetToken {
                name: "gh".into(),
                token: Token::new("t2"),
            })
            .await
        });
        // Give SetToken the chance to finish first, as it could before the fix.
        tokio::time::sleep(Duration::from_millis(300)).await;
        release.send(()).unwrap();
        read.await.unwrap().unwrap();
        set.await.unwrap().unwrap();

        let gh_client = svc.github_for(src.id).await.unwrap();
        let login = gh_client.current_user().await;
        assert_eq!(login.as_deref().ok(), Some("octo2"), "{login:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_token_drops_cached_client_even_if_login_update_fails() {
        let gh = MockServer::start().await;
        let tokens = Arc::new(GatedTokens::default());
        let (svc, _rx) = Service::new(Store::open_in_memory().unwrap(), tokens.clone());
        mock_user(&gh, "octo").await;
        let ResponseBody::Source(src) =
            svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap()
        else {
            panic!("expected Source");
        };
        // The row disappears while the new token is being stored.
        let (erx, release) = tokens.arm(false);
        let s = Arc::clone(&svc);
        let set = tokio::spawn(async move {
            s.handle(Request::SetToken {
                name: "gh".into(),
                token: Token::new("t2"),
            })
            .await
        });
        wait_entered(erx).await;
        svc.store().delete_source(src.id).unwrap();
        release.send(()).unwrap();
        let err = set.await.unwrap().unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
        // The cache holds no client built with the old token.
        let err = svc.github_for(src.id).await.map(|_| ()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
    }

    #[tokio::test]
    async fn remove_source_drops_cached_client() {
        let (gh, svc, _tokens, _rx) = setup().await;
        let repo = seed(&gh, &svc).await;
        svc.github_for(repo.source_id).await.unwrap();
        svc.handle(Request::RemoveSource { name: "gh".into() })
            .await
            .unwrap();
        let err = svc
            .github_for(repo.source_id)
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
    }

    #[tokio::test]
    async fn set_token_unknown_source_is_not_found() {
        let (_gh, svc, _tokens, _rx) = setup().await;
        let err = svc
            .handle(Request::SetToken {
                name: "nope".into(),
                token: Token::new("t"),
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
    }

    #[tokio::test]
    async fn subscribers_see_events_for_mutations() {
        let (gh, svc, _tokens, _rx) = setup().await;
        let mut ev = svc.subscribe();
        let repo = seed(&gh, &svc).await;
        assert_eq!(ev.try_recv(), Ok(Event::SourcesChanged));
        assert_eq!(ev.try_recv(), Ok(Event::RepoChanged { repo_id: repo.id }));
    }

    #[tokio::test]
    async fn remove_source_deletes_token_and_cascades() {
        let (gh, svc, tokens, mut rx) = setup().await;
        let repo = seed(&gh, &svc).await;
        let mut ev = svc.subscribe();
        let r = svc
            .handle(Request::RemoveSource { name: "gh".into() })
            .await
            .unwrap();
        assert_eq!(r, ResponseBody::Unit);
        assert!(tokens.get("gh").unwrap().is_none());
        assert_eq!(
            svc.handle(Request::ListRepos).await.unwrap(),
            ResponseBody::Repos(vec![])
        );
        assert_eq!(ev.try_recv(), Ok(Event::SourcesChanged));
        assert_eq!(ev.try_recv(), Ok(Event::RepoRemoved { repo_id: repo.id }));
        assert_eq!(rx.try_recv(), Ok(PollCommand::Added(repo.id)));
        assert_eq!(rx.try_recv(), Ok(PollCommand::Removed(repo.id)));
    }

    #[tokio::test]
    async fn remove_repo_requests_removal_and_emits() {
        let (gh, svc, _tokens, mut rx) = setup().await;
        let repo = seed(&gh, &svc).await;
        let _ = rx.try_recv();
        let mut ev = svc.subscribe();
        svc.handle(Request::RemoveRepo { repo_id: repo.id })
            .await
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(PollCommand::Removed(repo.id)));
        assert_eq!(ev.try_recv(), Ok(Event::RepoRemoved { repo_id: repo.id }));
        let err = svc
            .handle(Request::RemoveRepo { repo_id: repo.id })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
        let err = svc
            .handle(Request::ListPrs {
                repo_id: repo.id,
                filter: DraftFilter::Both,
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound, "{err:?}");
    }

    #[tokio::test]
    async fn get_diff_too_large_names_web_url() {
        let (gh, svc, _tokens, _rx) = setup().await;
        let repo = seed(&gh, &svc).await;
        let html_url = "https://github.com/acme/widgets/pull/1";
        let now = Utc::now();
        svc.store()
            .apply_open_pulls(
                repo.id,
                &[PullInput {
                    number: 1,
                    title: "t".into(),
                    author: "octo".into(),
                    draft: false,
                    head_sha: "abc".into(),
                    head_ref: "feature".into(),
                    base_ref: "main".into(),
                    body: None,
                    html_url: html_url.into(),
                    created_at: now,
                    updated_at: now,
                }],
                now,
            )
            .unwrap();
        Mock::given(method("GET"))
            .and(path("/repos/acme/widgets/pulls/1"))
            .respond_with(ResponseTemplate::new(406))
            .mount(&gh)
            .await;
        let err = svc
            .handle(Request::GetDiff {
                repo_id: repo.id,
                number: 1,
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::DiffTooLarge, "{err:?}");
        assert!(err.message.contains(html_url), "{err:?}");
    }

    #[tokio::test]
    async fn refresh_requests_polls() {
        let (_gh, svc, _tokens, mut rx) = setup().await;
        svc.handle(Request::Refresh { repo_id: Some(7) })
            .await
            .unwrap();
        svc.handle(Request::Refresh { repo_id: None })
            .await
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(PollCommand::Now(7)));
        assert_eq!(rx.try_recv(), Ok(PollCommand::All));
    }

    #[tokio::test]
    async fn hello_and_subscribe_belong_to_the_server() {
        let (_gh, svc, _tokens, _rx) = setup().await;
        for req in [Request::Hello { version: 1 }, Request::Subscribe] {
            let err = svc.handle(req).await.unwrap_err();
            assert_eq!(err.kind, ErrorKind::Invalid, "{err:?}");
        }
        assert_eq!(
            svc.handle(Request::Ping).await.unwrap(),
            ResponseBody::Pong {
                version: env!("CARGO_PKG_VERSION").into()
            }
        );
    }

    #[test]
    fn api_error_maps_kinds() {
        let e = api_error(GitHubError::Unauthorized, "gh");
        assert_eq!(e.kind, ErrorKind::Auth);
        assert_eq!(
            e.message,
            "token rejected for source gh; run repoman-cli source set-token gh"
        );
        let reset_at = Utc::now();
        let e = api_error(GitHubError::RateLimited { reset_at }, "gh");
        assert_eq!(e.kind, ErrorKind::RateLimited);
        assert!(e.message.contains(&reset_at.to_string()), "{e:?}");
        assert_eq!(
            api_error(GitHubError::DiffTooLarge, "gh").kind,
            ErrorKind::DiffTooLarge
        );
        let e = api_error(GitHubError::Transport("boom".into()), "gh");
        assert_eq!(e.kind, ErrorKind::GitHub);
        assert_eq!(e.message, GitHubError::Transport("boom".into()).to_string());
    }

    #[tokio::test]
    async fn shutdown_flips_signal() {
        let (_gh, svc, _tokens, _rx) = setup().await;
        let mut s = svc.shutdown_signal();
        svc.handle(Request::Shutdown).await.unwrap();
        assert!(*s.borrow_and_update());
    }

    #[tokio::test]
    async fn stopped_returns_at_once_when_already_shut_down() {
        let (_gh, svc, _tokens, _rx) = setup().await;
        svc.handle(Request::Shutdown).await.unwrap();
        let mut rx = svc.shutdown_signal();
        tokio::time::timeout(Duration::from_secs(1), stopped(&mut rx))
            .await
            .expect("stopped() should return when shutdown is already true");
    }
}
