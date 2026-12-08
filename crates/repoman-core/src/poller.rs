//! The poller: keeps every watched repo's open pull requests up to date.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::github::{Conditional, GitHubError};
use crate::model::PrChange;
use crate::protocol::Event;
use crate::service::{PollCommand, Service, api_error, stopped};
use crate::store::{ApplyOutcome, ClosedAs, PullInput, StoreError};

/// Delay after a poll that found changes.
pub const BASE_INTERVAL: Duration = Duration::from_secs(120);
/// Longest delay between polls of one repo.
pub const MAX_INTERVAL: Duration = Duration::from_secs(900);
/// Below this many remaining requests, a source pauses until its reset.
pub const RATE_LIMIT_FLOOR: u32 = 100;

/// Extra wait after a rate-limit reset, so the first request lands after it.
const RESET_SLACK: Duration = Duration::from_secs(5);

/// The delay before a repo's next poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    current: Duration,
}

impl Backoff {
    pub fn new() -> Self {
        Backoff {
            current: BASE_INTERVAL,
        }
    }

    /// Something changed: poll again after [`BASE_INTERVAL`].
    pub fn on_change(&mut self) -> Duration {
        self.current = BASE_INTERVAL;
        self.current
    }

    /// Nothing changed: double the delay, up to [`MAX_INTERVAL`].
    pub fn on_quiet(&mut self) -> Duration {
        self.current = (self.current * 2).min(MAX_INTERVAL);
        self.current
    }

    /// The poll failed: back off as for a quiet poll.
    pub fn on_error(&mut self) -> Duration {
        self.on_quiet()
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

/// What a successful poll found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    Changed,
    Unchanged,
    /// The repo was removed; stop polling it.
    Gone,
}

/// Why a poll did not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollError {
    /// The source is out of requests until `until`.
    RateLimited {
        until: DateTime<Utc>,
    },
    Failed(String),
}

/// When to poll a repo next after `result`, or `None` to stop polling it.
///
/// Every error waits at least the backoff or the rate-limit reset, so a
/// failing repo is never retried hot.
pub fn next_due(
    result: &Result<PollOutcome, PollError>,
    backoff: &mut Backoff,
    now: Instant,
    utc_now: DateTime<Utc>,
) -> Option<Instant> {
    match result {
        Ok(PollOutcome::Changed) => Some(now + backoff.on_change()),
        Ok(PollOutcome::Unchanged) => Some(now + backoff.on_quiet()),
        Ok(PollOutcome::Gone) => None,
        Err(PollError::Failed(_)) => Some(now + backoff.on_error()),
        Err(PollError::RateLimited { until }) => {
            let wait = (*until - utc_now).to_std().unwrap_or(Duration::ZERO);
            Some(now + wait + RESET_SLACK)
        }
    }
}

/// Polls one repo: fetches its open pull requests, stores them and emits events.
///
/// A repo that no longer exists gives `Ok(Gone)` with no request and no event.
pub async fn poll_repo(service: &Service, repo_id: i64) -> Result<PollOutcome, PollError> {
    // Bind every store result before matching on it: a guard in a match
    // scrutinee lives to the end of the match, and an arm that locks the
    // store again would deadlock.
    let found = service.store().repo(repo_id);
    let repo = match found {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(PollOutcome::Gone),
        Err(e) => return Err(PollError::Failed(e.to_string())),
    };
    let gh = match service.github_for(repo.source_id).await {
        Ok(gh) => gh,
        Err(e) => return Err(fail(service, repo_id, e.message)),
    };
    if let Some(rl) = gh.rate_limit()
        && rl.remaining < RATE_LIMIT_FLOOR
        && rl.reset_at > Utc::now()
    {
        return Err(PollError::RateLimited { until: rl.reset_at });
    }
    let stored = service.store().repo_etag(repo_id);
    let stored_etag = match stored {
        Ok(e) => e,
        Err(e) => return store_failed(service, repo_id, e),
    };
    let listed = gh
        .list_open_pulls(&repo.owner, &repo.name, stored_etag.as_deref())
        .await;
    let now = Utc::now();
    let (pulls, etag) = match listed {
        Ok(Conditional::NotModified) => {
            let recorded = service
                .store()
                .record_poll(repo_id, stored_etag.as_deref(), now, None);
            if let Err(e) = recorded {
                return store_failed(service, repo_id, e);
            }
            // Clearing an error changes what clients show.
            if repo.last_error.is_some() {
                service.emit(Event::RepoChanged { repo_id });
            }
            return Ok(PollOutcome::Unchanged);
        }
        Ok(Conditional::Modified { value, etag }) => (value, etag),
        Err(e) => return Err(github_failed(service, repo_id, &repo.source_name, e)),
    };

    let inputs: Vec<PullInput> = pulls.iter().map(PullInput::from).collect();
    let applied = service.store().apply_open_pulls(repo_id, &inputs, now);
    let ApplyOutcome {
        mut changes,
        vanished,
    } = match applied {
        Ok(a) => a,
        Err(e) => return store_failed(service, repo_id, e),
    };
    let mut relist = false;
    for number in vanished {
        let how = match gh.get_pull(&repo.owner, &repo.name, number).await {
            // The list lagged behind: leave the row and force a fresh list.
            Ok(p) if p.state == "open" => {
                relist = true;
                continue;
            }
            Ok(p) => match p.merged_at {
                Some(at) => ClosedAs::Merged(at),
                None => ClosedAs::Closed(p.closed_at.unwrap_or(now)),
            },
            Err(GitHubError::NotFound) => ClosedAs::Closed(now),
            Err(e) => {
                // The store already holds these changes, so report them.
                emit_changes(service, changes);
                return Err(github_failed(service, repo_id, &repo.source_name, e));
            }
        };
        let marked = service.store().mark_pr_closed(repo_id, number, how);
        match marked {
            Ok(change) => changes.push(change),
            Err(e) => {
                emit_changes(service, changes);
                return store_failed(service, repo_id, e);
            }
        }
    }
    let etag = if relist { None } else { etag };
    let recorded = service
        .store()
        .record_poll(repo_id, etag.as_deref(), now, None);
    let changed = !changes.is_empty();
    emit_changes(service, changes);
    if let Err(e) = recorded {
        return store_failed(service, repo_id, e);
    }
    service.emit(Event::RepoChanged { repo_id });
    Ok(if changed {
        PollOutcome::Changed
    } else {
        PollOutcome::Unchanged
    })
}

fn emit_changes(service: &Service, changes: Vec<PrChange>) {
    for change in changes {
        service.emit(Event::PrChanged { change });
    }
}

/// Maps a GitHub error. A rate limit is recorded and announced but is not a
/// failure; anything else goes through [`fail`].
fn github_failed(service: &Service, repo_id: i64, source: &str, e: GitHubError) -> PollError {
    let rate_limited = match &e {
        GitHubError::RateLimited { reset_at } => Some(*reset_at),
        _ => None,
    };
    let msg = api_error(e, source).message;
    match rate_limited {
        Some(until) => {
            tracing::warn!(repo_id, %until, "poll rate limited");
            if record_error(service, repo_id, &msg) {
                service.emit(Event::RepoChanged { repo_id });
            }
            PollError::RateLimited { until }
        }
        None => fail(service, repo_id, msg),
    }
}

/// Records `msg` as the repo's error, keeping its etag. `false` means the
/// repo was removed, so there is nothing to announce.
fn record_error(service: &Service, repo_id: i64, msg: &str) -> bool {
    let recorded = service
        .store()
        .record_poll(repo_id, None, Utc::now(), Some(msg));
    match recorded {
        Err(StoreError::NotFound(_)) => false,
        Err(e) => {
            tracing::warn!(repo_id, error = %e, "recording a poll error failed");
            true
        }
        Ok(()) => true,
    }
}

/// Records `msg` as the repo's error and announces it, unless the repo is gone.
fn fail(service: &Service, repo_id: i64, msg: String) -> PollError {
    if record_error(service, repo_id, &msg) {
        tracing::warn!(repo_id, error = %msg, "poll failed");
        service.emit(Event::PollFailed {
            repo_id,
            message: msg.clone(),
        });
        service.emit(Event::RepoChanged { repo_id });
    }
    PollError::Failed(msg)
}

/// A store error mid-poll. If the repo was removed meanwhile, the poll is
/// quietly `Gone`; otherwise it failed.
fn store_failed(service: &Service, repo_id: i64, e: StoreError) -> Result<PollOutcome, PollError> {
    let exists = service.store().repo(repo_id);
    match exists {
        Ok(None) => Ok(PollOutcome::Gone),
        _ => Err(fail(service, repo_id, e.to_string())),
    }
}

/// One repo's place in the schedule.
struct Due {
    at: Instant,
    backoff: Backoff,
    source_id: i64,
}

impl Due {
    fn now(source_id: i64) -> Due {
        Due {
            at: Instant::now(),
            backoff: Backoff::new(),
            source_id,
        }
    }
}

/// Every watched repo, due now with a fresh backoff.
fn all_due(service: &Service) -> Option<HashMap<i64, Due>> {
    let repos = service.store().repos();
    let repos = repos
        .inspect_err(|e| tracing::warn!(error = %e, "reading watched repos failed"))
        .ok()?;
    Some(
        repos
            .into_iter()
            .map(|r| (r.id, Due::now(r.source_id)))
            .collect(),
    )
}

/// Polls every watched repo on its schedule until shutdown or until
/// `commands` closes.
pub async fn run(service: Arc<Service>, mut commands: mpsc::UnboundedReceiver<PollCommand>) {
    let mut rx = service.shutdown_signal();
    let mut due = all_due(&service).unwrap_or_default();
    loop {
        // Shutdown may have flipped while a poll ran.
        if *rx.borrow() {
            return;
        }
        let next = due.values().map(|d| d.at).min();
        tokio::select! {
            // `select!` builds every branch's future even when its guard is
            // false, so the empty-map case needs a real deadline, not `unwrap`.
            _ = sleep_until(next.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))),
                if next.is_some() => {
                poll_earliest(&service, &mut due).await;
            }
            cmd = commands.recv() => match cmd {
                Some(cmd) => apply(&service, &mut due, cmd),
                None => return,
            },
            _ = stopped(&mut rx) => return,
        }
    }
}

async fn poll_earliest(service: &Service, due: &mut HashMap<i64, Due>) {
    let Some(id) = due.iter().min_by_key(|(_, d)| d.at).map(|(id, _)| *id) else {
        return;
    };
    let result = poll_repo(service, id).await;
    let Some(d) = due.get_mut(&id) else { return };
    let source_id = d.source_id;
    match next_due(&result, &mut d.backoff, Instant::now(), Utc::now()) {
        None => {
            due.remove(&id);
        }
        Some(at) => {
            d.at = at;
            if matches!(result, Err(PollError::RateLimited { .. })) {
                for other in due.values_mut().filter(|o| o.source_id == source_id) {
                    other.at = at;
                }
            }
        }
    }
}

fn apply(service: &Service, due: &mut HashMap<i64, Due>, cmd: PollCommand) {
    match cmd {
        PollCommand::Now(id) | PollCommand::Added(id) => {
            if let Some(d) = due.get_mut(&id) {
                d.at = Instant::now();
                d.backoff = Backoff::new();
                return;
            }
            let repo = service.store().repo(id);
            if let Ok(Some(repo)) = repo {
                due.insert(id, Due::now(repo.source_id));
            }
        }
        PollCommand::Removed(id) => {
            due.remove(&id);
        }
        PollCommand::All => match all_due(service) {
            Some(fresh) => *due = fresh,
            None => {
                for d in due.values_mut() {
                    *d = Due::now(d.source_id);
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;
    use crate::model::{DraftFilter, PrChange, PrChangeKind, PrState};
    use crate::protocol::Event;
    use crate::secrets::Token;
    use crate::testing::{TestDaemon, pull_json, repo_json, seed_pulls, user_json, within};
    use serde_json::{Value, json};
    use tokio::sync::broadcast;
    use wiremock::matchers::{any, header, method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, ResponseTemplate};

    const PULLS: &str = "/repos/acme/widgets/pulls";

    async fn mount_list(d: &TestDaemon, pulls: Vec<Value>, etag: Option<&str>) {
        let mut resp = ResponseTemplate::new(200).set_body_json(Value::Array(pulls));
        if let Some(e) = etag {
            resp = resp.insert_header("etag", e);
        }
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(resp)
            .mount(&d.github)
            .await;
    }

    fn drain(ev: &mut broadcast::Receiver<Event>) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(e) = ev.try_recv() {
            out.push(e);
        }
        out
    }

    /// Waits for the next event matching `want`.
    async fn wait_for(ev: &mut broadcast::Receiver<Event>, want: impl Fn(&Event) -> bool) -> Event {
        within(async {
            loop {
                let e = ev.recv().await.expect("event channel closed");
                if want(&e) {
                    return e;
                }
            }
        })
        .await
    }

    fn last_error(d: &TestDaemon, repo_id: i64) -> Option<String> {
        d.service.store().repo(repo_id).unwrap().unwrap().last_error
    }

    #[test]
    fn backoff_doubles_to_cap_and_resets() {
        let mut b = Backoff::new();
        assert_eq!(b.on_quiet(), Duration::from_secs(240));
        assert_eq!(b.on_quiet(), Duration::from_secs(480));
        assert_eq!(b.on_quiet(), Duration::from_secs(900));
        assert_eq!(b.on_quiet(), Duration::from_secs(900));
        assert_eq!(b.on_change(), Duration::from_secs(120));
        assert_eq!(b.on_error(), Duration::from_secs(240));
        assert_eq!(Backoff::default(), Backoff::new());
    }

    #[test]
    fn failed_poll_is_not_retried_hot() {
        let now = Instant::now();
        let utc_now = Utc::now();
        let mut b = Backoff::new();
        let at = next_due(&Err(PollError::Failed("x".into())), &mut b, now, utc_now);
        assert!(at >= Some(now + BASE_INTERVAL * 2), "{at:?}");

        let mut b = Backoff::new();
        assert_eq!(next_due(&Ok(PollOutcome::Gone), &mut b, now, utc_now), None);

        let mut b = Backoff::new();
        let changed = next_due(&Ok(PollOutcome::Changed), &mut b, now, utc_now);
        assert_eq!(changed, Some(now + BASE_INTERVAL));
        let quiet = next_due(&Ok(PollOutcome::Unchanged), &mut b, now, utc_now);
        assert_eq!(quiet, Some(now + BASE_INTERVAL * 2));

        let until = utc_now + chrono::TimeDelta::hours(1);
        let at = next_due(&Err(PollError::RateLimited { until }), &mut b, now, utc_now);
        assert_eq!(at, Some(now + Duration::from_secs(3600 + 5)));

        // A reset already in the past still waits the slack, never zero.
        let past = utc_now - chrono::TimeDelta::minutes(1);
        let at = next_due(
            &Err(PollError::RateLimited { until: past }),
            &mut b,
            now,
            utc_now,
        );
        assert_eq!(at, Some(now + Duration::from_secs(5)));
    }

    #[tokio::test]
    async fn first_poll_stores_prs_and_emits_events() {
        let d = TestDaemon::start().await;
        let mut ev = d.service.subscribe();
        let seed = d.seed().await;
        let prs = d
            .client()
            .prs(seed.repo.id, DraftFilter::Both)
            .await
            .unwrap();
        assert_eq!(prs.len(), 3);
        let events = drain(&mut ev);
        let opened = events
            .iter()
            .filter(|e| {
                matches!(e, Event::PrChanged { change: PrChange { repo_id, kind: PrChangeKind::Opened, .. } } if *repo_id == seed.repo.id)
            })
            .count();
        assert_eq!(opened, 3, "{events:?}");
        assert!(
            events.contains(&Event::RepoChanged {
                repo_id: seed.repo.id
            }),
            "{events:?}"
        );
        assert!(seed.repo.last_polled_at.is_some());
        assert_eq!(
            d.service
                .store()
                .repo_etag(seed.repo.id)
                .unwrap()
                .as_deref(),
            Some("\"e1\"")
        );
    }

    #[tokio::test]
    async fn second_poll_with_etag_is_unchanged() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(header("if-none-match", "\"e1\""))
            .respond_with(ResponseTemplate::new(304))
            .expect(1)
            .mount(&d.github)
            .await;
        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Unchanged)
        );
        d.github.verify().await;
    }

    #[tokio::test]
    async fn page_two_change_is_detected() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        let mut page1 = seed_pulls();
        page1.extend((4..=100).map(|n| pull_json(n, "more", false, "x")));
        let next = format!(
            "<{}{PULLS}?state=open&per_page=100&page=2>; rel=\"next\"",
            d.github.uri()
        );
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(query_param_is_missing("page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(Value::Array(page1))
                    .insert_header("etag", "\"p1\"")
                    .insert_header("link", next.as_str()),
            )
            .mount(&d.github)
            .await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(query_param("page", "2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([pull_json(200, "deep", false, "a")])),
            )
            .up_to_n_times(1)
            .mount(&d.github)
            .await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(query_param("page", "2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([pull_json(200, "deep", false, "b")])),
            )
            .mount(&d.github)
            .await;

        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Changed)
        );
        assert_eq!(d.service.store().repo_etag(seed.repo.id).unwrap(), None);

        let mut ev = d.service.subscribe();
        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Changed)
        );
        let events = drain(&mut ev);
        let want = Event::PrChanged {
            change: PrChange {
                repo_id: seed.repo.id,
                number: 200,
                kind: PrChangeKind::HeadMoved {
                    from: "a".into(),
                    to: "b".into(),
                },
            },
        };
        assert!(events.contains(&want), "{events:?}");
    }

    #[tokio::test]
    async fn poll_after_repo_removed_is_quiet() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        d.client().remove_repo(seed.repo.id).await.unwrap();
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&d.github)
            .await;
        let mut ev = d.service.subscribe();
        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Gone)
        );
        assert_eq!(drain(&mut ev), vec![]);
        d.github.verify().await;
    }

    #[tokio::test]
    async fn not_modified_after_error_clears_it_and_notifies() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .mount(&d.github)
            .await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(header("if-none-match", "\"e1\""))
            .respond_with(ResponseTemplate::new(304))
            .mount(&d.github)
            .await;
        let r = poll_repo(&d.service, seed.repo.id).await;
        assert!(matches!(r, Err(PollError::Failed(_))), "{r:?}");
        assert!(last_error(&d, seed.repo.id).is_some());

        let mut ev = d.service.subscribe();
        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Unchanged)
        );
        assert_eq!(last_error(&d, seed.repo.id), None);
        assert_eq!(
            drain(&mut ev),
            vec![Event::RepoChanged {
                repo_id: seed.repo.id
            }]
        );
    }

    #[tokio::test]
    async fn vanished_pr_is_resolved_as_merged() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        let mut pulls = seed_pulls();
        pulls.pop();
        mount_list(&d, pulls, None).await;
        let mut merged = pull_json(3, "Fix bolts", false, "sha3");
        merged["state"] = json!("closed");
        merged["closed_at"] = json!("2026-01-03T00:00:00Z");
        merged["merged_at"] = json!("2026-01-03T00:00:00Z");
        Mock::given(method("GET"))
            .and(path(format!("{PULLS}/3")))
            .respond_with(ResponseTemplate::new(200).set_body_json(merged))
            .mount(&d.github)
            .await;
        let mut ev = d.service.subscribe();
        assert_eq!(
            poll_repo(&d.service, seed.repo.id).await,
            Ok(PollOutcome::Changed)
        );
        let pr = d.client().pr(seed.repo.id, 3).await.unwrap();
        assert_eq!(pr.state, PrState::Merged);
        let want = Event::PrChanged {
            change: PrChange {
                repo_id: seed.repo.id,
                number: 3,
                kind: PrChangeKind::Merged,
            },
        };
        assert!(drain(&mut ev).contains(&want));
    }

    #[tokio::test]
    async fn vanished_pr_still_open_forces_relist() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        let mut pulls = seed_pulls();
        pulls.pop();
        mount_list(&d, pulls, Some("\"e2\"")).await;
        Mock::given(method("GET"))
            .and(path(format!("{PULLS}/3")))
            .respond_with(ResponseTemplate::new(200).set_body_json(pull_json(
                3,
                "Fix bolts",
                false,
                "sha3",
            )))
            .mount(&d.github)
            .await;
        poll_repo(&d.service, seed.repo.id).await.unwrap();
        let pr = d.client().pr(seed.repo.id, 3).await.unwrap();
        assert_eq!(pr.state, PrState::Open);
        assert_eq!(d.service.store().repo_etag(seed.repo.id).unwrap(), None);
    }

    #[tokio::test]
    async fn unauthorized_poll_records_error_and_backs_off() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(ResponseTemplate::new(401))
            .mount(&d.github)
            .await;
        let mut ev = d.service.subscribe();
        let Err(PollError::Failed(msg)) = poll_repo(&d.service, seed.repo.id).await else {
            panic!("expected Failed");
        };
        assert!(msg.contains("set-token gh"), "{msg}");
        let repos = d.client().repos().await.unwrap();
        assert_eq!(repos[0].repo.last_error.as_deref(), Some(msg.as_str()));
        let events = drain(&mut ev);
        assert!(
            events.iter().any(
                |e| matches!(e, Event::PollFailed { repo_id, .. } if *repo_id == seed.repo.id)
            ),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn failure_after_repo_removed_emits_nothing() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        d.service.store().delete_repo(seed.repo.id).unwrap();
        let mut ev = d.service.subscribe();
        fail(&d.service, seed.repo.id, "boom".into());
        github_failed(
            &d.service,
            seed.repo.id,
            "gh",
            GitHubError::RateLimited {
                reset_at: Utc::now(),
            },
        );
        assert_eq!(drain(&mut ev), vec![]);
    }

    #[tokio::test]
    async fn low_rate_limit_skips_request() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        let reset = Utc::now().timestamp() + 3600;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(Value::Array(seed_pulls()))
                    .insert_header("x-ratelimit-remaining", "5")
                    .insert_header("x-ratelimit-limit", "5000")
                    .insert_header("x-ratelimit-reset", reset.to_string().as_str()),
            )
            .expect(1)
            .mount(&d.github)
            .await;
        poll_repo(&d.service, seed.repo.id).await.unwrap();
        let r = poll_repo(&d.service, seed.repo.id).await;
        assert_eq!(
            r,
            Err(PollError::RateLimited {
                until: DateTime::from_timestamp(reset, 0).unwrap()
            })
        );
        d.github.verify().await;
    }

    #[tokio::test]
    async fn rate_limited_response_pauses_instead_of_failing() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "60"))
            .mount(&d.github)
            .await;
        let mut ev = d.service.subscribe();
        let before = Utc::now();
        let Err(PollError::RateLimited { until }) = poll_repo(&d.service, seed.repo.id).await
        else {
            panic!("expected RateLimited");
        };
        let wait = (until - before).num_seconds();
        assert!((59..=61).contains(&wait), "{wait}");
        assert!(last_error(&d, seed.repo.id).is_some());
        assert_eq!(
            drain(&mut ev),
            vec![Event::RepoChanged {
                repo_id: seed.repo.id
            }]
        );
    }

    #[tokio::test]
    async fn run_polls_on_refresh_and_stops_on_shutdown() {
        let d = TestDaemon::start().await;
        let seed = d.seed().await;
        let mut ev = d.service.subscribe();
        let rx = d.poll_commands.lock().unwrap().take().unwrap();
        let handle = tokio::spawn(run(Arc::clone(&d.service), rx));
        let repo_changed = |e: &Event| {
            *e == Event::RepoChanged {
                repo_id: seed.repo.id,
            }
        };
        wait_for(&mut ev, repo_changed).await;
        d.client().refresh(Some(seed.repo.id)).await.unwrap();
        wait_for(&mut ev, repo_changed).await;
        d.client().shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("run did not stop on shutdown")
            .unwrap();
    }

    #[tokio::test]
    async fn run_on_empty_store_picks_up_added_repo() {
        let d = TestDaemon::start().await;
        let rx = d.poll_commands.lock().unwrap().take().unwrap();
        let handle = tokio::spawn(run(Arc::clone(&d.service), rx));
        let mut ev = d.service.subscribe();
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
            .mount(&d.github)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/widgets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(repo_json("acme", "widgets")))
            .mount(&d.github)
            .await;
        mount_list(&d, seed_pulls(), None).await;
        let c = d.client();
        c.add_source(
            "gh".into(),
            SourceKind::GitHub,
            None,
            Some(d.github.uri()),
            Token::new("t1"),
        )
        .await
        .unwrap();
        let repo = c
            .add_repo("gh".into(), "acme/widgets".into())
            .await
            .unwrap();
        wait_for(&mut ev, |e| {
            matches!(e, Event::PrChanged { change: PrChange { repo_id, kind: PrChangeKind::Opened, .. } } if *repo_id == repo.id)
        })
        .await;
        assert!(!handle.is_finished());
    }
}
