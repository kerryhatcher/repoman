//! Source rows.

use chrono::Utc;
use rusqlite::{OptionalExtension, Row, params};
use url::Url;

use super::{Store, StoreError};
use crate::model::{Source, SourceKind};

/// A source to insert.
#[derive(Debug, Clone)]
pub struct NewSource {
    pub name: String,
    pub kind: SourceKind,
    pub api_url: Url,
}

const COLS: &str = "id, name, kind, api_url, login";

fn from_row(r: &Row<'_>) -> Result<Source, StoreError> {
    let kind: String = r.get(2)?;
    let api_url: String = r.get(3)?;
    Ok(Source {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: kind.parse().map_err(StoreError::Corrupt)?,
        api_url: Url::parse(&api_url)
            .map_err(|e| StoreError::Corrupt(format!("source api_url {api_url:?}: {e}")))?,
        login: r.get(4)?,
    })
}

impl Store {
    pub fn insert_source(&self, s: &NewSource, login: &str) -> Result<Source, StoreError> {
        self.conn.execute(
            "INSERT INTO sources (name, kind, api_url, login, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![s.name, s.kind.as_str(), s.api_url.as_str(), login, Utc::now()],
        )?;
        let id = self.conn.last_insert_rowid();
        self.source(id)?
            .ok_or_else(|| StoreError::NotFound(format!("source {id}")))
    }

    /// All sources, ordered by name.
    pub fn sources(&self) -> Result<Vec<Source>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {COLS} FROM sources ORDER BY name"))?;
        let rows = stmt.query_map([], |r| Ok(from_row(r)))?;
        rows.map(|r| r?).collect()
    }

    pub fn source(&self, id: i64) -> Result<Option<Source>, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM sources WHERE id = ?1"),
                [id],
                |r| Ok(from_row(r)),
            )
            .optional()?
            .transpose()
    }

    pub fn source_by_name(&self, name: &str) -> Result<Option<Source>, StoreError> {
        self.conn
            .query_row(
                &format!("SELECT {COLS} FROM sources WHERE name = ?1"),
                [name],
                |r| Ok(from_row(r)),
            )
            .optional()?
            .transpose()
    }

    pub fn set_source_login(&self, id: i64, login: &str) -> Result<(), StoreError> {
        let n = self.conn.execute(
            "UPDATE sources SET login = ?1 WHERE id = ?2",
            params![login, id],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("source {id}")));
        }
        Ok(())
    }

    /// Deletes a source; its repos and their pull requests cascade.
    pub fn delete_source(&self, id: i64) -> Result<(), StoreError> {
        let n = self
            .conn
            .execute("DELETE FROM sources WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("source {id}")));
        }
        Ok(())
    }
}
