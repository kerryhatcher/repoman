//! Test fixtures shared by core tests and, via the `test-support` feature, other crates.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::client::Client;
use crate::model::{Repo, Source, SourceKind};
use crate::paths::Paths;
use crate::poller;
use crate::secrets::{MemoryTokenStore, Token, TokenStore};
use crate::server;
use crate::service::{PollCommand, Service};
use crate::store::Store;

/// A GitHub user object.
pub fn user_json(login: &str) -> Value {
    json!({ "login": login, "id": 1, "type": "User" })
}

/// A GitHub repository object with default branch `main`.
pub fn repo_json(owner: &str, name: &str) -> Value {
    json!({
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "owner": { "login": owner },
        "default_branch": "main",
        "private": false,
        "html_url": format!("https://github.com/{owner}/{name}"),
    })
}

/// A GitHub pull request object in the shape of the REST API.
pub fn pull_json(number: u64, title: &str, draft: bool, head_sha: &str) -> Value {
    json!({
        "number": number,
        "title": title,
        "user": { "login": "octo" },
        "state": "open",
        "draft": draft,
        "head": { "sha": head_sha, "ref": "feature" },
        "base": { "ref": "main" },
        "body": null,
        "html_url": format!("https://github.com/acme/widgets/pull/{number}"),
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "merged_at": null,
    })
}

/// The three open pull requests [`TestDaemon::seed`] serves: PR 1 ready
/// "Add widgets", PR 2 draft "WIP: gears", PR 3 ready "Fix bolts".
pub fn seed_pulls() -> Vec<Value> {
    vec![
        pull_json(1, "Add widgets", false, "sha1"),
        pull_json(2, "WIP: gears", true, "sha2"),
        pull_json(3, "Fix bolts", false, "sha3"),
    ]
}

/// The diff [`TestDaemon::seed`] serves for PR 1.
pub const SEED_DIFF: &str = "diff --git a/widgets.rs b/widgets.rs
--- a/widgets.rs
+++ b/widgets.rs
@@ -1 +1,2 @@
 fn widget() {}
+fn gadget() {}
";

/// Awaits `f` for at most 5 seconds, panicking with "timed out" if it takes longer.
///
/// Wrap every test await that waits on the other side of a socket or channel,
/// so a bug fails the test instead of hanging the run.
pub async fn within<F: std::future::Future>(f: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(5), f)
        .await
        .expect("timed out")
}

/// An in-process service on a tempdir socket, with a mock GitHub and no poller.
pub struct TestDaemon {
    pub paths: Paths,
    pub github: MockServer,
    pub service: Arc<Service>,
    pub tokens: Arc<MemoryTokenStore>,
    /// The poll channel from [`Service::new`], for a test that runs the poller.
    pub poll_commands: std::sync::Mutex<Option<mpsc::UnboundedReceiver<PollCommand>>>,
    _home: TempDir,
    _server: JoinHandle<()>,
}

/// What [`TestDaemon::seed`] created.
pub struct Seed {
    pub source: Source,
    pub repo: Repo,
}

impl TestDaemon {
    /// Binds a socket in a fresh tempdir and serves it in-process.
    pub async fn start() -> TestDaemon {
        let home = tempfile::tempdir().expect("tempdir");
        let paths = Paths::in_dir(home.path());
        let github = MockServer::start().await;
        let tokens = Arc::new(MemoryTokenStore::default());
        let store = Store::open(&paths.db).expect("open store");
        let (service, poll_rx) = Service::new(store, Arc::clone(&tokens) as Arc<dyn TokenStore>);
        let listener = server::bind(&paths).expect("bind socket");
        let svc = Arc::clone(&service);
        let server = tokio::spawn(async move {
            let _ = server::serve(listener, svc).await;
        });
        TestDaemon {
            paths,
            github,
            service,
            tokens,
            poll_commands: std::sync::Mutex::new(Some(poll_rx)),
            _home: home,
            _server: server,
        }
    }

    pub fn client(&self) -> Client {
        Client::new(&self.paths)
    }

    pub fn home(&self) -> &Path {
        &self.paths.home
    }

    /// Adds source `gh` and repo `acme/widgets` with three PRs, polled once.
    ///
    /// Every mock is mounted at priority 10, so a test's own mock at the
    /// default priority (5) answers the same request instead.
    pub async fn seed(&self) -> Seed {
        let get = |p: &str| Mock::given(method("GET")).and(path(p));
        let pulls = ResponseTemplate::new(200)
            .set_body_json(Value::Array(seed_pulls()))
            .insert_header("etag", "\"e1\"");
        let mocks = [
            (
                get("/user"),
                ResponseTemplate::new(200).set_body_json(user_json("octo")),
            ),
            (
                get("/repos/acme/widgets"),
                ResponseTemplate::new(200).set_body_json(repo_json("acme", "widgets")),
            ),
            (get("/repos/acme/widgets/pulls"), pulls),
            (
                get("/repos/acme/widgets/pulls/1")
                    .and(header("accept", "application/vnd.github.diff")),
                ResponseTemplate::new(200).set_body_string(SEED_DIFF),
            ),
        ];
        for (builder, resp) in mocks {
            builder
                .respond_with(resp)
                .with_priority(10)
                .mount(&self.github)
                .await;
        }

        let client = self.client();
        let source = client
            .add_source(
                "gh".into(),
                SourceKind::GitHub,
                None,
                Some(self.github.uri()),
                Token::new("t1"),
            )
            .await
            .expect("seed add_source");
        let repo = client
            .add_repo("gh".into(), "acme/widgets".into())
            .await
            .expect("seed add_repo");
        poller::poll_repo(&self.service, repo.id)
            .await
            .expect("seed poll");
        if let Some(rx) = self.poll_commands.lock().expect("poll lock").as_mut() {
            while rx.try_recv().is_ok() {}
        }
        let repo = self
            .service
            .store()
            .repo(repo.id)
            .expect("seed read repo")
            .expect("seed repo exists");
        Seed { source, repo }
    }
}
