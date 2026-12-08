//! Token storage: OS keychain in production, in-memory for tests.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// An access token. `Debug` never prints the value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Token(String);

impl Token {
    pub fn new(s: impl Into<String>) -> Token {
        Token(s.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error("secret store unavailable: {0}")]
    Unavailable(String),
    #[error("secret store error: {0}")]
    Backend(String),
}

/// Storage for per-source tokens, keyed by source name.
pub trait TokenStore: Send + Sync {
    fn set(&self, source: &str, token: &Token) -> Result<(), SecretsError>;
    fn get(&self, source: &str) -> Result<Option<Token>, SecretsError>;
    /// Deleting a missing entry is `Ok`.
    fn delete(&self, source: &str) -> Result<(), SecretsError>;
}

const SERVICE: &str = "repoman";

/// Token store backed by the OS keychain (macOS Keychain, Linux Secret Service).
pub struct KeyringTokenStore {
    service: String,
}

impl KeyringTokenStore {
    pub fn new() -> Self {
        Self::with_service(SERVICE)
    }

    /// Use a different keychain service name, so tests never touch real entries.
    pub fn with_service(service: &str) -> Self {
        Self {
            service: service.to_owned(),
        }
    }

    fn entry(&self, source: &str) -> Result<keyring::Entry, SecretsError> {
        keyring::Entry::new(&self.service, source).map_err(map_err)
    }
}

impl Default for KeyringTokenStore {
    fn default() -> Self {
        Self::new()
    }
}

fn map_err(e: keyring::Error) -> SecretsError {
    match e {
        keyring::Error::NoDefaultStore | keyring::Error::NoStorageAccess(_) => {
            if cfg!(target_os = "linux") {
                SecretsError::Unavailable(
                    "no Secret Service available; install and unlock gnome-keyring or KeePassXC"
                        .to_owned(),
                )
            } else {
                SecretsError::Unavailable(e.to_string())
            }
        }
        other => SecretsError::Backend(other.to_string()),
    }
}

impl TokenStore for KeyringTokenStore {
    fn set(&self, source: &str, token: &Token) -> Result<(), SecretsError> {
        self.entry(source)?
            .set_password(token.expose())
            .map_err(map_err)
    }

    fn get(&self, source: &str) -> Result<Option<Token>, SecretsError> {
        match self.entry(source)?.get_password() {
            Ok(p) => Ok(Some(Token::new(p))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(map_err(e)),
        }
    }

    fn delete(&self, source: &str) -> Result<(), SecretsError> {
        match self.entry(source)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(map_err(e)),
        }
    }
}

/// In-memory token store for tests.
#[derive(Default)]
pub struct MemoryTokenStore {
    tokens: Mutex<HashMap<String, Token>>,
}

impl TokenStore for MemoryTokenStore {
    fn set(&self, source: &str, token: &Token) -> Result<(), SecretsError> {
        self.tokens
            .lock()
            .unwrap()
            .insert(source.to_owned(), token.clone());
        Ok(())
    }

    fn get(&self, source: &str) -> Result<Option<Token>, SecretsError> {
        Ok(self.tokens.lock().unwrap().get(source).cloned())
    }

    fn delete(&self, source: &str) -> Result<(), SecretsError> {
        self.tokens.lock().unwrap().remove(source);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_debug_is_redacted() {
        assert_eq!(format!("{:?}", Token::new("ghp_secret")), "Token(***)");
    }

    #[test]
    fn memory_store_round_trips_and_deletes() {
        let s = MemoryTokenStore::default();
        s.set("gh", &Token::new("t1")).unwrap();
        assert_eq!(s.get("gh").unwrap().unwrap().expose(), "t1");
        s.delete("gh").unwrap();
        s.delete("gh").unwrap();
        assert!(s.get("gh").unwrap().is_none());
    }

    #[test]
    #[ignore = "touches the real OS keychain; run with --ignored"]
    fn keyring_store_round_trips() {
        let s = KeyringTokenStore::with_service("repoman-test");
        s.set("probe", &Token::new("t")).unwrap();
        assert_eq!(s.get("probe").unwrap().unwrap().expose(), "t");
        s.delete("probe").unwrap();
        assert!(s.get("probe").unwrap().is_none());
    }
}
