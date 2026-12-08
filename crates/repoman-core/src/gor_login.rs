//! Reuse of logins made with `gor auth login`.
//!
//! `gor` keeps a token per host. This module lists those hosts, reads a token,
//! and maps a gor host onto the source settings repoman needs, so an interface
//! can offer "use my gor login" without asking for a pasted token. The token
//! then goes through the normal `AddSource` and `SetToken` requests, so it is
//! verified and stored in repoman's own keychain entry like any other.

use serde::Serialize;
use url::Url;

use crate::model::SourceKind;
use crate::secrets::Token;

/// A host with a login stored by gor. Carries no token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GorLogin {
    /// The host, for example `github.com` or `ghe.example.com`.
    pub host: String,
    /// The login name gor recorded at sign-in, if known.
    pub user: Option<String>,
}

impl GorLogin {
    /// The source settings that match this login's host.
    pub fn source_params(&self) -> SourceParams {
        source_params(&self.host)
    }

    /// A valid source name suggested for this host.
    pub fn suggested_name(&self) -> String {
        suggested_name(&self.host)
    }
}

/// The `kind`, `host` and `api_url` to give `AddSource` for a gor host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceParams {
    pub kind: SourceKind,
    pub host: Option<String>,
    pub api_url: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum GorLoginError {
    /// gor's credential store could not be read.
    #[error("could not read gor's stored logins: {0}")]
    Store(String),
    /// A blocking read panicked or was cancelled.
    #[error("reading gor's stored logins failed: {0}")]
    Task(String),
}

/// Maps a gor host to source settings.
///
/// `github.com` is a plain GitHub source. A `*.ghe.com` data-residency host has
/// its API on `api.<host>`, so it gets an explicit API URL. Anything else is a
/// GitHub Enterprise Server host.
pub fn source_params(host: &str) -> SourceParams {
    if host == "github.com" {
        SourceParams {
            kind: SourceKind::GitHub,
            host: None,
            api_url: None,
        }
    } else if host.ends_with(".ghe.com") {
        SourceParams {
            kind: SourceKind::Ghes,
            host: Some(host.to_owned()),
            api_url: Some(format!("https://api.{host}/")),
        }
    } else {
        SourceParams {
            kind: SourceKind::Ghes,
            host: Some(host.to_owned()),
            api_url: None,
        }
    }
}

/// The gor host that holds the token for a source with this API URL, if the URL
/// has one of the shapes [`source_params`] produces.
pub fn host_for_api_url(api_url: &Url) -> Option<String> {
    let host = api_url.host_str()?;
    if host == "api.github.com" {
        return Some("github.com".to_owned());
    }
    if let Some(rest) = host.strip_prefix("api.")
        && rest.ends_with(".ghe.com")
    {
        return Some(rest.to_owned());
    }
    api_url
        .path()
        .starts_with("/api/v3")
        .then(|| host.to_owned())
}

/// A source name derived from a host: lowercase letters, digits and `-`, at
/// most 32 characters, starting with a letter or digit.
pub fn suggested_name(host: &str) -> String {
    if host == "github.com" {
        return "github".to_owned();
    }
    let name: String = host
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    let name = if name.len() > 32 { &name[..32] } else { name };
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        "gor".to_owned()
    } else {
        name.to_owned()
    }
}

/// Lists the hosts that have a token stored by gor.
pub async fn stored_logins() -> Result<Vec<GorLogin>, GorLoginError> {
    blocking(|| {
        gor_core::auth::store::stored_logins()
            .map(|logins| {
                logins
                    .into_iter()
                    .map(|l| GorLogin {
                        host: l.host,
                        user: l.user,
                    })
                    .collect()
            })
            .map_err(|e| GorLoginError::Store(e.to_string()))
    })
    .await
}

/// Reads gor's token for `host`, or `None` when it has none.
pub async fn token_for(host: &str) -> Result<Option<Token>, GorLoginError> {
    let host = host.to_owned();
    blocking(move || {
        gor_core::auth::store::stored_token(&host)
            .map(|t| t.map(|t| Token::new(t.expose())))
            .map_err(|e| GorLoginError::Store(e.to_string()))
    })
    .await
}

/// Runs a blocking read off the async runtime; the keychain can block on a prompt.
async fn blocking<T, F>(f: F) -> Result<T, GorLoginError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, GorLoginError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| GorLoginError::Task(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{api_url_for, validate_source_name};

    #[test]
    fn github_com_is_a_plain_github_source() {
        let p = source_params("github.com");
        assert_eq!(p.kind, SourceKind::GitHub);
        assert_eq!((p.host, p.api_url), (None, None));
    }

    #[test]
    fn other_hosts_are_ghes() {
        let p = source_params("ghe.example.com");
        assert_eq!(p.kind, SourceKind::Ghes);
        assert_eq!(p.host.as_deref(), Some("ghe.example.com"));
        assert_eq!(p.api_url, None);
    }

    #[test]
    fn data_residency_hosts_get_an_api_subdomain() {
        let p = source_params("acme.ghe.com");
        assert_eq!(p.kind, SourceKind::Ghes);
        assert_eq!(p.api_url.as_deref(), Some("https://api.acme.ghe.com/"));
    }

    #[test]
    fn every_mapping_is_accepted_by_api_url_for() {
        for host in ["github.com", "ghe.example.com", "acme.ghe.com"] {
            let p = source_params(host);
            api_url_for(p.kind, p.host.as_deref(), p.api_url.as_deref())
                .unwrap_or_else(|e| panic!("{host}: {e}"));
        }
    }

    #[test]
    fn api_url_maps_back_to_the_gor_host() {
        for host in ["github.com", "ghe.example.com", "acme.ghe.com"] {
            let p = source_params(host);
            let url = api_url_for(p.kind, p.host.as_deref(), p.api_url.as_deref()).unwrap();
            assert_eq!(host_for_api_url(&url).as_deref(), Some(host), "{url}");
        }
    }

    #[test]
    fn unrecognised_api_url_has_no_gor_host() {
        let url = Url::parse("https://example.com/other/").unwrap();
        assert_eq!(host_for_api_url(&url), None);
    }

    #[test]
    fn suggested_names_are_valid_source_names() {
        for host in [
            "github.com",
            "ghe.example.com",
            "acme.ghe.com",
            "Very-Long-Host-Name.With.Many.Labels.Internal.Example.COM",
            "10.0.0.1",
            "-.-",
        ] {
            let name = suggested_name(host);
            assert!(
                validate_source_name(&name).is_ok(),
                "{host} -> {name:?} is not a valid source name"
            );
        }
        assert_eq!(suggested_name("github.com"), "github");
        assert_eq!(suggested_name("ghe.example.com"), "ghe-example-com");
    }
}
