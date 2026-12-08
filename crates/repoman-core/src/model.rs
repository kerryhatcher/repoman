//! Core domain model: sources, repos, pull requests and filters.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

/// Errors from validating or parsing model values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error(
        "invalid source name {0:?}: use 1-32 chars of a-z, 0-9 and '-', starting with a letter or digit"
    )]
    InvalidSourceName(String),
    #[error("invalid repository name {0:?}: expected \"owner/name\"")]
    InvalidFullName(String),
    #[error("a host is required for a GHES source")]
    MissingHost,
    #[error(
        "a host only applies to ghes sources, not {}; use --api-url for an EMU data-residency host",
        .0.as_str()
    )]
    HostNotApplicable(SourceKind),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("refusing plain http for non-loopback URL: {0}")]
    InsecureUrl(String),
}

/// The flavour of GitHub a source talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    GitHub,
    Emu,
    Ghes,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SourceKind::GitHub => "github",
            SourceKind::Emu => "emu",
            SourceKind::Ghes => "ghes",
        }
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SourceKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "github" => Ok(SourceKind::GitHub),
            "emu" => Ok(SourceKind::Emu),
            "ghes" => Ok(SourceKind::Ghes),
            other => Err(format!(
                "unknown source kind {other:?} (expected github, emu or ghes)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub id: i64,
    pub name: String,
    pub kind: SourceKind,
    pub api_url: Url,
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    pub id: i64,
    pub source_id: i64,
    pub source_name: String,
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

impl Repo {
    /// `"owner/name"`.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequest {
    pub repo_id: i64,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: PrState,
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

/// Which pull requests to count or list, by draft status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DraftFilter {
    #[default]
    Ready,
    Draft,
    Both,
}

impl DraftFilter {
    pub const ALL: [DraftFilter; 3] = [DraftFilter::Ready, DraftFilter::Draft, DraftFilter::Both];

    pub fn matches(self, draft: bool) -> bool {
        match self {
            DraftFilter::Ready => !draft,
            DraftFilter::Draft => draft,
            DraftFilter::Both => true,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DraftFilter::Ready => "ready",
            DraftFilter::Draft => "draft",
            DraftFilter::Both => "both",
        }
    }
}

impl fmt::Display for DraftFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DraftFilter {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ready" => Ok(DraftFilter::Ready),
            "draft" => Ok(DraftFilter::Draft),
            "both" => Ok(DraftFilter::Both),
            other => Err(format!(
                "unknown draft filter {other:?} (expected ready, draft or both)"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoSummary {
    pub repo: Repo,
    pub open_ready: u32,
    pub open_draft: u32,
}

impl RepoSummary {
    pub fn open_count(&self, filter: DraftFilter) -> u32 {
        match filter {
            DraftFilter::Ready => self.open_ready,
            DraftFilter::Draft => self.open_draft,
            DraftFilter::Both => self.open_ready + self.open_draft,
        }
    }
}

/// Sum of open PRs across `summaries` under `filter`.
pub fn total_open(summaries: &[RepoSummary], filter: DraftFilter) -> u32 {
    summaries.iter().map(|s| s.open_count(filter)).sum()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PrChangeKind {
    Opened,
    HeadMoved { from: String, to: String },
    DraftChanged { draft: bool },
    Updated,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrChange {
    pub repo_id: i64,
    pub number: u64,
    pub kind: PrChangeKind,
}

/// A short "how long ago" label such as `"3h ago"`. Times in the future read as
/// `"just now"`.
pub fn relative_time(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - t).num_seconds();
    match secs {
        s if s < 60 => "just now".to_string(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

const GITHUB_API: &str = "https://api.github.com/";

/// Rejects a URL that carries a username or password. The error never
/// echoes the URL, since that is the credential.
fn reject_credentials(url: &Url) -> Result<(), ModelError> {
    if url.username().is_empty() && url.password().is_none() {
        Ok(())
    } else {
        Err(ModelError::InvalidUrl(
            "credentials are not allowed in the URL; the token is stored separately".into(),
        ))
    }
}

/// Builds the API base URL for a source. An override replaces the derived URL
/// for any kind (this also covers EMU data-residency hosts on `*.ghe.com`).
/// A host applies to GHES only. Credentials in the URL or host are refused.
/// The result always ends in `/`; plain http is only accepted for loopback.
pub fn api_url_for(
    kind: SourceKind,
    host: Option<&str>,
    override_url: Option<&str>,
) -> Result<Url, ModelError> {
    let host = host.filter(|h| !h.is_empty());
    if host.is_some() && kind != SourceKind::Ghes {
        return Err(ModelError::HostNotApplicable(kind));
    }
    let mut url = if let Some(raw) = override_url {
        let url = Url::parse(raw).map_err(|e| {
            // Do not echo input that may hold a credential.
            let shown = if raw.contains('@') { "<redacted>" } else { raw };
            ModelError::InvalidUrl(format!("{shown}: {e}"))
        })?;
        reject_credentials(&url)?;
        url
    } else {
        match kind {
            SourceKind::GitHub | SourceKind::Emu => {
                Url::parse(GITHUB_API).expect("constant URL is valid")
            }
            SourceKind::Ghes => {
                let host = host.ok_or(ModelError::MissingHost)?;
                if host.contains('@') {
                    return Err(ModelError::InvalidUrl(
                        "credentials are not allowed in the host; the token is stored separately"
                            .into(),
                    ));
                }
                let url = Url::parse(&format!("https://{host}/api/v3/"))
                    .map_err(|e| ModelError::InvalidUrl(format!("{host}: {e}")))?;
                if url.path() != "/api/v3/" || url.query().is_some() || url.fragment().is_some() {
                    return Err(ModelError::InvalidUrl(host.to_string()));
                }
                url
            }
        }
    };
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&url) => {}
        "http" => return Err(ModelError::InsecureUrl(url.to_string())),
        other => {
            return Err(ModelError::InvalidUrl(format!(
                "unsupported scheme {other:?}"
            )));
        }
    }
    if url.host().is_none() {
        return Err(ModelError::InvalidUrl(url.to_string()));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
        Some(Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// A source name matches `^[a-z0-9][a-z0-9-]{0,31}$`.
pub fn validate_source_name(name: &str) -> Result<(), ModelError> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && b == b'-'));
    if ok {
        Ok(())
    } else {
        Err(ModelError::InvalidSourceName(name.to_string()))
    }
}

/// Splits `"owner/name"` into its two parts. Each part is ASCII letters,
/// digits, `-`, `_` and `.`, and neither is `.` or `..`, so both are safe to
/// put in a request path.
pub fn parse_full_name(s: &str) -> Result<(String, String), ModelError> {
    let valid = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    match s.split_once('/') {
        Some((owner, name)) if valid(owner) && valid(name) => {
            Ok((owner.to_string(), name.to_string()))
        }
        _ => Err(ModelError::InvalidFullName(s.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_time_buckets() {
        let now = Utc::now();
        let ago = |s: i64| relative_time(now - chrono::Duration::seconds(s), now);
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(5 * 60), "5m ago");
        assert_eq!(ago(3 * 3600), "3h ago");
        assert_eq!(ago(2 * 86400), "2d ago");
    }

    fn sample_repo() -> Repo {
        Repo {
            id: 1,
            source_id: 1,
            source_name: "work-emu".into(),
            owner: "acme".into(),
            name: "widgets".into(),
            default_branch: "main".into(),
            last_polled_at: None,
            last_error: None,
        }
    }

    #[test]
    fn github_and_emu_default_to_api_github_com() {
        assert_eq!(
            api_url_for(SourceKind::GitHub, None, None)
                .unwrap()
                .as_str(),
            "https://api.github.com/"
        );
        assert_eq!(
            api_url_for(SourceKind::Emu, None, None).unwrap().as_str(),
            "https://api.github.com/"
        );
    }
    #[test]
    fn ghes_builds_api_v3_with_trailing_slash() {
        assert_eq!(
            api_url_for(SourceKind::Ghes, Some("ghe.example.com"), None)
                .unwrap()
                .as_str(),
            "https://ghe.example.com/api/v3/"
        );
        assert!(matches!(
            api_url_for(SourceKind::Ghes, None, None),
            Err(ModelError::MissingHost)
        ));
    }
    #[test]
    fn override_url_is_normalised_to_trailing_slash() {
        assert_eq!(
            api_url_for(SourceKind::Emu, None, Some("https://api.acme.ghe.com"))
                .unwrap()
                .as_str(),
            "https://api.acme.ghe.com/"
        );
        assert_eq!(
            api_url_for(
                SourceKind::Ghes,
                None,
                Some("https://ghe.example.com/api/v3")
            )
            .unwrap()
            .as_str(),
            "https://ghe.example.com/api/v3/"
        );
    }
    #[test]
    fn plain_http_only_allowed_for_loopback() {
        assert!(api_url_for(SourceKind::GitHub, None, Some("http://127.0.0.1:8080")).is_ok());
        assert!(api_url_for(SourceKind::GitHub, None, Some("http://localhost:8080")).is_ok());
        assert!(matches!(
            api_url_for(SourceKind::GitHub, None, Some("http://ghe.example.com")),
            Err(ModelError::InsecureUrl(_))
        ));
    }
    #[test]
    fn credentials_in_the_url_are_rejected_without_echoing_them() {
        let cases = [
            (
                SourceKind::Ghes,
                None,
                Some("https://user:SECRET@ghe.example.com/api/v3"),
            ),
            (
                SourceKind::GitHub,
                None,
                Some("https://SECRET@api.github.com"),
            ),
            (SourceKind::Ghes, Some("user:SECRET@ghe.example.com"), None),
            (SourceKind::Ghes, Some("SECRET@ghe.example.com"), None),
        ];
        for (kind, host, url) in cases {
            let r = api_url_for(kind, host, url);
            let Err(e @ ModelError::InvalidUrl(_)) = &r else {
                panic!("{host:?} {url:?}: {r:?}");
            };
            assert!(!e.to_string().contains("SECRET"), "{e}");
        }
    }
    #[test]
    fn host_is_rejected_for_kinds_that_ignore_it() {
        for kind in [SourceKind::GitHub, SourceKind::Emu] {
            let r = api_url_for(kind, Some("acme.ghe.com"), None);
            assert_eq!(r, Err(ModelError::HostNotApplicable(kind)));
            let r = api_url_for(kind, Some("acme.ghe.com"), Some("https://api.acme.ghe.com"));
            assert_eq!(r, Err(ModelError::HostNotApplicable(kind)));
        }
        let msg = ModelError::HostNotApplicable(SourceKind::Emu).to_string();
        assert!(msg.contains("--api-url"), "{msg}");
        // An empty host counts as no host.
        assert!(api_url_for(SourceKind::GitHub, Some(""), None).is_ok());
    }
    #[test]
    fn source_names_are_short_lowercase_slugs() {
        assert!(validate_source_name("work-emu").is_ok());
        for bad in ["", "Work", "has space", "a/b", &"x".repeat(33)] {
            assert!(validate_source_name(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn full_name_splits_owner_and_repo() {
        assert_eq!(
            parse_full_name("acme/widgets").unwrap(),
            ("acme".into(), "widgets".into())
        );
        for bad in ["acme", "acme/", "/w", "a/b/c", "acme widgets/x"] {
            assert!(parse_full_name(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn full_name_rejects_unsafe_path_segments() {
        for bad in [
            "./x", "x/.", "../x", "x/..", "a b/c", "a/b\tc", "a@b/c", "a/b:c", "a:b/c", "a/b/c",
        ] {
            assert!(parse_full_name(bad).is_err(), "{bad}");
        }
        assert!(parse_full_name("a.b/.github").is_ok());
        assert!(parse_full_name("acme/...").is_ok());
    }
    #[test]
    fn draft_filter_defaults_to_ready_and_matches() {
        assert_eq!(DraftFilter::default(), DraftFilter::Ready);
        assert!(DraftFilter::Ready.matches(false) && !DraftFilter::Ready.matches(true));
        assert!(DraftFilter::Draft.matches(true) && !DraftFilter::Draft.matches(false));
        assert!(DraftFilter::Both.matches(true) && DraftFilter::Both.matches(false));
        assert_eq!("both".parse::<DraftFilter>().unwrap(), DraftFilter::Both);
    }
    #[test]
    fn summary_counts_follow_filter() {
        let s = RepoSummary {
            repo: sample_repo(),
            open_ready: 3,
            open_draft: 2,
        };
        assert_eq!(
            (
                s.open_count(DraftFilter::Ready),
                s.open_count(DraftFilter::Draft),
                s.open_count(DraftFilter::Both)
            ),
            (3, 2, 5)
        );
        assert_eq!(total_open(&[s.clone(), s], DraftFilter::Ready), 6);
    }
    #[test]
    fn source_kind_serialises_lowercase() {
        assert_eq!(
            serde_json::to_string(&SourceKind::Ghes).unwrap(),
            "\"ghes\""
        );
    }
}
