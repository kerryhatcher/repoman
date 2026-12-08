//! Minimal GitHub REST client.

mod error;
mod pulls;

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use url::Url;

pub use error::GitHubError;
pub use pulls::{Conditional, Pull};

use crate::secrets::Token;

/// The last rate-limit values seen in `x-ratelimit-*` headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    pub remaining: u32,
    pub limit: u32,
    pub reset_at: DateTime<Utc>,
}

/// A repository with the casing GitHub reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub owner: String,
    pub name: String,
    pub default_branch: String,
}

#[derive(Clone)]
pub struct GitHub {
    http: reqwest::Client,
    api_url: Url,
    token: Token,
    rate_limit: Arc<Mutex<Option<RateLimit>>>,
}

impl fmt::Debug for GitHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHub")
            .field("api_url", &self.api_url.as_str())
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct UserBody {
    login: String,
}

#[derive(Deserialize)]
struct RepoBody {
    name: String,
    owner: UserBody,
    default_branch: String,
}

impl GitHub {
    pub fn new(api_url: Url, token: Token) -> Result<GitHub, GitHubError> {
        let http = reqwest::Client::builder()
            .user_agent(format!("repoman/{}", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| GitHubError::Transport(e.to_string()))?;
        Ok(GitHub {
            http,
            api_url,
            token,
            rate_limit: Arc::new(Mutex::new(None)),
        })
    }

    /// The last rate-limit values seen, shared across clones.
    pub fn rate_limit(&self) -> Option<RateLimit> {
        *self.rate_limit.lock().expect("rate limit lock poisoned")
    }

    pub async fn current_user(&self) -> Result<String, GitHubError> {
        let user: UserBody = self.get_json("user").await?;
        Ok(user.login)
    }

    pub async fn get_repo(&self, owner: &str, name: &str) -> Result<RepoInfo, GitHubError> {
        let repo: RepoBody = self.get_json(&format!("repos/{owner}/{name}")).await?;
        Ok(RepoInfo {
            owner: repo.owner.login,
            name: repo.name,
            default_branch: repo.default_branch,
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, GitHubError> {
        let resp = self.send(Method::GET, path, None).await?;
        resp.json::<T>()
            .await
            .map_err(|e| GitHubError::Decode(e.to_string()))
    }

    /// Send a request to `path` (relative to the API URL), recording rate-limit
    /// headers and mapping error statuses.
    async fn send(
        &self,
        method: Method,
        path: &str,
        accept: Option<&str>,
    ) -> Result<reqwest::Response, GitHubError> {
        let url = self
            .api_url
            .join(path)
            .map_err(|e| GitHubError::Transport(format!("bad path {path}: {e}")))?;
        self.send_url(method, url, accept, None).await
    }

    /// Send a request to an absolute `url`. With `if_none_match`, a 304 is
    /// returned as a response instead of an error.
    async fn send_url(
        &self,
        method: Method,
        url: Url,
        accept: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<reqwest::Response, GitHubError> {
        let mut req = self
            .http
            .request(method, url)
            .bearer_auth(self.token.expose())
            .header("Accept", accept.unwrap_or("application/vnd.github+json"))
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(etag) = if_none_match {
            req = req.header("If-None-Match", etag);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| GitHubError::Transport(e.without_url().to_string()))?;
        self.record_rate_limit(resp.headers());
        let status = resp.status();
        if status.is_success() || (status == StatusCode::NOT_MODIFIED && if_none_match.is_some()) {
            return Ok(resp);
        }
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        Err(map_error(status, &headers, &body))
    }

    fn record_rate_limit(&self, headers: &HeaderMap) {
        let (Some(remaining), Some(limit), Some(reset)) = (
            header_num::<u32>(headers, "x-ratelimit-remaining"),
            header_num::<u32>(headers, "x-ratelimit-limit"),
            header_num::<i64>(headers, "x-ratelimit-reset"),
        ) else {
            return;
        };
        let Some(reset_at) = DateTime::from_timestamp(reset, 0) else {
            return;
        };
        *self.rate_limit.lock().expect("rate limit lock poisoned") = Some(RateLimit {
            remaining,
            limit,
            reset_at,
        });
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v: &HeaderValue| v.to_str().ok())
}

fn header_num<T: std::str::FromStr>(headers: &HeaderMap, name: &str) -> Option<T> {
    header_str(headers, name).and_then(|v| v.trim().parse().ok())
}

fn map_error(status: StatusCode, headers: &HeaderMap, body: &str) -> GitHubError {
    match status {
        StatusCode::UNAUTHORIZED => GitHubError::Unauthorized,
        StatusCode::NOT_FOUND => GitHubError::NotFound,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
            let retry_after = header_num::<i64>(headers, "retry-after");
            let exhausted = header_num::<u32>(headers, "x-ratelimit-remaining") == Some(0);
            if let Some(secs) = retry_after {
                GitHubError::RateLimited {
                    reset_at: Utc::now() + TimeDelta::seconds(secs),
                }
            } else if exhausted
                && let Some(reset_at) = header_num::<i64>(headers, "x-ratelimit-reset")
                    .and_then(|e| DateTime::from_timestamp(e, 0))
            {
                GitHubError::RateLimited { reset_at }
            } else {
                http_error(status, body)
            }
        }
        _ => http_error(status, body),
    }
}

fn http_error(status: StatusCode, body: &str) -> GitHubError {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_string());
    GitHubError::Http {
        status: status.as_u16(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SourceKind, api_url_for};
    use crate::testing::{repo_json, user_json};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn client(uri: &str, token: &str) -> GitHub {
        let url = api_url_for(SourceKind::GitHub, None, Some(uri)).unwrap();
        GitHub::new(url, Token::new(token)).unwrap()
    }

    #[tokio::test]
    async fn current_user_sends_auth_and_version_headers() {
        let gh = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", "Bearer t0k"))
            .and(header("x-github-api-version", "2022-11-28"))
            .and(header("accept", "application/vnd.github+json"))
            .and(header(
                "user-agent",
                format!("repoman/{}", env!("CARGO_PKG_VERSION")).as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
            .expect(1)
            .mount(&gh)
            .await;
        assert_eq!(
            client(&gh.uri(), "t0k").current_user().await.unwrap(),
            "octo"
        );
    }

    #[tokio::test]
    async fn ghes_requests_stay_under_api_v3() {
        let gh = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
            .expect(1)
            .mount(&gh)
            .await;
        let url = api_url_for(
            SourceKind::Ghes,
            None,
            Some(&format!("{}/api/v3", gh.uri())),
        )
        .unwrap();
        assert_eq!(
            GitHub::new(url, Token::new("t"))
                .unwrap()
                .current_user()
                .await
                .unwrap(),
            "octo"
        );
    }

    async fn err_for(resp: ResponseTemplate) -> GitHubError {
        let gh = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(resp)
            .mount(&gh)
            .await;
        client(&gh.uri(), "t").current_user().await.unwrap_err()
    }

    #[tokio::test]
    async fn status_codes_map_to_errors() {
        assert_eq!(
            err_for(ResponseTemplate::new(401)).await,
            GitHubError::Unauthorized
        );
        assert_eq!(
            err_for(ResponseTemplate::new(404)).await,
            GitHubError::NotFound
        );

        let e = err_for(
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", "1765000000"),
        )
        .await;
        assert_eq!(
            e,
            GitHubError::RateLimited {
                reset_at: DateTime::from_timestamp(1_765_000_000, 0).unwrap()
            }
        );

        let e = err_for(ResponseTemplate::new(429).insert_header("retry-after", "60")).await;
        let GitHubError::RateLimited { reset_at } = e else {
            panic!("expected RateLimited, got {e:?}");
        };
        let delta = (reset_at - Utc::now()).num_seconds();
        assert!((55..=65).contains(&delta), "delta was {delta}");

        let e = err_for(
            ResponseTemplate::new(500).set_body_json(serde_json::json!({"message": "boom"})),
        )
        .await;
        assert_eq!(
            e,
            GitHubError::Http {
                status: 500,
                message: "boom".into()
            }
        );
    }

    #[tokio::test]
    async fn rate_limit_headers_are_recorded() {
        let gh = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(user_json("octo"))
                    .insert_header("x-ratelimit-remaining", "4321")
                    .insert_header("x-ratelimit-limit", "5000")
                    .insert_header("x-ratelimit-reset", "1765000000"),
            )
            .mount(&gh)
            .await;
        let c = client(&gh.uri(), "t");
        assert_eq!(c.rate_limit(), None);
        c.current_user().await.unwrap();
        let expected = RateLimit {
            remaining: 4321,
            limit: 5000,
            reset_at: "2025-12-06T05:46:40Z".parse().unwrap(),
        };
        assert_eq!(c.rate_limit(), Some(expected));
        assert_eq!(c.clone().rate_limit(), Some(expected));
    }

    #[tokio::test]
    async fn get_repo_returns_canonical_names() {
        let gh = MockServer::start().await;
        let mut body = repo_json("acme", "Widgets");
        body["default_branch"] = "trunk".into();
        Mock::given(method("GET"))
            .and(path("/repos/ACME/widgets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&gh)
            .await;
        assert_eq!(
            client(&gh.uri(), "t")
                .get_repo("ACME", "widgets")
                .await
                .unwrap(),
            RepoInfo {
                owner: "acme".into(),
                name: "Widgets".into(),
                default_branch: "trunk".into()
            }
        );
    }

    #[test]
    fn debug_never_prints_token() {
        let gh = GitHub::new(
            "https://api.github.com/".parse().unwrap(),
            Token::new("ghp_supersecret"),
        )
        .unwrap();
        assert!(!format!("{gh:?}").contains("ghp_supersecret"));
    }
}
