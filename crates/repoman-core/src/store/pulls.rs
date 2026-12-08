//! Pull request rows, change detection and repo summaries.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};

use super::{Store, StoreError};
use crate::model::{DraftFilter, PrChange, PrChangeKind, PrState, PullRequest, RepoSummary};

/// A pull request as fetched from a source, before the store adds state.
#[derive(Debug, Clone, PartialEq)]
pub struct PullInput {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub draft: bool,
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    pub body: Option<String>,
    pub html_url: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What [`Store::apply_open_pulls`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyOutcome {
    pub changes: Vec<PrChange>,
    /// Numbers stored as open that were absent from the fetched list, ascending.
    pub vanished: Vec<u64>,
}

/// How a pull request ended, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClosedAs {
    Merged(DateTime<Utc>),
    Closed(DateTime<Utc>),
}

fn state_str(s: PrState) -> &'static str {
    match s {
        PrState::Open => "open",
        PrState::Closed => "closed",
        PrState::Merged => "merged",
    }
}

fn parse_state(s: &str) -> Result<PrState, StoreError> {
    match s {
        "open" => Ok(PrState::Open),
        "closed" => Ok(PrState::Closed),
        "merged" => Ok(PrState::Merged),
        other => Err(StoreError::Corrupt(format!("unknown PR state {other:?}"))),
    }
}

fn to_db(n: u64) -> Result<i64, StoreError> {
    i64::try_from(n).map_err(|_| StoreError::Corrupt(format!("PR number {n} out of range")))
}

fn from_db(n: i64) -> Result<u64, StoreError> {
    u64::try_from(n).map_err(|_| StoreError::Corrupt(format!("negative PR number {n}")))
}

const SELECT: &str = "SELECT repo_id, number, title, author, state, draft, head_sha, head_ref, \
                      base_ref, body, html_url, created_at, updated_at, closed_at, merged_at \
                      FROM pull_requests";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Result<PullRequest, StoreError>> {
    let number: i64 = r.get(1)?;
    let state: String = r.get(4)?;
    let pr = PullRequest {
        repo_id: r.get(0)?,
        number: 0,
        title: r.get(2)?,
        author: r.get(3)?,
        state: PrState::Open,
        draft: r.get(5)?,
        head_sha: r.get(6)?,
        head_ref: r.get(7)?,
        base_ref: r.get(8)?,
        body: r.get(9)?,
        html_url: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        closed_at: r.get(13)?,
        merged_at: r.get(14)?,
    };
    Ok(from_db(number).and_then(|number| {
        Ok(PullRequest {
            number,
            state: parse_state(&state)?,
            ..pr
        })
    }))
}

impl Store {
    /// Stores the open pull requests just fetched for `repo_id` and reports
    /// what changed against the stored rows, all in one transaction.
    pub fn apply_open_pulls(
        &self,
        repo_id: i64,
        pulls: &[PullInput],
        now: DateTime<Utc>,
    ) -> Result<ApplyOutcome, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut changes = Vec::new();
        for p in pulls {
            let number = to_db(p.number)?;
            let old: Option<(String, String, bool, DateTime<Utc>)> = tx
                .query_row(
                    "SELECT state, head_sha, draft, updated_at FROM pull_requests \
                     WHERE repo_id = ?1 AND number = ?2",
                    params![repo_id, number],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let mut kinds = Vec::new();
            match &old {
                None => kinds.push(PrChangeKind::Opened),
                Some((state, ..)) if state != "open" => kinds.push(PrChangeKind::Opened),
                Some((_, sha, draft, updated)) => {
                    if *sha != p.head_sha {
                        kinds.push(PrChangeKind::HeadMoved {
                            from: sha.clone(),
                            to: p.head_sha.clone(),
                        });
                    }
                    if *draft != p.draft {
                        kinds.push(PrChangeKind::DraftChanged { draft: p.draft });
                    }
                    if kinds.is_empty() && p.updated_at > *updated {
                        kinds.push(PrChangeKind::Updated);
                    }
                }
            }
            tx.execute(
                "INSERT INTO pull_requests (repo_id, number, title, author, state, draft, \
                   head_sha, head_ref, base_ref, body, html_url, created_at, updated_at, \
                   closed_at, merged_at, first_seen_at, last_seen_at) \
                 VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13, ?13) \
                 ON CONFLICT (repo_id, number) DO UPDATE SET \
                   title = excluded.title, author = excluded.author, state = 'open', \
                   draft = excluded.draft, head_sha = excluded.head_sha, \
                   head_ref = excluded.head_ref, base_ref = excluded.base_ref, \
                   body = excluded.body, html_url = excluded.html_url, \
                   created_at = excluded.created_at, updated_at = excluded.updated_at, \
                   closed_at = NULL, merged_at = NULL, last_seen_at = excluded.last_seen_at",
                params![
                    repo_id,
                    number,
                    p.title,
                    p.author,
                    p.draft,
                    p.head_sha,
                    p.head_ref,
                    p.base_ref,
                    p.body,
                    p.html_url,
                    p.created_at,
                    p.updated_at,
                    now
                ],
            )?;
            changes.extend(kinds.into_iter().map(|kind| PrChange {
                repo_id,
                number: p.number,
                kind,
            }));
        }
        let fetched: std::collections::BTreeSet<u64> = pulls.iter().map(|p| p.number).collect();
        let mut vanished = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT number FROM pull_requests WHERE repo_id = ?1 AND state = 'open' ORDER BY number",
            )?;
            let rows = stmt.query_map([repo_id], |r| r.get::<_, i64>(0))?;
            for n in rows {
                let n = from_db(n?)?;
                if !fetched.contains(&n) {
                    vanished.push(n);
                }
            }
        }
        tx.commit()?;
        Ok(ApplyOutcome { changes, vanished })
    }

    /// Marks a stored pull request merged or closed.
    pub fn mark_pr_closed(
        &self,
        repo_id: i64,
        number: u64,
        how: ClosedAs,
    ) -> Result<PrChange, StoreError> {
        let (state, at, kind) = match how {
            ClosedAs::Merged(at) => (PrState::Merged, at, PrChangeKind::Merged),
            ClosedAs::Closed(at) => (PrState::Closed, at, PrChangeKind::Closed),
        };
        let merged_at = (state == PrState::Merged).then_some(at);
        let n = self.conn.execute(
            "UPDATE pull_requests SET state = ?1, closed_at = ?2, merged_at = ?3 \
             WHERE repo_id = ?4 AND number = ?5",
            params![state_str(state), at, merged_at, repo_id, to_db(number)?],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(format!(
                "pull request {number} in repo {repo_id}"
            )));
        }
        Ok(PrChange {
            repo_id,
            number,
            kind,
        })
    }

    /// Open pull requests of a repo, most recently updated first.
    pub fn pull_requests(
        &self,
        repo_id: i64,
        filter: DraftFilter,
    ) -> Result<Vec<PullRequest>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT} WHERE repo_id = ?1 AND state = 'open' ORDER BY updated_at DESC, number DESC"
        ))?;
        let rows = stmt.query_map([repo_id], from_row)?;
        let mut out = Vec::new();
        for row in rows {
            let pr = row??;
            if filter.matches(pr.draft) {
                out.push(pr);
            }
        }
        Ok(out)
    }

    /// One pull request in any state.
    pub fn pull_request(
        &self,
        repo_id: i64,
        number: u64,
    ) -> Result<Option<PullRequest>, StoreError> {
        self.conn
            .query_row(
                &format!("{SELECT} WHERE repo_id = ?1 AND number = ?2"),
                params![repo_id, to_db(number)?],
                from_row,
            )
            .optional()?
            .transpose()
    }

    /// Every repo with its open ready and draft counts, in `repos()` order.
    pub fn repo_summaries(&self) -> Result<Vec<RepoSummary>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, \
               COALESCE(SUM(p.state = 'open' AND p.draft = 0), 0), \
               COALESCE(SUM(p.state = 'open' AND p.draft = 1), 0) \
             FROM repos r JOIN sources s ON s.id = r.source_id \
             LEFT JOIN pull_requests p ON p.repo_id = r.id \
             GROUP BY r.id ORDER BY s.name, r.owner, r.name",
        )?;
        let counts = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, u32>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        counts
            .into_iter()
            .map(|(id, open_ready, open_draft)| {
                let repo = self
                    .repo(id)?
                    .ok_or_else(|| StoreError::NotFound(format!("repo {id}")))?;
                Ok(RepoSummary {
                    repo,
                    open_ready,
                    open_draft,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::{DateTime, TimeZone, Utc};
    use url::Url;

    use super::super::{Store, StoreError};
    use super::*;
    use crate::model::{DraftFilter, PrChangeKind, PrState, SourceKind};
    use crate::store::NewSource;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 8, 12, 0, 0).unwrap()
    }

    fn store_with_repo() -> (Store, i64) {
        let s = Store::open_in_memory().unwrap();
        let src = s
            .insert_source(
                &NewSource {
                    name: "gh".into(),
                    kind: SourceKind::GitHub,
                    api_url: Url::parse("https://api.github.com/").unwrap(),
                },
                "me",
            )
            .unwrap();
        let r = s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
        (s, r.id)
    }

    fn pull(number: u64, draft: bool, sha: &str) -> PullInput {
        PullInput {
            number,
            title: format!("PR {number}"),
            author: "octo".into(),
            draft,
            head_sha: sha.into(),
            head_ref: "feature".into(),
            base_ref: "main".into(),
            body: None,
            html_url: format!("https://github.com/acme/widgets/pull/{number}"),
            created_at: now(),
            updated_at: now(),
        }
    }

    fn kinds(out: &ApplyOutcome) -> Vec<(u64, PrChangeKind)> {
        out.changes
            .iter()
            .map(|c| (c.number, c.kind.clone()))
            .collect()
    }

    #[test]
    fn first_apply_reports_every_pr_opened() {
        let (s, r) = store_with_repo();
        let out = s
            .apply_open_pulls(r, &[pull(1, false, "a1"), pull(2, true, "b1")], now())
            .unwrap();
        assert_eq!(
            kinds(&out),
            vec![(1, PrChangeKind::Opened), (2, PrChangeKind::Opened)]
        );
        assert!(out.vanished.is_empty());
    }

    #[test]
    fn reapplying_identical_data_reports_nothing() {
        let (s, r) = store_with_repo();
        let ps = [pull(1, false, "a1")];
        s.apply_open_pulls(r, &ps, now()).unwrap();
        assert!(
            s.apply_open_pulls(r, &ps, now())
                .unwrap()
                .changes
                .is_empty()
        );
    }

    #[test]
    fn head_and_draft_changes_are_detected() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(r, &[pull(1, true, "a1")], now())
            .unwrap();
        let out = s
            .apply_open_pulls(r, &[pull(1, false, "a2")], now())
            .unwrap();
        assert!(kinds(&out).contains(&(
            1,
            PrChangeKind::HeadMoved {
                from: "a1".into(),
                to: "a2".into()
            }
        )));
        assert!(kinds(&out).contains(&(1, PrChangeKind::DraftChanged { draft: false })));
    }

    #[test]
    fn newer_updated_at_alone_reports_updated() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(r, &[pull(1, false, "a")], now())
            .unwrap();
        let mut p = pull(1, false, "a");
        p.updated_at = now() + chrono::Duration::minutes(5);
        let out = s.apply_open_pulls(r, &[p], now()).unwrap();
        assert_eq!(kinds(&out), vec![(1, PrChangeKind::Updated)]);
    }

    #[test]
    fn reopened_pr_counts_as_opened() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(r, &[pull(1, false, "a")], now())
            .unwrap();
        s.mark_pr_closed(r, 1, ClosedAs::Closed(now())).unwrap();
        let out = s
            .apply_open_pulls(r, &[pull(1, false, "a")], now())
            .unwrap();
        assert_eq!(kinds(&out), vec![(1, PrChangeKind::Opened)]);
        let got = s.pull_request(r, 1).unwrap().unwrap();
        assert_eq!(got.state, PrState::Open);
        assert_eq!((got.closed_at, got.merged_at), (None, None));
    }

    #[test]
    fn missing_open_prs_are_vanished_not_deleted() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(r, &[pull(1, false, "a"), pull(2, false, "b")], now())
            .unwrap();
        assert_eq!(
            s.apply_open_pulls(r, &[pull(2, false, "b")], now())
                .unwrap()
                .vanished,
            vec![1]
        );
        assert!(s.pull_request(r, 1).unwrap().is_some());
    }

    #[test]
    fn merged_prs_leave_open_lists_but_stay_readable() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(r, &[pull(1, false, "a")], now())
            .unwrap();
        let c = s.mark_pr_closed(r, 1, ClosedAs::Merged(now())).unwrap();
        assert_eq!(c.kind, PrChangeKind::Merged);
        assert!(s.pull_requests(r, DraftFilter::Both).unwrap().is_empty());
        let got = s.pull_request(r, 1).unwrap().unwrap();
        assert_eq!(got.state, PrState::Merged);
        assert_eq!(got.merged_at, Some(now()));
    }

    #[test]
    fn closing_an_unknown_pr_is_not_found() {
        let (s, r) = store_with_repo();
        assert!(matches!(
            s.mark_pr_closed(r, 9, ClosedAs::Closed(now())),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn list_respects_draft_filter() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(
            r,
            &[pull(1, false, "a"), pull(2, true, "b"), pull(3, false, "c")],
            now(),
        )
        .unwrap();
        let nums = |f| {
            s.pull_requests(r, f)
                .unwrap()
                .iter()
                .map(|p| p.number)
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(nums(DraftFilter::Ready), BTreeSet::from([1, 3]));
        assert_eq!(nums(DraftFilter::Draft), BTreeSet::from([2]));
        assert_eq!(nums(DraftFilter::Both).len(), 3);
    }

    #[test]
    fn list_is_ordered_by_updated_at_descending() {
        let (s, r) = store_with_repo();
        let mut a = pull(1, false, "a");
        a.updated_at = now() - chrono::Duration::hours(1);
        let mut b = pull(2, false, "b");
        b.updated_at = now();
        s.apply_open_pulls(r, &[a, b], now()).unwrap();
        let order: Vec<u64> = s
            .pull_requests(r, DraftFilter::Both)
            .unwrap()
            .iter()
            .map(|p| p.number)
            .collect();
        assert_eq!(order, vec![2, 1]);
    }

    #[test]
    fn summaries_count_open_ready_and_draft() {
        let (s, r) = store_with_repo();
        s.apply_open_pulls(
            r,
            &[pull(1, false, "a"), pull(2, true, "b"), pull(3, false, "c")],
            now(),
        )
        .unwrap();
        s.mark_pr_closed(r, 3, ClosedAs::Closed(now())).unwrap();
        let sum = &s.repo_summaries().unwrap()[0];
        assert_eq!((sum.open_ready, sum.open_draft), (1, 1));
    }

    #[test]
    fn repos_with_no_prs_still_summarised() {
        let (s, _) = store_with_repo();
        let sums = s.repo_summaries().unwrap();
        assert_eq!(sums.len(), 1);
        assert_eq!((sums[0].open_ready, sums[0].open_draft), (0, 0));
    }
}
