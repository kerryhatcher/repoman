CREATE TABLE sources (
  id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('github','emu','ghes')),
  api_url TEXT NOT NULL, login TEXT, created_at TEXT NOT NULL
);
CREATE TABLE repos (
  id INTEGER PRIMARY KEY,
  source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
  owner TEXT NOT NULL COLLATE NOCASE, name TEXT NOT NULL COLLATE NOCASE,
  default_branch TEXT NOT NULL, etag TEXT, last_polled_at TEXT, last_error TEXT,
  created_at TEXT NOT NULL, UNIQUE (source_id, owner, name)
);
CREATE TABLE pull_requests (
  id INTEGER PRIMARY KEY,
  repo_id INTEGER NOT NULL REFERENCES repos(id) ON DELETE CASCADE,
  number INTEGER NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('open','closed','merged')),
  draft INTEGER NOT NULL, head_sha TEXT NOT NULL, head_ref TEXT NOT NULL, base_ref TEXT NOT NULL,
  body TEXT, html_url TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
  closed_at TEXT, merged_at TEXT, first_seen_at TEXT NOT NULL, last_seen_at TEXT NOT NULL,
  UNIQUE (repo_id, number)
);
CREATE INDEX pull_requests_open ON pull_requests (repo_id, state, draft);
