//! SQLite store for sources, repos and pull requests.

mod migrate;
mod pulls;
mod repos;
mod sources;

pub use pulls::{ApplyOutcome, ClosedAs, PullInput};
pub use sources::NewSource;

use std::path::Path;

use rusqlite::Connection;

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[source] rusqlite::Error),
    #[error("already exists: {0}")]
    Conflict(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("corrupt data: {0}")]
    Corrupt(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        if let rusqlite::Error::SqliteFailure(f, msg) = &e
            && f.code == rusqlite::ErrorCode::ConstraintViolation
            && f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
        {
            return StoreError::Conflict(msg.clone().unwrap_or_else(|| "unique constraint".into()));
        }
        StoreError::Sqlite(e)
    }
}

/// Handle to the database. Owns one connection: `Send`, not `Sync`.
pub struct Store {
    conn: Connection,
}

impl Store {
    /// Opens (creating if needed) the database at `path` and migrates it.
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        Self::setup(Connection::open(path)?)
    }

    /// Opens a private in-memory database with the same setup as [`Store::open`].
    pub fn open_in_memory() -> Result<Store, StoreError> {
        Self::setup(Connection::open_in_memory()?)
    }

    fn setup(mut conn: Connection) -> Result<Store, StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        migrate::migrate(&mut conn)?;
        Ok(Store { conn })
    }

    /// The schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    #[cfg(test)]
    fn conn(&self) -> &Connection {
        &self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceKind;
    use chrono::Utc;
    use url::Url;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn new_source(name: &str) -> NewSource {
        NewSource {
            name: name.into(),
            kind: SourceKind::GitHub,
            api_url: Url::parse("https://api.github.com/").unwrap(),
        }
    }

    #[test]
    fn fresh_store_is_at_latest_schema() {
        assert_eq!(store().schema_version().unwrap(), 1);
    }

    #[test]
    fn reopening_a_file_store_does_not_rerun_migrations() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("r.db");
        Store::open(&p)
            .unwrap()
            .insert_source(&new_source("gh"), "me")
            .unwrap();
        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), 1);
        assert_eq!(s.sources().unwrap().len(), 1);
    }

    #[test]
    fn duplicate_source_name_is_conflict() {
        let s = store();
        s.insert_source(&new_source("gh"), "me").unwrap();
        assert!(matches!(
            s.insert_source(&new_source("gh"), "me"),
            Err(StoreError::Conflict(_))
        ));
    }

    #[test]
    fn repo_names_are_unique_case_insensitively_per_source() {
        let s = store();
        let src = s.insert_source(&new_source("gh"), "me").unwrap();
        s.insert_repo(src.id, "Acme", "Widgets", "main").unwrap();
        assert!(matches!(
            s.insert_repo(src.id, "acme", "widgets", "main"),
            Err(StoreError::Conflict(_))
        ));
        assert!(s.repo_by_name(src.id, "ACME", "widgets").unwrap().is_some());
    }

    #[test]
    fn repo_carries_its_source_name() {
        let s = store();
        let src = s.insert_source(&new_source("work"), "me").unwrap();
        let r = s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
        assert_eq!(
            (r.source_name.as_str(), r.full_name().as_str()),
            ("work", "acme/widgets")
        );
    }

    #[test]
    fn deleting_a_source_cascades_to_repos() {
        let s = store();
        let src = s.insert_source(&new_source("gh"), "me").unwrap();
        s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
        s.delete_source(src.id).unwrap();
        assert!(s.repos().unwrap().is_empty());
    }

    fn repo_fixture(s: &Store) -> crate::model::Repo {
        let src = s.insert_source(&new_source("gh"), "me").unwrap();
        s.insert_repo(src.id, "acme", "widgets", "main").unwrap()
    }

    #[test]
    fn poll_error_keeps_previous_etag() {
        let s = store();
        let r = repo_fixture(&s);
        s.record_poll(r.id, Some("\"abc\""), Utc::now(), None)
            .unwrap();
        s.record_poll(r.id, None, Utc::now(), Some("boom")).unwrap();
        assert_eq!(s.repo_etag(r.id).unwrap().as_deref(), Some("\"abc\""));
        assert_eq!(
            s.repo(r.id).unwrap().unwrap().last_error.as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn successful_poll_clears_error() {
        let s = store();
        let r = repo_fixture(&s);
        s.record_poll(r.id, None, Utc::now(), Some("boom")).unwrap();
        s.record_poll(r.id, None, Utc::now(), None).unwrap();
        let got = s.repo(r.id).unwrap().unwrap();
        assert_eq!(got.last_error, None);
        assert!(got.last_polled_at.is_some());
    }

    #[test]
    fn successful_poll_without_etag_clears_etag() {
        let s = store();
        let r = repo_fixture(&s);
        s.record_poll(r.id, Some("\"abc\""), Utc::now(), None)
            .unwrap();
        s.record_poll(r.id, None, Utc::now(), None).unwrap();
        assert_eq!(s.repo_etag(r.id).unwrap(), None);
    }

    #[test]
    fn set_source_login_updates_login() {
        let s = store();
        let src = s.insert_source(&new_source("gh"), "me").unwrap();
        s.set_source_login(src.id, "octo").unwrap();
        assert_eq!(
            s.source(src.id).unwrap().unwrap().login.as_deref(),
            Some("octo")
        );
        assert!(matches!(
            s.set_source_login(999, "x"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn no_column_can_hold_a_token() {
        let s = store();
        let n: i64 = s
            .conn()
            .query_row(
                "SELECT count(*) FROM pragma_table_list t JOIN pragma_table_info(t.name) c WHERE c.name LIKE '%token%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0);
    }
}
