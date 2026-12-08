//! Application state, messages and the update loop.

use std::time::Duration;

use iced::futures::{SinkExt, Stream};
use iced::widget::{button, column, container, row, text};
use iced::{Element, Length, Subscription, Task};
use repoman_core::client::{Client, connect_or_start};
use repoman_core::model::{DraftFilter, PullRequest, RepoSummary};
use repoman_core::paths::Paths;
use repoman_core::protocol::Event;

use crate::screens;

/// How long the event stream waits before reconnecting.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// Which screen is showing.
#[derive(Debug, Clone)]
pub enum Screen {
    Repos,
    Prs { repo_id: i64 },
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
    /// The PRs of one repo (by id) finished loading.
    PrsLoaded(i64, Result<Vec<PullRequest>, String>),
    Back,
    Refresh,
    Refreshed(Result<(), String>),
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
            Message::PrsLoaded(repo_id, result) => {
                if !matches!(self.screen, Screen::Prs { repo_id: open } if open == repo_id) {
                    return Task::none();
                }
                self.prs_loading = false;
                match result {
                    Ok(prs) => self.prs = prs,
                    Err(e) => self.error = Some(e),
                }
                Task::none()
            }
            Message::Back => {
                match self.screen {
                    Screen::Prs { .. } => {
                        self.screen = Screen::Repos;
                        self.prs.clear();
                        self.prs_loading = false;
                    }
                    Screen::Repos => {}
                }
                Task::none()
            }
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
            Message::DismissError => {
                self.error = None;
                Task::none()
            }
        }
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
                Task::batch([self.load_repos(), self.load_prs()])
            }
            Event::RepoRemoved { repo_id } => {
                if matches!(self.screen, Screen::Prs { repo_id: open } if open == repo_id) {
                    self.screen = Screen::Repos;
                    self.prs.clear();
                    self.prs_loading = false;
                }
                self.load_repos()
            }
            Event::SourcesChanged | Event::RepoChanged { .. } => self.load_repos(),
            Event::PrChanged { change } => {
                if matches!(self.screen, Screen::Prs { repo_id } if repo_id == change.repo_id) {
                    self.load_prs()
                } else {
                    Task::none()
                }
            }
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
            move |result| Message::PrsLoaded(repo_id, result),
        )
    }

    pub fn view(&self) -> Element<'_, Message> {
        let screen = match &self.screen {
            Screen::Repos => screens::repos::view(self),
            Screen::Prs { repo_id } => screens::prs::view(self, *repo_id),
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
fn event_stream() -> impl Stream<Item = Message> {
    iced::stream::channel(100, async |mut out| {
        loop {
            let lost = match Paths::from_env() {
                Err(e) => e.to_string(),
                Ok(paths) => match Client::new(&paths).subscribe().await {
                    Err(e) => e.to_string(),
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use repoman_core::client::Client;
    use repoman_core::model::{DraftFilter, PrChange, PrChangeKind, PrState, PullRequest};
    use repoman_core::paths::Paths;
    use repoman_core::protocol::Event;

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
        let _ = a.update(Message::PrsLoaded(9, Ok(vec![sample_pr(9)])));
        assert!(a.prs.is_empty());
        let _ = a.update(Message::PrsLoaded(4, Ok(vec![sample_pr(4)])));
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
}
