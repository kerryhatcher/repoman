//! Pull request listing, detail and diff.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use url::Url;

use super::{GitHub, GitHubError};
use crate::store::PullInput;

/// Most pages `list_open_pulls` will follow: 100 pages of 100 is 10,000 open PRs.
const MAX_PAGES: usize = 100;

/// A pull request as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: String,
    pub draft: bool,
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    pub body: Option<String>,
    pub html_url: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub merged_at: Option<DateTime<Utc>>,
}

impl From<&Pull> for PullInput {
    fn from(p: &Pull) -> PullInput {
        PullInput {
            number: p.number,
            title: p.title.clone(),
            author: p.author.clone(),
            draft: p.draft,
            head_sha: p.head_sha.clone(),
            head_ref: p.head_ref.clone(),
            base_ref: p.base_ref.clone(),
            body: p.body.clone(),
            html_url: p.html_url.clone(),
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

/// The result of a conditional request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conditional<T> {
    NotModified,
    Modified { value: T, etag: Option<String> },
}

#[derive(Deserialize)]
struct WireUser {
    login: String,
}

#[derive(Deserialize)]
struct WireHead {
    sha: String,
    #[serde(rename = "ref")]
    ref_name: String,
}

#[derive(Deserialize)]
struct WireBase {
    #[serde(rename = "ref")]
    ref_name: String,
}

#[derive(Deserialize)]
struct WirePull {
    number: u64,
    title: String,
    /// `null` for deleted accounts.
    user: Option<WireUser>,
    state: String,
    #[serde(default)]
    draft: bool,
    head: WireHead,
    base: WireBase,
    body: Option<String>,
    html_url: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    merged_at: Option<DateTime<Utc>>,
}

impl From<WirePull> for Pull {
    fn from(w: WirePull) -> Pull {
        Pull {
            number: w.number,
            title: w.title,
            author: w.user.map_or_else(|| "ghost".to_string(), |u| u.login),
            state: w.state,
            draft: w.draft,
            head_sha: w.head.sha,
            head_ref: w.head.ref_name,
            base_ref: w.base.ref_name,
            body: w.body,
            html_url: w.html_url,
            created_at: w.created_at,
            updated_at: w.updated_at,
            closed_at: w.closed_at,
            merged_at: w.merged_at,
        }
    }
}

/// The URL of the `rel="next"` entry of a `Link` header, if any.
fn next_link(link: &str) -> Option<&str> {
    link.split(',').find_map(|part| {
        let (url, params) = part.split_once('>')?;
        let is_next = params
            .split(';')
            .any(|p| p.trim().replace(' ', "") == "rel=\"next\"");
        is_next.then(|| url.trim().trim_start_matches('<'))
    })
}

impl GitHub {
    /// List open pull requests, following pagination.
    ///
    /// `etag` is sent as `If-None-Match` on page 1 only. The returned etag is
    /// page 1's, and only when the list fits on one page: page 1's ETag cannot
    /// see changes on later pages.
    pub async fn list_open_pulls(
        &self,
        owner: &str,
        name: &str,
        etag: Option<&str>,
    ) -> Result<Conditional<Vec<Pull>>, GitHubError> {
        let mut url = self
            .api_url
            .join(&format!(
                "repos/{owner}/{name}/pulls?state=open&per_page=100"
            ))
            .map_err(|e| GitHubError::Transport(format!("bad repo path: {e}")))?;
        let mut seen = HashSet::new();
        let mut pulls = Vec::new();
        let mut first_etag = None;
        let mut pages = 0;
        loop {
            if !seen.insert(url.to_string()) || pages >= MAX_PAGES {
                return Err(GitHubError::Decode("pagination did not terminate".into()));
            }
            let first = pages == 0;
            pages += 1;
            let resp = self
                .send_url(Method::GET, url, None, if first { etag } else { None })
                .await?;
            if first && resp.status() == reqwest::StatusCode::NOT_MODIFIED {
                return Ok(Conditional::NotModified);
            }
            if first {
                first_etag = super::header_str(resp.headers(), "etag").map(str::to_string);
            }
            let next = super::header_str(resp.headers(), "link")
                .and_then(next_link)
                .map(str::to_string);
            let page: Vec<WirePull> = resp
                .json()
                .await
                .map_err(|e| GitHubError::Decode(e.without_url().to_string()))?;
            pulls.extend(page.into_iter().map(Pull::from));
            let Some(next) = next else { break };
            url = Url::parse(&next)
                .map_err(|e| GitHubError::Decode(format!("bad pagination link: {e}")))?;
            if url.origin() != self.api_url.origin() {
                return Err(GitHubError::Decode(format!(
                    "pagination link left {}",
                    self.api_url
                )));
            }
        }
        let etag = if pages == 1 { first_etag } else { None };
        Ok(Conditional::Modified { value: pulls, etag })
    }

    /// Fetch one pull request.
    pub async fn get_pull(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<Pull, GitHubError> {
        let wire: WirePull = self
            .get_json(&format!("repos/{owner}/{name}/pulls/{number}"))
            .await?;
        Ok(wire.into())
    }

    /// Fetch one pull request's unified diff.
    pub async fn get_pull_diff(
        &self,
        owner: &str,
        name: &str,
        number: u64,
    ) -> Result<String, GitHubError> {
        let resp = self
            .send(
                Method::GET,
                &format!("repos/{owner}/{name}/pulls/{number}"),
                Some("application/vnd.github.diff"),
            )
            .await
            .map_err(|e| match e {
                GitHubError::Http { status: 406, .. } => GitHubError::DiffTooLarge,
                other => other,
            })?;
        resp.text()
            .await
            .map_err(|e| GitHubError::Decode(e.without_url().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SourceKind, api_url_for};
    use crate::secrets::Token;
    use crate::testing::pull_json;
    use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn client(uri: &str) -> GitHub {
        let url = api_url_for(SourceKind::GitHub, None, Some(uri)).unwrap();
        GitHub::new(url, Token::new("t")).unwrap()
    }

    fn items(range: std::ops::Range<u64>) -> serde_json::Value {
        range
            .map(|n| pull_json(n, "t", false, "sha"))
            .collect::<Vec<_>>()
            .into()
    }

    const PULLS: &str = "/repos/acme/w/pulls";

    #[tokio::test]
    async fn list_open_pulls_follows_link_pagination() {
        let srv = MockServer::start().await;
        let next = format!(
            "<{}{PULLS}?state=open&per_page=100&page=2>; rel=\"next\"",
            srv.uri()
        );
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(query_param_is_missing("page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(items(0..100))
                    .insert_header("etag", "\"p1\"")
                    .insert_header("link", next.as_str()),
            )
            .expect(1)
            .mount(&srv)
            .await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(items(100..150)))
            .expect(1)
            .mount(&srv)
            .await;
        let Conditional::Modified { value, etag } = client(&srv.uri())
            .list_open_pulls("acme", "w", None)
            .await
            .unwrap()
        else {
            panic!("expected Modified");
        };
        assert_eq!(value.len(), 150);
        assert_eq!(etag, None);
    }

    #[tokio::test]
    async fn single_page_list_keeps_etag() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(items(0..3))
                    .insert_header("etag", "\"p1\""),
            )
            .mount(&srv)
            .await;
        let got = client(&srv.uri())
            .list_open_pulls("acme", "w", None)
            .await
            .unwrap();
        let Conditional::Modified { value, etag } = got else {
            panic!("expected Modified");
        };
        assert_eq!(value.len(), 3);
        assert_eq!(etag, Some("\"p1\"".to_string()));
    }

    #[tokio::test]
    async fn repeated_next_link_is_refused() {
        let srv = MockServer::start().await;
        let me = format!(
            "<{}{PULLS}?state=open&per_page=100>; rel=\"next\"",
            srv.uri()
        );
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(items(0..1))
                    .insert_header("link", me.as_str()),
            )
            .mount(&srv)
            .await;
        let err = client(&srv.uri())
            .list_open_pulls("acme", "w", None)
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::Decode(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn next_link_on_another_origin_is_refused() {
        let srv = MockServer::start().await;
        let other = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_json(items(0..1)))
            .expect(0)
            .mount(&other)
            .await;
        let link = format!("<{}{PULLS}?page=2>; rel=\"next\"", other.uri());
        Mock::given(method("GET"))
            .and(path(PULLS))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(items(0..1))
                    .insert_header("link", link.as_str()),
            )
            .mount(&srv)
            .await;
        let err = client(&srv.uri())
            .list_open_pulls("acme", "w", None)
            .await
            .unwrap_err();
        assert!(matches!(err, GitHubError::Decode(_)), "got {err:?}");
        other.verify().await;
    }

    #[tokio::test]
    async fn matching_etag_returns_not_modified() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(PULLS))
            .and(header("if-none-match", "\"p1\""))
            .respond_with(ResponseTemplate::new(304))
            .expect(1)
            .mount(&srv)
            .await;
        let got = client(&srv.uri())
            .list_open_pulls("acme", "w", Some("\"p1\""))
            .await
            .unwrap();
        assert!(matches!(got, Conditional::NotModified));
    }

    #[tokio::test]
    async fn pull_fields_map_from_github_json() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/w/pulls/7"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(pull_json(7, "Fix it", true, "abc123")),
            )
            .mount(&srv)
            .await;
        let p = client(&srv.uri()).get_pull("acme", "w", 7).await.unwrap();
        assert_eq!(
            p,
            Pull {
                number: 7,
                title: "Fix it".into(),
                author: "octo".into(),
                state: "open".into(),
                draft: true,
                head_sha: "abc123".into(),
                head_ref: "feature".into(),
                base_ref: "main".into(),
                body: None,
                html_url: "https://github.com/acme/widgets/pull/7".into(),
                created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
                updated_at: "2026-01-02T00:00:00Z".parse().unwrap(),
                closed_at: None,
                merged_at: None,
            }
        );
        let input = PullInput::from(&p);
        assert_eq!(
            (input.number, input.draft, input.head_sha.as_str()),
            (7, true, "abc123")
        );
    }

    #[tokio::test]
    async fn get_pull_reports_merged_at() {
        let srv = MockServer::start().await;
        let mut body = pull_json(8, "Done", false, "def");
        body["state"] = "closed".into();
        body["closed_at"] = "2026-12-01T00:00:00Z".into();
        body["merged_at"] = "2026-12-01T00:00:00Z".into();
        Mock::given(method("GET"))
            .and(path("/repos/acme/w/pulls/8"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&srv)
            .await;
        let p = client(&srv.uri()).get_pull("acme", "w", 8).await.unwrap();
        assert_eq!(p.state, "closed");
        assert_eq!(p.merged_at, Some("2026-12-01T00:00:00Z".parse().unwrap()));
    }

    #[tokio::test]
    async fn diff_uses_diff_media_type() {
        let srv = MockServer::start().await;
        let diff = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        Mock::given(method("GET"))
            .and(path("/repos/acme/w/pulls/7"))
            .and(header("accept", "application/vnd.github.diff"))
            .respond_with(ResponseTemplate::new(200).set_body_string(diff))
            .expect(1)
            .mount(&srv)
            .await;
        assert_eq!(
            client(&srv.uri())
                .get_pull_diff("acme", "w", 7)
                .await
                .unwrap(),
            diff
        );
    }

    #[tokio::test]
    async fn diff_too_large_maps_406() {
        let srv = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/w/pulls/7"))
            .respond_with(ResponseTemplate::new(406).set_body_json(serde_json::json!({
                "message": "Sorry, the diff exceeded the maximum number of lines (20000)"
            })))
            .mount(&srv)
            .await;
        let err = client(&srv.uri())
            .get_pull_diff("acme", "w", 7)
            .await
            .unwrap_err();
        assert_eq!(err, GitHubError::DiffTooLarge);
    }
}
