//! Application state, messages and the update loop.

use std::collections::HashSet;
use std::time::Duration;

use iced::futures::{SinkExt, Stream};
use iced::widget::{button, column, container, row, text};
use iced::{Element, Length, Subscription, Task};
use repoman_core::client::{Client, EventStream, connect_or_start};
use repoman_core::diff::{Diff, parse};
use repoman_core::gor_login::{self, GorLogin};
use repoman_core::model::{
    DraftFilter, PrChangeKind, PullRequest, Repo, RepoSummary, Source, SourceKind, parse_full_name,
};
use repoman_core::paths::Paths;
use repoman_core::protocol::Event;
use repoman_core::secrets::Token;

use crate::screens;
use crate::screens::add_repo::AddRepoForm;
use crate::screens::add_source::AddSourceForm;

/// How long the event stream waits before reconnecting.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// Files with more diff lines than this start collapsed.
const COLLAPSE_OVER_LINES: usize = 400;

/// Which screen is showing.
#[derive(Debug, Clone)]
pub enum Screen {
    Repos,
    Prs { repo_id: i64 },
    Pr { repo_id: i64, number: u64 },
}

/// The open PR's diff.
#[derive(Debug, Clone)]
pub enum DiffState {
    NotLoaded,
    Loading,
    Loaded(Diff),
    Failed(String),
}

/// The state of the link to the daemon.
#[derive(Debug, Clone)]
pub enum Connection {
    Connecting,
    Connected,
    Disconnected(String),
}

pub struct App {
    pub client: Option<Client>,
    pub connection: Connection,
    /// Whether the event subscription is live (it has sent `Resync`).
    pub stream_up: bool,
    pub screen: Screen,
    pub filter: DraftFilter,
    pub repos: Vec<RepoSummary>,
    pub repos_loading: bool,
    pub prs: Vec<PullRequest>,
    pub prs_loading: bool,
    /// The open PR, once loaded.
    pub pr: Option<PullRequest>,
    /// Why the open PR failed to load, shown in place of "Loading PR…".
    pub pr_error: Option<String>,
    pub diff: DiffState,
    /// Indexes of the diff files that are collapsed.
    pub collapsed: HashSet<usize>,
    pub add_repo: AddRepoForm,
    pub add_source: AddSourceForm,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Message {
    Connected(Result<Client, String>),
    Event(Event),
    StreamLost(String),
    ReposLoaded(Result<Vec<RepoSummary>, String>),
    FilterChanged(DraftFilter),
    OpenRepo(i64),
    /// The PRs of one repo (by id), fetched with this filter, finished loading.
    PrsLoaded(i64, DraftFilter, Result<Vec<PullRequest>, String>),
    /// Open one PR: repo id and PR number.
    OpenPr(i64, u64),
    /// The PR keyed by `(repo_id, number)` finished loading.
    PrLoaded((i64, u64), Result<PullRequest, String>),
    /// The raw diff of the PR keyed by `(repo_id, number)` finished loading.
    DiffLoaded((i64, u64), Result<String, String>),
    /// Collapse or expand the diff file at this index.
    ToggleFile(usize),
    Back,
    Refresh,
    Refreshed(Result<(), String>),
    /// Open the add-repo panel and load the sources.
    AddRepoOpen,
    AddRepoSources(Result<Vec<Source>, String>),
    /// A source was picked, by name.
    AddRepoSource(String),
    AddRepoName(String),
    AddRepoSubmit,
    AddRepoDone(Result<Repo, String>),
    AddRepoCancel,
    /// Open the add-source panel.
    AddSourceOpen,
    AddSourceName(String),
    AddSourceKind(SourceKind),
    AddSourceHost(String),
    AddSourceApiUrl(String),
    /// The typed token. `Token` keeps it out of `Debug` output.
    AddSourceToken(Token),
    AddSourceSubmit,
    /// The logins gor has stored, loaded when the panel opens.
    GorLoginsLoaded(Result<Vec<GorLogin>, String>),
    /// A gor login was picked; its token is read next.
    AddSourceUseGor(GorLogin),
    /// gor's token for the picked login, or why there is none.
    AddSourceGorToken(GorLogin, Result<Option<Token>, String>),
    AddSourceDone(Result<Source, String>),
    AddSourceCancel,
    DismissError,
}

impl App {
    pub fn new() -> (App, Task<Message>) {
        let app = App {
            client: None,
            connection: Connection::Connecting,
            stream_up: false,
            screen: Screen::Repos,
            filter: DraftFilter::Ready,
            repos: Vec::new(),
            repos_loading: false,
            prs: Vec::new(),
            prs_loading: false,
            pr: None,
            pr_error: None,
            diff: DiffState::NotLoaded,
            collapsed: HashSet::new(),
            add_repo: AddRepoForm::default(),
            add_source: AddSourceForm::default(),
            error: None,
        };
        let connect = Task::perform(
            async {
                let paths = Paths::from_env().map_err(|e| e.to_string())?;
                connect_or_start(&paths).await.map_err(|e| e.to_string())
            },
            Message::Connected,
        );
        (app, connect)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Connected(Ok(client)) => {
                self.client = Some(client);
                self.connection = Connection::Connected;
                self.load_repos()
            }
            Message::Connected(Err(e)) => {
                self.connection = Connection::Disconnected(e);
                Task::none()
            }
            Message::Event(event) => self.on_event(event),
            Message::StreamLost(e) => {
                if self.stream_up {
                    self.connection = Connection::Disconnected(e);
                }
                self.stream_up = false;
                Task::none()
            }
            Message::ReposLoaded(result) => {
                self.repos_loading = false;
                match result {
                    Ok(repos) => self.repos = repos,
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            Message::FilterChanged(filter) => {
                self.filter = filter;
                self.load_prs()
            }
            Message::OpenRepo(repo_id) => {
                self.screen = Screen::Prs { repo_id };
                self.prs.clear();
                self.load_prs()
            }
            Message::PrsLoaded(repo_id, filter, result) => {
                let open = matches!(self.screen, Screen::Prs { repo_id: open } if open == repo_id);
                // A reply for a filter the user has since changed is stale.
                if !open || filter != self.filter {
                    return Task::none();
                }
                self.prs_loading = false;
                match result {
                    Ok(prs) => self.prs = prs,
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            Message::OpenPr(repo_id, number) => {
                self.screen = Screen::Pr { repo_id, number };
                self.close_pr();
                Task::batch([self.load_pr(), self.load_diff()])
            }
            Message::PrLoaded(key, result) => {
                if self.open_pr() != Some(key) {
                    return Task::none();
                }
                match result {
                    Ok(pr) => {
                        self.pr = Some(pr);
                        self.pr_error = None;
                    }
                    // A failed reload of a PR on screen goes to the banner.
                    Err(e) if self.pr.is_some() => self.error = Some(e),
                    Err(e) => self.pr_error = Some(e),
                }
                Task::none()
            }
            Message::DiffLoaded(key, result) => {
                if self.open_pr() != Some(key) {
                    return Task::none();
                }
                self.diff = match result {
                    Ok(raw) => {
                        let diff = parse(&raw);
                        self.collapsed = diff
                            .files
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| f.line_count() > COLLAPSE_OVER_LINES)
                            .map(|(i, _)| i)
                            .collect();
                        DiffState::Loaded(diff)
                    }
                    Err(e) => DiffState::Failed(e),
                };
                Task::none()
            }
            Message::ToggleFile(index) => {
                if !self.collapsed.remove(&index) {
                    self.collapsed.insert(index);
                }
                Task::none()
            }
            Message::Back => match self.screen {
                Screen::Pr { repo_id, .. } => {
                    self.screen = Screen::Prs { repo_id };
                    self.close_pr();
                    // The list ignored events while the PR was open.
                    self.load_prs()
                }
                Screen::Prs { .. } => {
                    self.screen = Screen::Repos;
                    self.prs.clear();
                    self.prs_loading = false;
                    Task::none()
                }
                Screen::Repos => Task::none(),
            },
            Message::Refresh => match self.client.clone() {
                Some(client) => Task::perform(
                    async move { client.refresh(None).await.map_err(|e| e.to_string()) },
                    Message::Refreshed,
                ),
                None => Task::none(),
            },
            Message::Refreshed(Ok(())) => Task::none(),
            Message::Refreshed(Err(e)) => {
                self.error = Some(e);
                Task::none()
            }
            Message::AddRepoOpen => {
                self.add_repo.open = true;
                self.add_repo.error = None;
                if self.client.is_none() {
                    self.add_repo.error = Some("not connected to the service".into());
                    return Task::none();
                }
                self.load_sources()
            }
            Message::AddRepoSources(result) => {
                match result {
                    Ok(sources) => {
                        let form = &mut self.add_repo;
                        let kept = form
                            .source
                            .as_ref()
                            .is_some_and(|name| sources.iter().any(|s| &s.name == name));
                        if !kept {
                            form.source = sources.first().map(|s| s.name.clone());
                        }
                        form.sources = sources;
                    }
                    Err(e) => self.add_repo.error = Some(e),
                }
                Task::none()
            }
            Message::AddRepoSource(name) => {
                self.add_repo.source = Some(name);
                Task::none()
            }
            Message::AddRepoName(name) => {
                self.add_repo.full_name = name;
                self.add_repo.error = None;
                Task::none()
            }
            Message::AddRepoSubmit => self.submit_add_repo(),
            Message::AddRepoDone(result) => {
                if !self.add_repo.open {
                    return Task::none();
                }
                match result {
                    // The repo grid refreshes from the `RepoChanged` event.
                    Ok(_repo) => self.add_repo = AddRepoForm::default(),
                    Err(e) => {
                        self.add_repo.submitting = false;
                        self.add_repo.error = Some(e);
                    }
                }
                Task::none()
            }
            Message::AddRepoCancel => {
                self.add_repo = AddRepoForm::default();
                Task::none()
            }
            Message::AddSourceOpen => {
                self.add_source.open = true;
                self.add_source.error = None;
                Task::perform(
                    async { gor_login::stored_logins().await.map_err(|e| e.to_string()) },
                    Message::GorLoginsLoaded,
                )
            }
            Message::GorLoginsLoaded(result) => {
                // A missing or unreadable gor config is not an error here: the
                // shortcut just is not offered.
                if self.add_source.open {
                    self.add_source.gor_logins = result.unwrap_or_default();
                }
                Task::none()
            }
            Message::AddSourceUseGor(login) => {
                if self.add_source.submitting {
                    return Task::none();
                }
                self.add_source.error = None;
                let host = login.host.clone();
                Task::perform(
                    async move { gor_login::token_for(&host).await.map_err(|e| e.to_string()) },
                    move |result| Message::AddSourceGorToken(login.clone(), result),
                )
            }
            Message::AddSourceGorToken(login, result) => {
                // The panel may have been closed or submitted while the keychain answered.
                if !self.add_source.open || self.add_source.submitting {
                    return Task::none();
                }
                match result {
                    Ok(Some(token)) => self.add_source.apply_gor(&login, &token),
                    Ok(None) => {
                        self.add_source.error = Some(format!(
                            "gor has no token for {}; run: gor auth login --hostname {}",
                            login.host, login.host
                        ));
                    }
                    Err(e) => self.add_source.error = Some(e),
                }
                Task::none()
            }
            Message::AddSourceName(name) => {
                self.add_source.name = name;
                self.add_source.error = None;
                Task::none()
            }
            Message::AddSourceKind(kind) => {
                self.add_source.kind = Some(kind);
                self.add_source.error = None;
                Task::none()
            }
            Message::AddSourceHost(host) => {
                self.add_source.host = host;
                self.add_source.error = None;
                Task::none()
            }
            Message::AddSourceApiUrl(url) => {
                self.add_source.api_url = url;
                self.add_source.error = None;
                Task::none()
            }
            Message::AddSourceToken(token) => {
                self.add_source.token = token.expose().to_owned();
                self.add_source.error = None;
                Task::none()
            }
            Message::AddSourceSubmit => self.submit_add_source(),
            Message::AddSourceDone(result) => {
                if !self.add_source.open {
                    return Task::none();
                }
                match result {
                    // The repo grid refreshes from the `SourcesChanged` event.
                    Ok(_source) => {
                        self.add_source = AddSourceForm::default();
                        self.load_sources()
                    }
                    Err(e) => {
                        self.add_source.submitting = false;
                        self.add_source.error = Some(e);
                        Task::none()
                    }
                }
            }
            Message::AddSourceCancel => {
                self.add_source = AddSourceForm::default();
                Task::none()
            }
            Message::DismissError => {
                self.error = None;
                Task::none()
            }
        }
    }

    /// Validates the add-repo form locally, then sends `AddRepo`. A second
    /// submit while one is in flight does nothing.
    fn submit_add_repo(&mut self) -> Task<Message> {
        let form = &mut self.add_repo;
        if form.submitting {
            return Task::none();
        }
        let Some(source) = form.source.clone() else {
            form.error = Some("choose a source".into());
            return Task::none();
        };
        let (owner, name) = match parse_full_name(form.full_name.trim()) {
            Ok(parts) => parts,
            Err(e) => {
                form.error = Some(e.to_string());
                return Task::none();
            }
        };
        let Some(client) = self.client.clone() else {
            form.error = Some("not connected to the service".into());
            return Task::none();
        };
        form.submitting = true;
        form.error = None;
        let full_name = format!("{owner}/{name}");
        Task::perform(
            async move {
                client
                    .add_repo(source, full_name)
                    .await
                    .map_err(|e| e.to_string())
            },
            Message::AddRepoDone,
        )
    }

    /// Reloads the sources the add-repo panel offers.
    fn load_sources(&self) -> Task<Message> {
        let Some(client) = self.client.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { client.sources().await.map_err(|e| e.to_string()) },
            Message::AddRepoSources,
        )
    }

    /// Checks the add-source form locally, then sends `AddSource`; the daemon
    /// validates it and verifies the token. A second submit while one is in
    /// flight does nothing.
    fn submit_add_source(&mut self) -> Task<Message> {
        let form = &mut self.add_source;
        if form.submitting {
            return Task::none();
        }
        let req = match form.request() {
            Ok(req) => req,
            Err(e) => {
                form.error = Some(e);
                return Task::none();
            }
        };
        let Some(client) = self.client.clone() else {
            form.error = Some("not connected to the service".into());
            return Task::none();
        };
        form.submitting = true;
        form.error = None;
        Task::perform(
            async move {
                client
                    .add_source(req.name, req.kind, req.host, req.api_url, req.token)
                    .await
                    .map_err(|e| e.to_string())
            },
            Message::AddSourceDone,
        )
    }

    fn on_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Resync => {
                if self.client.is_none() {
                    match Paths::from_env() {
                        Ok(paths) => self.client = Some(Client::new(&paths)),
                        Err(e) => {
                            self.connection = Connection::Disconnected(e.to_string());
                            return Task::none();
                        }
                    }
                }
                self.stream_up = true;
                self.connection = Connection::Connected;
                Task::batch([
                    self.load_repos(),
                    self.load_prs(),
                    self.load_pr(),
                    self.load_diff(),
                ])
            }
            Event::RepoRemoved { repo_id } => {
                let open = match self.screen {
                    Screen::Prs { repo_id } | Screen::Pr { repo_id, .. } => Some(repo_id),
                    Screen::Repos => None,
                };
                if open == Some(repo_id) {
                    self.screen = Screen::Repos;
                    self.prs.clear();
                    self.prs_loading = false;
                    self.close_pr();
                }
                self.load_repos()
            }
            Event::SourcesChanged | Event::RepoChanged { .. } => self.load_repos(),
            Event::PrChanged { change } => match self.screen {
                Screen::Prs { repo_id } if repo_id == change.repo_id => self.load_prs(),
                Screen::Pr { repo_id, number }
                    if repo_id == change.repo_id && number == change.number =>
                {
                    if matches!(change.kind, PrChangeKind::HeadMoved { .. }) {
                        Task::batch([self.load_pr(), self.load_diff()])
                    } else {
                        self.load_pr()
                    }
                }
                _ => Task::none(),
            },
            Event::PollFailed { .. } => Task::none(),
        }
    }

    /// Fetches the repo list, marking it as loading until `ReposLoaded`.
    fn load_repos(&mut self) -> Task<Message> {
        let Some(client) = self.client.clone() else {
            return Task::none();
        };
        self.repos_loading = true;
        Task::perform(
            async move { client.repos().await.map_err(|e| e.to_string()) },
            Message::ReposLoaded,
        )
    }

    /// Fetches the open repo's PRs with the current filter. Does nothing
    /// unless the PR screen is showing.
    fn load_prs(&mut self) -> Task<Message> {
        let Screen::Prs { repo_id } = self.screen else {
            return Task::none();
        };
        let Some(client) = self.client.clone() else {
            return Task::none();
        };
        self.prs_loading = true;
        let filter = self.filter;
        Task::perform(
            async move { client.prs(repo_id, filter).await.map_err(|e| e.to_string()) },
            move |result| Message::PrsLoaded(repo_id, filter, result),
        )
    }

    /// The `(repo_id, number)` of the open PR, if the PR screen is showing.
    fn open_pr(&self) -> Option<(i64, u64)> {
        match self.screen {
            Screen::Pr { repo_id, number } => Some((repo_id, number)),
            _ => None,
        }
    }

    /// Forgets the open PR's data.
    fn close_pr(&mut self) {
        self.pr = None;
        self.pr_error = None;
        self.diff = DiffState::NotLoaded;
        self.collapsed.clear();
    }

    /// Fetches the open PR. Does nothing unless the PR screen is showing.
    fn load_pr(&self) -> Task<Message> {
        let (Some(key), Some(client)) = (self.open_pr(), self.client.clone()) else {
            return Task::none();
        };
        let (repo_id, number) = key;
        Task::perform(
            async move { client.pr(repo_id, number).await.map_err(|e| e.to_string()) },
            move |result| Message::PrLoaded(key, result),
        )
    }

    /// Fetches the open PR's diff, marking it as loading until `DiffLoaded`.
    /// Does nothing unless the PR screen is showing.
    fn load_diff(&mut self) -> Task<Message> {
        let (Some(key), Some(client)) = (self.open_pr(), self.client.clone()) else {
            return Task::none();
        };
        self.diff = DiffState::Loading;
        let (repo_id, number) = key;
        Task::perform(
            async move {
                client
                    .diff(repo_id, number)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::DiffLoaded(key, result),
        )
    }

    pub fn view(&self) -> Element<'_, Message> {
        let screen = match &self.screen {
            Screen::Repos => screens::repos::view(self),
            Screen::Prs { repo_id } => screens::prs::view(self, *repo_id),
            Screen::Pr { number, .. } => screens::pr::view(self, *number),
        };
        let mut page = column![].spacing(12).padding(16);
        if let Some(e) = &self.error {
            page = page.push(
                container(
                    row![
                        text(e).style(text::danger).width(Length::Fill),
                        button("Dismiss").on_press(Message::DismissError),
                    ]
                    .spacing(12),
                )
                .padding(8)
                .style(container::bordered_box),
            );
        }
        page.push(screen).into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run(event_stream)
    }
}

/// Forwards daemon events forever, reconnecting after a loss.
///
/// Each reconnect starts the service if it is not running. That revives a
/// service someone stopped by hand (`repoman-cli service stop`) while the GUI
/// is open; for a GUI that is the right trade, since a window that shows
/// "disconnected" until it is restarted is worse.
fn event_stream() -> impl Stream<Item = Message> {
    iced::stream::channel(100, async |mut out| {
        loop {
            let lost = match Paths::from_env() {
                Err(e) => e.to_string(),
                Ok(paths) => match subscribe_or_start(&paths).await {
                    Err(e) => e,
                    Ok(mut events) => {
                        let _ = out.send(Message::Event(Event::Resync)).await;
                        loop {
                            match events.next().await {
                                Some(Ok(event)) => {
                                    let _ = out.send(Message::Event(event)).await;
                                }
                                Some(Err(e)) => break e.to_string(),
                                None => break "the service closed the event stream".to_string(),
                            }
                        }
                    }
                },
            };
            let _ = out.send(Message::StreamLost(lost)).await;
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    })
}

/// Connects to the service, starting it if needed, and subscribes.
async fn subscribe_or_start(paths: &Paths) -> Result<EventStream, String> {
    let client = connect_or_start(paths).await.map_err(|e| e.to_string())?;
    client.subscribe().await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repoman_core::client::Client;
    use repoman_core::model::{DraftFilter, PrChange, PrChangeKind, PrState, PullRequest};
    use repoman_core::paths::Paths;
    use repoman_core::protocol::Event;
    use repoman_core::secrets::Token;

    use super::*;

    fn connected_app() -> App {
        App {
            client: Some(Client::new(&Paths::in_dir(Path::new("/nonexistent")))),
            connection: Connection::Connected,
            stream_up: true,
            screen: Screen::Repos,
            filter: DraftFilter::Ready,
            repos: Vec::new(),
            repos_loading: false,
            prs: Vec::new(),
            prs_loading: false,
            pr: None,
            pr_error: None,
            diff: DiffState::NotLoaded,
            collapsed: HashSet::new(),
            add_repo: AddRepoForm::default(),
            add_source: AddSourceForm::default(),
            error: None,
        }
    }

    fn sample_pr(repo_id: i64) -> PullRequest {
        let now = chrono::Utc::now();
        PullRequest {
            repo_id,
            number: 1,
            title: "t".into(),
            author: "a".into(),
            state: PrState::Open,
            draft: false,
            head_sha: "abcdef1234".into(),
            head_ref: "h".into(),
            base_ref: "main".into(),
            body: None,
            html_url: "https://example.com".into(),
            created_at: now,
            updated_at: now,
            closed_at: None,
            merged_at: None,
        }
    }

    /// A diff whose file 0 has 3 lines and file 1 has 450 added lines.
    fn two_file_diff() -> String {
        let mut raw = String::from(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n ctx\n-old\n+new\n",
        );
        raw.push_str("diff --git a/big.rs b/big.rs\nnew file mode 100644\n--- /dev/null\n+++ b/big.rs\n@@ -0,0 +1,450 @@\n");
        for i in 0..450 {
            raw.push_str(&format!("+line {i}\n"));
        }
        raw
    }

    fn pr_screen_app() -> App {
        let mut a = connected_app();
        a.screen = Screen::Pr {
            repo_id: 4,
            number: 1,
        };
        a.diff = DiffState::Loading;
        a
    }

    #[test]
    fn opening_pr_loads_pr_and_diff() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        a.collapsed.insert(3);
        let _ = a.update(Message::OpenPr(4, 1));
        assert!(matches!(
            a.screen,
            Screen::Pr {
                repo_id: 4,
                number: 1
            }
        ));
        assert!(matches!(a.diff, DiffState::Loading));
        assert!(a.pr.is_none() && a.collapsed.is_empty());
    }

    #[test]
    fn pr_loaded_is_stored() {
        let mut a = pr_screen_app();
        let _ = a.update(Message::PrLoaded((4, 1), Ok(sample_pr(4))));
        assert_eq!(a.pr.as_ref().map(|p| p.number), Some(1));
    }

    #[test]
    fn failed_pr_load_replaces_loading_text() {
        let mut a = pr_screen_app();
        let _ = a.update(Message::PrLoaded((4, 1), Err("gone".into())));
        assert_eq!(a.pr_error.as_deref(), Some("gone"));
        assert!(a.pr.is_none());
        // A later success clears it; leaving the PR forgets it.
        let _ = a.update(Message::PrLoaded((4, 1), Ok(sample_pr(4))));
        assert_eq!(a.pr_error, None);
        // A failed reload keeps the PR and shows the banner.
        let _ = a.update(Message::PrLoaded((4, 1), Err("again".into())));
        assert!(a.pr.is_some());
        assert_eq!(a.error.as_deref(), Some("again"));
        a.pr = None;
        let _ = a.update(Message::PrLoaded((4, 1), Err("gone".into())));
        let _ = a.update(Message::Back);
        assert_eq!(a.pr_error, None);
    }

    #[test]
    fn prs_loaded_for_an_old_filter_is_dropped() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        let _ = a.update(Message::FilterChanged(DraftFilter::Both));
        let _ = a.update(Message::FilterChanged(DraftFilter::Draft));
        // The Both reply arrives after the switch to Draft.
        let _ = a.update(Message::PrsLoaded(
            4,
            DraftFilter::Both,
            Ok(vec![sample_pr(4)]),
        ));
        assert!(a.prs.is_empty());
        assert!(a.prs_loading);
        let _ = a.update(Message::PrsLoaded(4, DraftFilter::Draft, Ok(vec![])));
        assert!(!a.prs_loading);
    }

    #[test]
    fn large_files_start_collapsed() {
        let mut a = pr_screen_app();
        let _ = a.update(Message::DiffLoaded((4, 1), Ok(two_file_diff())));
        let DiffState::Loaded(diff) = &a.diff else {
            panic!("diff not loaded: {:?}", a.diff);
        };
        assert_eq!(diff.files.len(), 2);
        assert_eq!(a.collapsed, HashSet::from([1]));
    }

    #[test]
    fn toggle_file_flips_collapse() {
        let mut a = pr_screen_app();
        assert!(a.collapsed.is_empty());
        let _ = a.update(Message::ToggleFile(0));
        assert_eq!(a.collapsed, HashSet::from([0]));
        let _ = a.update(Message::ToggleFile(0));
        assert!(a.collapsed.is_empty());
    }

    #[test]
    fn back_from_pr_returns_to_pr_grid() {
        let mut a = pr_screen_app();
        a.pr = Some(sample_pr(4));
        let _ = a.update(Message::Back);
        assert!(matches!(a.screen, Screen::Prs { repo_id: 4 }));
        assert!(a.prs_loading);
        assert!(a.pr.is_none() && matches!(a.diff, DiffState::NotLoaded));
    }

    #[test]
    fn head_moved_reloads_diff() {
        let mut a = pr_screen_app();
        a.diff = DiffState::Loaded(repoman_core::diff::parse(&two_file_diff()));
        let change = PrChange {
            repo_id: 4,
            number: 1,
            kind: PrChangeKind::HeadMoved {
                from: "a".into(),
                to: "b".into(),
            },
        };
        let _ = a.update(Message::Event(Event::PrChanged { change }));
        assert!(matches!(a.diff, DiffState::Loading));
    }

    #[test]
    fn other_change_to_open_pr_keeps_diff() {
        let mut a = pr_screen_app();
        a.diff = DiffState::Loaded(repoman_core::diff::parse(&two_file_diff()));
        let change = PrChange {
            repo_id: 4,
            number: 1,
            kind: PrChangeKind::Updated,
        };
        let _ = a.update(Message::Event(Event::PrChanged { change }));
        assert!(matches!(a.diff, DiffState::Loaded(_)));
    }

    #[test]
    fn resync_on_pr_screen_reloads_pr_and_diff() {
        let mut a = pr_screen_app();
        a.diff = DiffState::Loaded(repoman_core::diff::parse(&two_file_diff()));
        let _ = a.update(Message::Event(Event::Resync));
        assert!(matches!(a.diff, DiffState::Loading));
        assert!(a.repos_loading);
    }

    #[test]
    fn removing_repo_from_pr_screen_returns_to_grid() {
        let mut a = pr_screen_app();
        let _ = a.update(Message::Event(Event::RepoRemoved { repo_id: 4 }));
        assert!(matches!(a.screen, Screen::Repos));
        assert!(matches!(a.diff, DiffState::NotLoaded));
    }

    #[test]
    fn diff_too_large_shows_message() {
        let mut a = pr_screen_app();
        let msg =
            "diff too large for GitHub to return; open https://github.com/acme/widgets/pull/1";
        let _ = a.update(Message::DiffLoaded((4, 1), Err(msg.into())));
        let DiffState::Failed(shown) = &a.diff else {
            panic!("diff not failed: {:?}", a.diff);
        };
        assert!(shown.contains("https://github.com/acme/widgets/pull/1"));
    }

    #[test]
    fn stale_diff_response_is_dropped() {
        let mut a = pr_screen_app();
        let _ = a.update(Message::DiffLoaded((4, 2), Ok(two_file_diff())));
        assert!(matches!(a.diff, DiffState::Loading));
        let _ = a.update(Message::PrLoaded((4, 2), Ok(sample_pr(4))));
        assert!(a.pr.is_none());
    }

    #[test]
    fn opening_repo_loads_prs() {
        let mut a = connected_app();
        let _ = a.update(Message::OpenRepo(4));
        assert!(matches!(a.screen, Screen::Prs { repo_id: 4 }) && a.prs_loading);
    }

    #[test]
    fn filter_change_on_pr_screen_reloads() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        let _ = a.update(Message::FilterChanged(DraftFilter::Both));
        assert!(a.prs_loading);
        assert_eq!(a.filter, DraftFilter::Both);
    }

    #[test]
    fn pr_event_for_open_repo_reloads() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        let change = PrChange {
            repo_id: 4,
            number: 1,
            kind: PrChangeKind::Updated,
        };
        let _ = a.update(Message::Event(Event::PrChanged { change }));
        assert!(a.prs_loading);
    }

    #[test]
    fn pr_event_for_other_repo_is_ignored() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        let change = PrChange {
            repo_id: 5,
            number: 1,
            kind: PrChangeKind::Updated,
        };
        let _ = a.update(Message::Event(Event::PrChanged { change }));
        assert!(!a.prs_loading);
    }

    #[test]
    fn resync_on_pr_screen_reloads_prs() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        let _ = a.update(Message::Event(Event::Resync));
        assert!(a.prs_loading);
    }

    #[test]
    fn stale_pr_response_is_dropped() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        a.prs_loading = true;
        let _ = a.update(Message::PrsLoaded(
            9,
            DraftFilter::Ready,
            Ok(vec![sample_pr(9)]),
        ));
        assert!(a.prs.is_empty());
        let _ = a.update(Message::PrsLoaded(
            4,
            DraftFilter::Ready,
            Ok(vec![sample_pr(4)]),
        ));
        assert_eq!(a.prs.len(), 1);
        assert!(!a.prs_loading);
    }

    #[test]
    fn back_from_prs_returns_to_grid() {
        let mut a = connected_app();
        a.screen = Screen::Prs { repo_id: 4 };
        a.prs = vec![sample_pr(4)];
        let _ = a.update(Message::Back);
        assert!(matches!(a.screen, Screen::Repos));
        assert!(a.prs.is_empty());
    }

    #[test]
    fn starts_connecting_with_ready_filter() {
        let (app, _) = App::new();
        assert!(matches!(app.connection, Connection::Connecting));
        assert_eq!(app.filter, DraftFilter::Ready);
    }

    #[test]
    fn repo_events_trigger_reload() {
        let mut app = connected_app();
        let _ = app.update(Message::Event(Event::RepoChanged { repo_id: 1 }));
        assert!(app.repos_loading);
    }

    #[test]
    fn removing_open_repo_returns_to_grid() {
        let mut app = connected_app();
        app.screen = Screen::Prs { repo_id: 4 };
        let _ = app.update(Message::Event(Event::RepoRemoved { repo_id: 4 }));
        assert!(matches!(app.screen, Screen::Repos));
    }

    #[test]
    fn stream_loss_then_resync_reconnects() {
        let mut app = connected_app();
        let _ = app.update(Message::StreamLost("daemon gone".into()));
        assert!(matches!(app.connection, Connection::Disconnected(_)));
        let _ = app.update(Message::Event(Event::Resync));
        assert!(matches!(app.connection, Connection::Connected) && app.repos_loading);
    }

    #[test]
    fn stream_loss_before_first_resync_is_ignored() {
        let mut app = connected_app();
        app.stream_up = false;
        let _ = app.update(Message::StreamLost("not yet".into()));
        assert!(matches!(app.connection, Connection::Connected));
    }

    #[test]
    fn load_error_is_shown() {
        let mut app = connected_app();
        let _ = app.update(Message::ReposLoaded(Err("boom".into())));
        assert_eq!(app.error.as_deref(), Some("boom"));
        let _ = app.update(Message::DismissError);
        assert_eq!(app.error, None);
        let _ = app.update(Message::Refreshed(Err("x".into())));
        assert_eq!(app.error.as_deref(), Some("x"));
    }

    #[test]
    fn resync_without_client_creates_one() {
        let mut app = connected_app();
        app.client = None;
        app.stream_up = false;
        app.connection = Connection::Disconnected("could not start".into());
        let _ = app.update(Message::Event(Event::Resync));
        assert!(app.client.is_some());
        assert!(matches!(app.connection, Connection::Connected));
        assert!(app.repos_loading);
    }

    fn sample_repo() -> Repo {
        Repo {
            id: 1,
            source_id: 1,
            source_name: "gh".into(),
            owner: "acme".into(),
            name: "widgets".into(),
            default_branch: "main".into(),
            last_polled_at: None,
            last_error: None,
        }
    }

    fn form_app(name: &str) -> App {
        let mut a = connected_app();
        a.add_repo.open = true;
        a.add_repo.source = Some("gh".into());
        a.add_repo.full_name = name.into();
        a
    }

    #[test]
    fn invalid_name_is_rejected_locally() {
        let mut a = form_app("acme");
        let _ = a.update(Message::AddRepoSubmit);
        assert!(a.add_repo.error.is_some());
        assert!(!a.add_repo.submitting);
    }

    #[test]
    fn submit_with_valid_name_marks_submitting() {
        let mut a = form_app("acme/widgets");
        let _ = a.update(Message::AddRepoSubmit);
        assert!(a.add_repo.submitting);
        assert_eq!(a.add_repo.error, None);
    }

    #[test]
    fn server_error_keeps_form_open() {
        let mut a = form_app("acme/widgets");
        a.add_repo.submitting = true;
        let _ = a.update(Message::AddRepoDone(Err("not found".into())));
        assert!(a.add_repo.open);
        assert_eq!(a.add_repo.error.as_deref(), Some("not found"));
        assert!(!a.add_repo.submitting);
    }

    #[test]
    fn success_resets_form() {
        let mut a = form_app("acme/widgets");
        a.add_repo.submitting = true;
        let _ = a.update(Message::AddRepoDone(Ok(sample_repo())));
        assert_eq!(a.add_repo, AddRepoForm::default());
    }

    #[test]
    fn second_submit_while_submitting_is_ignored() {
        let mut a = form_app("acme/widgets");
        a.add_repo.submitting = true;
        a.add_repo.full_name = "bad".into();
        let _ = a.update(Message::AddRepoSubmit);
        assert_eq!(a.add_repo.error, None);
    }

    #[test]
    fn sources_preselect_first_and_keep_choice() {
        let source = |id, name: &str| Source {
            id,
            name: name.into(),
            kind: repoman_core::model::SourceKind::GitHub,
            api_url: "https://api.github.com".parse().unwrap(),
            login: None,
        };
        let mut a = connected_app();
        let list = vec![source(1, "gh"), source(2, "emu")];
        let _ = a.update(Message::AddRepoSources(Ok(list.clone())));
        assert_eq!(a.add_repo.source.as_deref(), Some("gh"));
        let _ = a.update(Message::AddRepoSource("emu".into()));
        let _ = a.update(Message::AddRepoSources(Ok(list)));
        assert_eq!(a.add_repo.source.as_deref(), Some("emu"));
    }

    #[test]
    fn sources_load_error_is_kept_with_zero_sources() {
        let mut a = connected_app();
        let _ = a.update(Message::AddRepoOpen);
        let _ = a.update(Message::AddRepoSources(Err("daemon down".into())));
        assert!(a.add_repo.sources.is_empty());
        assert_eq!(a.add_repo.error.as_deref(), Some("daemon down"));
    }

    #[test]
    fn open_without_client_sets_not_connected_error() {
        let mut a = connected_app();
        a.client = None;
        let _ = a.update(Message::AddRepoOpen);
        assert!(a.add_repo.open);
        assert!(a.add_repo.error.is_some());
    }

    #[test]
    fn open_and_cancel_toggle_panel() {
        let mut a = connected_app();
        let _ = a.update(Message::AddRepoOpen);
        assert!(a.add_repo.open);
        let _ = a.update(Message::AddRepoName("x".into()));
        let _ = a.update(Message::AddRepoCancel);
        assert_eq!(a.add_repo, AddRepoForm::default());
    }

    fn source_app() -> App {
        let mut a = connected_app();
        a.add_source.open = true;
        a.add_source.name = "work".into();
        a.add_source.kind = Some(SourceKind::GitHub);
        a.add_source.token = "ghp_secret123".into();
        a
    }

    #[test]
    fn add_source_open_shows_panel() {
        let mut a = connected_app();
        let _ = a.update(Message::AddSourceOpen);
        assert!(a.add_source.open);
    }

    #[test]
    fn add_source_empty_name_is_rejected_without_a_request() {
        let mut a = source_app();
        a.add_source.name = "  ".into();
        let task = a.update(Message::AddSourceSubmit);
        assert_eq!(task.units(), 0);
        assert!(a.add_source.error.is_some());
        assert!(!a.add_source.submitting);
    }

    #[test]
    fn add_source_empty_token_is_rejected_without_a_request() {
        let mut a = source_app();
        a.add_source.token.clear();
        let task = a.update(Message::AddSourceSubmit);
        assert_eq!(task.units(), 0);
        assert!(a.add_source.error.is_some());
        assert!(!a.add_source.submitting);
    }

    #[test]
    fn add_source_submit_marks_submitting_and_second_submit_is_a_noop() {
        let mut a = source_app();
        let task = a.update(Message::AddSourceSubmit);
        assert_eq!(task.units(), 1);
        assert!(a.add_source.submitting);
        a.add_source.name.clear();
        let task = a.update(Message::AddSourceSubmit);
        assert_eq!(task.units(), 0);
        assert_eq!(a.add_source.error, None);
    }

    #[test]
    fn add_source_submit_without_a_client_reports_not_connected() {
        let mut a = source_app();
        a.client = None;
        let task = a.update(Message::AddSourceSubmit);
        assert_eq!(task.units(), 0);
        assert!(a.add_source.error.is_some());
        assert!(!a.add_source.submitting);
    }

    #[test]
    fn add_source_success_resets_the_form_and_reloads_sources() {
        let mut a = source_app();
        a.add_source.submitting = true;
        let task = a.update(Message::AddSourceDone(Ok(sample_source("work"))));
        assert_eq!(a.add_source, AddSourceForm::default());
        assert_eq!(task.units(), 1);
    }

    #[test]
    fn add_source_error_keeps_the_typed_values() {
        let mut a = source_app();
        a.add_source.submitting = true;
        let task = a.update(Message::AddSourceDone(Err("token rejected".into())));
        assert_eq!(task.units(), 0);
        assert!(a.add_source.open);
        assert!(!a.add_source.submitting);
        assert_eq!(a.add_source.error.as_deref(), Some("token rejected"));
        assert_eq!(a.add_source.name, "work");
        assert_eq!(a.add_source.token, "ghp_secret123");
    }

    #[test]
    fn add_source_cancel_resets_the_form() {
        let mut a = source_app();
        let _ = a.update(Message::AddSourceCancel);
        assert_eq!(a.add_source, AddSourceForm::default());
    }

    #[test]
    fn add_source_editing_a_field_clears_the_error() {
        let mut a = source_app();
        a.add_source.error = Some("bad".into());
        let _ = a.update(Message::AddSourceName("x".into()));
        assert_eq!(a.add_source.error, None);
        a.add_source.error = Some("bad".into());
        let _ = a.update(Message::AddSourceToken(Token::new("t")));
        assert_eq!(a.add_source.token, "t");
        assert_eq!(a.add_source.error, None);
    }

    #[test]
    fn add_source_messages_do_not_debug_print_the_token() {
        let msg = Message::AddSourceToken(Token::new("ghp_secret123"));
        assert!(!format!("{msg:?}").contains("ghp_secret123"));
    }

    #[test]
    fn add_source_kind_changes_are_stored() {
        let mut a = source_app();
        let _ = a.update(Message::AddSourceKind(SourceKind::Ghes));
        assert_eq!(a.add_source.kind, Some(SourceKind::Ghes));
    }

    fn gor(host: &str) -> GorLogin {
        GorLogin {
            host: host.into(),
            user: Some("octo".into()),
        }
    }

    #[test]
    fn opening_the_panel_loads_gor_logins() {
        let mut a = connected_app();
        let task = a.update(Message::AddSourceOpen);
        assert_eq!(task.units(), 1);
        let _ = a.update(Message::GorLoginsLoaded(Ok(vec![gor("github.com")])));
        assert_eq!(a.add_source.gor_logins, vec![gor("github.com")]);
    }

    #[test]
    fn a_failed_gor_lookup_just_offers_no_shortcut() {
        let mut a = source_app();
        let _ = a.update(Message::GorLoginsLoaded(Err("unreadable".into())));
        assert!(a.add_source.gor_logins.is_empty());
        assert_eq!(a.add_source.error, None);
    }

    #[test]
    fn gor_logins_arriving_after_cancel_are_dropped() {
        let mut a = source_app();
        let _ = a.update(Message::AddSourceCancel);
        let _ = a.update(Message::GorLoginsLoaded(Ok(vec![gor("github.com")])));
        assert!(a.add_source.gor_logins.is_empty());
    }

    #[test]
    fn picking_a_gor_login_reads_its_token() {
        let mut a = source_app();
        let task = a.update(Message::AddSourceUseGor(gor("github.com")));
        assert_eq!(task.units(), 1);
    }

    #[test]
    fn picking_a_gor_login_while_submitting_does_nothing() {
        let mut a = source_app();
        a.add_source.submitting = true;
        let task = a.update(Message::AddSourceUseGor(gor("github.com")));
        assert_eq!(task.units(), 0);
    }

    #[test]
    fn gor_token_fills_the_form() {
        let mut a = connected_app();
        a.add_source.open = true;
        let _ = a.update(Message::AddSourceGorToken(
            gor("ghe.example.com"),
            Ok(Some(Token::new("gor-tok"))),
        ));
        assert_eq!(a.add_source.name, "ghe-example-com");
        assert_eq!(a.add_source.kind, Some(SourceKind::Ghes));
        assert_eq!(a.add_source.host, "ghe.example.com");
        assert_eq!(a.add_source.token, "gor-tok");
    }

    #[test]
    fn missing_gor_token_names_the_fix() {
        let mut a = source_app();
        let _ = a.update(Message::AddSourceGorToken(gor("ghe.example.com"), Ok(None)));
        let e = a.add_source.error.expect("an error");
        assert!(
            e.contains("gor auth login --hostname ghe.example.com"),
            "{e}"
        );
        assert_eq!(a.add_source.token, "ghp_secret123", "typed token is kept");
    }

    #[test]
    fn gor_token_arriving_after_cancel_or_submit_is_dropped() {
        let mut a = source_app();
        let _ = a.update(Message::AddSourceCancel);
        let _ = a.update(Message::AddSourceGorToken(
            gor("github.com"),
            Ok(Some(Token::new("late"))),
        ));
        assert_eq!(a.add_source, AddSourceForm::default());

        let mut a = source_app();
        a.add_source.submitting = true;
        let _ = a.update(Message::AddSourceGorToken(
            gor("github.com"),
            Ok(Some(Token::new("late"))),
        ));
        assert_eq!(a.add_source.token, "ghp_secret123");
    }

    #[test]
    fn gor_messages_do_not_debug_print_the_token() {
        let msg = Message::AddSourceGorToken(gor("github.com"), Ok(Some(Token::new("gor-secret"))));
        assert!(!format!("{msg:?}").contains("gor-secret"));
    }

    fn sample_source(name: &str) -> Source {
        Source {
            id: 1,
            name: name.into(),
            kind: SourceKind::GitHub,
            api_url: "https://api.github.com/".parse().unwrap(),
            login: None,
        }
    }
}
