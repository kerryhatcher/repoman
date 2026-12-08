//! Repo rows and poll bookkeeping.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Row, params};

use super::{Store, StoreError};
use crate::model::Repo;

const SELECT: &str = "SELECT r.id, r.source_id, s.name, r.owner, r.name, r.default_branch, \
                      r.last_polled_at, r.last_error FROM repos r JOIN sources s ON s.id = r.source_id";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Repo> {
    Ok(Repo {
        id: r.get(0)?,
        source_id: r.get(1)?,
        source_name: r.get(2)?,
        owner: r.get(3)?,
        name: r.get(4)?,
        default_branch: r.get(5)?,
        last_polled_at: r.get(6)?,
        last_error: r.get(7)?,
    })
}

impl Store {
    pub fn insert_repo(
        &self,
        source_id: i64,
        owner: &str,
        name: &str,
        default_branch: &str,
    ) -> Result<Repo, StoreError> {
        self.conn.execute(
            "INSERT INTO repos (source_id, owner, name, default_branch, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![source_id, owner, name, default_branch, Utc::now()],
        )?;
        let id = self.conn.last_insert_rowid();
        self.repo(id)?
            .ok_or_else(|| StoreError::NotFound(format!("repo {id}")))
    }

    /// All repos, by source name then owner/name.
    pub fn repos(&self) -> Result<Vec<Repo>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("{SELECT} ORDER BY s.name, r.owner, r.name"))?;
        Ok(stmt
            .query_map([], from_row)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn repo(&self, id: i64) -> Result<Option<Repo>, StoreError> {
        Ok(self
            .conn
            .query_row(&format!("{SELECT} WHERE r.id = ?1"), [id], from_row)
            .optional()?)
    }

    pub fn repo_by_name(
        &self,
        source_id: i64,
        owner: &str,
        name: &str,
    ) -> Result<Option<Repo>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("{SELECT} WHERE r.source_id = ?1 AND r.owner = ?2 AND r.name = ?3"),
                params![source_id, owner, name],
                from_row,
            )
            .optional()?)
    }

    pub fn delete_repo(&self, id: i64) -> Result<(), StoreError> {
        let n = self.conn.execute("DELETE FROM repos WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        Ok(())
    }

    pub fn repo_etag(&self, id: i64) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row("SELECT etag FROM repos WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("repo {id}")))
    }

    /// Records a poll. With `Some(error)` the old etag is kept and `etag` is
    /// ignored. With `None` the poll succeeded and the stored etag becomes
    /// exactly `etag`.
    pub fn record_poll(
        &self,
        id: i64,
        etag: Option<&str>,
        at: DateTime<Utc>,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        let n = match error {
            Some(e) => self.conn.execute(
                "UPDATE repos SET last_polled_at = ?1, last_error = ?2 WHERE id = ?3",
                params![at, e, id],
            )?,
            None => self.conn.execute(
                "UPDATE repos SET last_polled_at = ?1, last_error = NULL, etag = ?2 WHERE id = ?3",
                params![at, etag, id],
            )?,
        };
        if n == 0 {
            return Err(StoreError::NotFound(format!("repo {id}")));
        }
        Ok(())
    }
}
