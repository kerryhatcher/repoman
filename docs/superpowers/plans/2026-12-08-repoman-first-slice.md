# repoman First Slice Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver the design's first slice end to end: add a GitHub source (github.com, EMU or GHES), add repos, and see live repo and PR grids, PR detail and diffs. The CLI and the iced GUI both talk to a local daemon that polls GitHub and owns SQLite.

**Architecture:** `repoman-core` holds everything with logic in it: the model, paths, the SQLite store and migrations, token storage, the GitHub REST client, the diff parser, the socket protocol, the request handler (`Service`), the socket server, the client (with daemon auto-start) and the poller. A new `repoman-service` crate is a thin binary that wires these together and owns the socket and the database. `repoman-cli` and `repoman` (iced) are clients. They hold no state beyond what is on screen, and they get live updates from a subscription connection that the server pushes events to.

**Tech Stack:** Rust 2024 (rustc 1.100), tokio, serde/serde_json, rusqlite 0.43 (bundled, chrono), reqwest 0.13 (default rustls with platform verifier, `json`), keyring 4 (default `v1` feature), url 2, chrono 0.4, thiserror 2, directories 6, tracing/tracing-subscriber, clap 4 (derive), rpassword 7, iced 0.14 (`tokio` feature). Test-only: wiremock 0.6, tempfile 3, assert_cmd 2.

**Spec:** `docs/superpowers/specs/2026-12-08-repoman-design.md` (sections "Architecture", "Sources and GitHub access", "Polling", "Platforms and polling scale", "User-facing behavior", "First slice").

**Splitting:** One plan. Tasks 1-17 produce a working daemon plus CLI, which is the design's MVP order and a natural checkpoint. Tasks 18-21 add the GUI over the same protocol. The GUI portion is too small to justify its own plan.

## Global Constraints

- All logic lives in `repoman-core` (AGENTS.md). `repoman-service`, `repoman-cli` and `repoman` only handle input, presentation and wiring. If a function decides something (filtering, counting, validation, URL building, parsing), it goes in core.
- Work directly on `main`. No branches, no PRs. Commit after every task (more often is fine). Do not push unless the user asks. If they do, push as `kerryhatcher` with the one-off credential helper from `~/.claude/CLAUDE.md`.
- TDD: every code step is preceded by a failing test that was run and seen to fail. A test shown as a comment (`/* ... */` or `// ...` lines) is a specification: write it out with real assertions and see it fail before implementing. "Run and confirm pass" means every `test result:` line reads `ok` with `0 failed`.
- Personal MIT repo: no work-registry config in any manifest. `~/.cargo/config.toml` sets `registry.default = "cai-cargo"`, and `cargo add` would write `registry = "cai-cargo"`. **Edit manifests by hand. Never use `cargo add`.** Never add a `.cargo/config.toml` to the repo. Every task that touches a manifest ends with `grep -rn 'registry' Cargo.toml crates/*/Cargo.toml` printing nothing.
- Shared dependency versions go in root `[workspace.dependencies]`. Crates reference them with `x.workspace = true`. Every crate keeps `[lints] workspace = true`.
- macOS and Linux only. Use `tokio::net::UnixListener`/`UnixStream` and `std::os::unix`. No Windows code paths or cfgs.
- One local user, socket only. No TCP or HTTP listener anywhere. The data directory is created `0700` and the socket is `chmod 0600`.
- SQLite never holds token plaintext. Tokens live only in the OS keychain (`keyring`) and in daemon memory. Tokens never go on argv, in logs or in `Debug` output.
- Only `repoman-service` opens the SQLite database. Clients never touch it.
- Leave `repoman_core::greeting()` in place, because the uncommitted `repoman-mcp` crate calls it. The MCP crate is not changed in this plan.
- Every error enum in this plan derives `thiserror::Error` (variants that wrap another error use `#[from]` or `#[source]`), so wrapping errors such as `ServiceError` and `ClientError` can display their inner errors.
- Done means `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` both pass. Run both before every commit.
- End each commit message with the co-author trailer your harness specifies.

## Review Focus

1. **GHES base URL with a path** (`https://ghe.example.com/api/v3`). `Url::join` drops the last segment unless the base ends in `/`, so requests would hit `/repos/...` instead of `/api/v3/repos/...`. Expected: every request goes under `/api/v3/`. Pinned in Task 2 (`api_url_for` always ends in `/`) and Task 7 (`ghes_requests_stay_under_api_v3`).
2. **A repo with more than 100 open PRs.** Expected: every PR appears, not just the first page, and a change to a PR on page 2 or later is still seen. A list ETag covers only its own page, so a 304 on page 1 says nothing about page 2. The ETag is therefore kept only when the whole list fit on one page. A multi-page repo is polled unconditionally. Pinned in Task 8 (`list_open_pulls_follows_link_pagination`, `single_page_list_keeps_etag`) and Task 14 (`page_two_change_is_detected`).
3. **A token revoked or expired while the daemon runs** (401 during a poll). Expected: the repo's `last_error` reads `token rejected for source <name>; run repoman-cli source set-token <name>`, a `PollFailed` event fires, the poller backs off instead of retrying hot, and `repo list` shows the error. Pinned in Task 14 (`unauthorized_poll_records_error_and_backs_off`, `failed_poll_is_not_retried_hot`).
4. **The daemon crashed and left a stale socket file, or was never started.** Expected: the next daemon removes the stale socket and binds, and any client starts the daemon on demand. Pinned in Task 12 (`bind_replaces_stale_socket`) and Task 15 (`client_auto_starts_daemon`).
5. **A huge PR diff** (GitHub answers 406 for diffs it will not render). Expected: a clear `DiffTooLarge` error that names the PR's web URL, shown as a message in the CLI and GUI, not a crash or a blank pane. Pinned in Task 8 (`diff_too_large_maps_406`) and Task 20 (`diff_too_large_shows_message`).

---

### Task 1: Commit the repoman-mcp crate baseline

**Files:**
- Commit as-is: `crates/repoman-mcp/Cargo.toml`, `crates/repoman-mcp/src/main.rs`, `Cargo.lock`

- [ ] **Step 1: Confirm the workspace builds**

Run: `cargo build --workspace`
Expected: `Finished` with no errors.

- [ ] **Step 2: Confirm clippy is clean**

Run: `cargo clippy --workspace --all-targets -- -D warnings`
Expected: `Finished` with no warnings. If it fails, stop and report to the user. Do not edit the MCP crate to make it pass.

- [ ] **Step 3: Confirm there is no registry config**

Run: `grep -rn 'registry' Cargo.toml crates/*/Cargo.toml`
Expected: no output.

- [ ] **Step 4: Commit**

```bash
git add crates/repoman-mcp Cargo.lock
git commit -m "Add repoman-mcp stdio server crate"
```

---

### Task 2: Core domain model

**Files:**
- Modify: `Cargo.toml` (`[workspace.dependencies]`: add `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `thiserror = "2"`, `url = { version = "2", features = ["serde"] }`, `chrono = { version = "0.4", features = ["serde"] }`)
- Modify: `crates/repoman-core/Cargo.toml` (add `[dependencies]` for the five above)
- Modify: `crates/repoman-core/src/lib.rs` (add `pub mod model;`)
- Create: `crates/repoman-core/src/model.rs` (unit tests inline in `#[cfg(test)] mod tests`)

**Interfaces:**
- Produces (all `Debug, Clone, PartialEq, Serialize, Deserialize`):
  - `enum SourceKind { GitHub, Emu, Ghes }`, serde and `FromStr`/`Display` as `"github" | "emu" | "ghes"`
  - `struct Source { id: i64, name: String, kind: SourceKind, api_url: Url, login: Option<String> }`
  - `struct Repo { id: i64, source_id: i64, source_name: String, owner: String, name: String, default_branch: String, last_polled_at: Option<DateTime<Utc>>, last_error: Option<String> }` with `fn full_name(&self) -> String` (`"owner/name"`)
  - `enum PrState { Open, Closed, Merged }`, serde lowercase
  - `struct PullRequest { repo_id: i64, number: u64, title: String, author: String, state: PrState, draft: bool, head_sha: String, head_ref: String, base_ref: String, body: Option<String>, html_url: String, created_at: DateTime<Utc>, updated_at: DateTime<Utc>, closed_at: Option<DateTime<Utc>>, merged_at: Option<DateTime<Utc>> }`
  - `enum DraftFilter { #[default] Ready, Draft, Both }` (also `Copy, Eq, Default`), `fn matches(self, draft: bool) -> bool`, `FromStr`/`Display` as `"ready" | "draft" | "both"`, and `const ALL: [DraftFilter; 3]`
  - `struct RepoSummary { repo: Repo, open_ready: u32, open_draft: u32 }` with `fn open_count(&self, filter: DraftFilter) -> u32`, and `fn total_open(summaries: &[RepoSummary], filter: DraftFilter) -> u32` (the sum, used by `repoman-cli status` in Task 17)
  - `enum PrChangeKind { Opened, HeadMoved { from: String, to: String }, DraftChanged { draft: bool }, Updated, Merged, Closed }` and `struct PrChange { repo_id: i64, number: u64, kind: PrChangeKind }`
  - `fn api_url_for(kind: SourceKind, host: Option<&str>, override_url: Option<&str>) -> Result<Url, ModelError>`
  - `fn validate_source_name(name: &str) -> Result<(), ModelError>`
  - `fn parse_full_name(s: &str) -> Result<(String, String), ModelError>`
  - `enum ModelError` (thiserror) with variants `InvalidSourceName(String)`, `InvalidFullName(String)`, `MissingHost`, `InvalidUrl(String)`, `InsecureUrl(String)`

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn github_and_emu_default_to_api_github_com() {
    assert_eq!(api_url_for(SourceKind::GitHub, None, None).unwrap().as_str(), "https://api.github.com/");
    assert_eq!(api_url_for(SourceKind::Emu, None, None).unwrap().as_str(), "https://api.github.com/");
}
#[test] fn ghes_builds_api_v3_with_trailing_slash() {
    assert_eq!(api_url_for(SourceKind::Ghes, Some("ghe.example.com"), None).unwrap().as_str(),
               "https://ghe.example.com/api/v3/");
    assert!(matches!(api_url_for(SourceKind::Ghes, None, None), Err(ModelError::MissingHost)));
}
#[test] fn override_url_is_normalised_to_trailing_slash() {
    assert_eq!(api_url_for(SourceKind::Emu, None, Some("https://api.acme.ghe.com")).unwrap().as_str(),
               "https://api.acme.ghe.com/");
    assert_eq!(api_url_for(SourceKind::Ghes, None, Some("https://ghe.example.com/api/v3")).unwrap().as_str(),
               "https://ghe.example.com/api/v3/");
}
#[test] fn plain_http_only_allowed_for_loopback() {
    assert!(api_url_for(SourceKind::GitHub, None, Some("http://127.0.0.1:8080")).is_ok());
    assert!(api_url_for(SourceKind::GitHub, None, Some("http://localhost:8080")).is_ok());
    assert!(matches!(api_url_for(SourceKind::GitHub, None, Some("http://ghe.example.com")),
                     Err(ModelError::InsecureUrl(_))));
}
#[test] fn source_names_are_short_lowercase_slugs() {
    assert!(validate_source_name("work-emu").is_ok());
    for bad in ["", "Work", "has space", "a/b", &"x".repeat(33)] { assert!(validate_source_name(bad).is_err(), "{bad}"); }
}
#[test] fn full_name_splits_owner_and_repo() {
    assert_eq!(parse_full_name("acme/widgets").unwrap(), ("acme".into(), "widgets".into()));
    for bad in ["acme", "acme/", "/w", "a/b/c", "acme widgets/x"] { assert!(parse_full_name(bad).is_err(), "{bad}"); }
}
#[test] fn draft_filter_defaults_to_ready_and_matches() {
    assert_eq!(DraftFilter::default(), DraftFilter::Ready);
    assert!(DraftFilter::Ready.matches(false) && !DraftFilter::Ready.matches(true));
    assert!(DraftFilter::Draft.matches(true) && !DraftFilter::Draft.matches(false));
    assert!(DraftFilter::Both.matches(true) && DraftFilter::Both.matches(false));
    assert_eq!("both".parse::<DraftFilter>().unwrap(), DraftFilter::Both);
}
#[test] fn summary_counts_follow_filter() {
    let s = RepoSummary { repo: sample_repo(), open_ready: 3, open_draft: 2 };
    assert_eq!((s.open_count(DraftFilter::Ready), s.open_count(DraftFilter::Draft), s.open_count(DraftFilter::Both)), (3, 2, 5));
    assert_eq!(total_open(&[s.clone(), s], DraftFilter::Ready), 6);
}
#[test] fn source_kind_serialises_lowercase() {
    assert_eq!(serde_json::to_string(&SourceKind::Ghes).unwrap(), "\"ghes\"");
}
```

`sample_repo()` is a test-local helper that builds a `Repo`.

- [ ] **Step 2: Run the tests and confirm they fail**

Run: `cargo test -p repoman-core model`
Expected: compile errors for the missing items.

- [ ] **Step 3: Implement `model.rs`**

Spec values: github.com and EMU use `https://api.github.com/`. GHES is `https://{host}/api/v3/`. An override replaces the derived URL for any kind, which also covers EMU data-residency hosts on `*.ghe.com`. A source name matches `^[a-z0-9][a-z0-9-]{0,31}$`. Loopback means host `127.0.0.1`, `::1` or `localhost`.

- [ ] **Step 4: Run the tests and confirm they pass**

Run: `cargo test -p repoman-core model`
Expected: all pass.

- [ ] **Step 5: Lint, check for registry lines, commit**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace \
  && ! grep -rn 'registry' Cargo.toml crates/*/Cargo.toml \
  && git add Cargo.toml Cargo.lock crates/repoman-core && git commit -m "core: add source, repo and PR model types"
```

Later tasks use the same chain: lint, test, a registry grep that must find nothing, then `git add` every path in that task's **Files** list (plus `Cargo.lock` when a manifest changed) and commit. Do not reuse this task's `git add` paths verbatim: later tasks touch `crates/repoman-service`, `crates/repoman-cli`, `crates/repoman`, `AGENTS.md` and `justfile`.

---

### Task 3: Paths

**Files:**
- Modify: `Cargo.toml` (workspace dep `directories = "6"`, dev `tempfile = "3"`)
- Modify: `crates/repoman-core/Cargo.toml` (`directories`; `[dev-dependencies] tempfile`)
- Create: `crates/repoman-core/src/paths.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Produces: `struct Paths { home: PathBuf, db: PathBuf, socket: PathBuf, lock: PathBuf, log: PathBuf }` (`Debug, Clone`)
  - `fn Paths::in_dir(home: &Path) -> Paths` keeps `home` and puts the four files in it: `repoman.db`, `repoman.sock`, `repoman.lock`, `service.log`
  - `fn Paths::from_env() -> Result<Paths, PathsError>`. If `REPOMAN_HOME` is set, the result is `in_dir` of it. Otherwise it is `in_dir(ProjectDirs::from("", "", "repoman").data_dir())` on both platforms. The socket always lives in `home`, so `REPOMAN_HOME=<paths.home>` reproduces the same `Paths` in a child process (Task 13 relies on this). The `0700` home directory protects the socket, so no `XDG_RUNTIME_DIR` special case is needed.
  - `fn Paths::ensure_dirs(&self) -> Result<(), PathsError>` creates `home` (recursively) and then sets its mode to `0700` with `set_permissions`, because `DirBuilder::mode` does not change a directory that already exists. `home` is a dedicated repoman directory, never a shared one.
  - `const MAX_SOCKET_PATH: usize = 103`. `from_env` and `in_dir` callers validate with `fn Paths::check_socket_len(&self) -> Result<(), PathsError>`, which returns `PathsError::SocketPathTooLong { path, len }` (the `sun_path` limit is 104 bytes on macOS, including the NUL).

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn in_dir_places_all_files_under_home() {
    let p = Paths::in_dir(Path::new("/tmp/rm"));
    assert_eq!(p.db, Path::new("/tmp/rm/repoman.db"));
    assert_eq!(p.socket, Path::new("/tmp/rm/repoman.sock"));
    assert_eq!(p.lock, Path::new("/tmp/rm/repoman.lock"));
    assert_eq!(p.log, Path::new("/tmp/rm/service.log"));
}
#[test] fn ensure_dirs_creates_private_directory() {
    let t = tempfile::tempdir().unwrap();
    let p = Paths::in_dir(&t.path().join("nested"));
    p.ensure_dirs().unwrap();
    let mode = std::fs::metadata(&p.home).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}
#[test] fn ensure_dirs_tightens_an_existing_directory() {
    // create the dir with mode 0o755 first → after ensure_dirs, mode & 0o777 == 0o700
}
#[test] fn overlong_socket_path_is_rejected() {
    let p = Paths::in_dir(&PathBuf::from(format!("/tmp/{}", "x".repeat(120))));
    assert!(matches!(p.check_socket_len(), Err(PathsError::SocketPathTooLong { .. })));
}
```

Do not unit-test `from_env` with `set_var`, because it is `unsafe` in edition 2024 and the workspace forbids `unsafe_code`. The Task 15 integration tests cover it by spawning processes with `REPOMAN_HOME`.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core paths`. Expected: does not compile.
- [ ] **Step 3: Implement `paths.rs`** as specified above. Use `std::os::unix::fs::{DirBuilderExt, PermissionsExt}`.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core paths`
- [ ] **Step 5: Lint, check for registry lines, commit:** `git commit -m "core: add data, socket and lock paths"`

---

### Task 4: Store with migrations, sources and repos

**Files:**
- Modify: `Cargo.toml` (`rusqlite = { version = "0.43", features = ["bundled", "chrono", "fallible_uint"] }`. `fallible_uint` gives `u64` a `ToSql` impl, which 0.43 gates behind that feature, so PR `number: u64` binds directly in Task 5.)
- Modify: `crates/repoman-core/Cargo.toml`
- Create: `crates/repoman-core/migrations/0001_init.sql`
- Create: `crates/repoman-core/src/store/mod.rs`, `crates/repoman-core/src/store/migrate.rs`, `crates/repoman-core/src/store/sources.rs`, `crates/repoman-core/src/store/repos.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Consumes: `model::{Source, SourceKind, Repo}` (Task 2)
- Produces:
  - `struct Store` (owns a `rusqlite::Connection`; `Send`, not `Sync`)
  - `fn Store::open(path: &Path) -> Result<Store, StoreError>` sets `journal_mode=WAL`, `foreign_keys=ON` and `busy_timeout=5000`, then migrates
  - `fn Store::open_in_memory() -> Result<Store, StoreError>` applies the same connection setup as `open` (one shared helper), above all `foreign_keys=ON`, which SQLite leaves off per connection. The cascade tests run in memory and depend on it. Set pragmas with `pragma_update` (which tolerates returned rows), never `execute`: `PRAGMA journal_mode=WAL` returns a row, so `execute` fails with `ExecuteReturnedResults`. Do not assert the result is `wal`, since an in-memory database reports `memory`.
  - `fn schema_version(&self) -> Result<u32, StoreError>` reads `PRAGMA user_version`
  - `struct NewSource { name: String, kind: SourceKind, api_url: Url }`
  - `fn insert_source(&self, s: &NewSource, login: &str) -> Result<Source, StoreError>`, `fn sources(&self) -> Result<Vec<Source>, StoreError>` (by name), `fn source(&self, id: i64) -> Result<Option<Source>, StoreError>`, `fn source_by_name(&self, name: &str) -> Result<Option<Source>, StoreError>`, `fn set_source_login(&self, id: i64, login: &str) -> Result<(), StoreError>` (`NotFound` if no row changed), `fn delete_source(&self, id: i64) -> Result<(), StoreError>`
  - `fn insert_repo(&self, source_id: i64, owner: &str, name: &str, default_branch: &str) -> Result<Repo, StoreError>`, `fn repos(&self) -> Result<Vec<Repo>, StoreError>` (by source name, then owner/name), `fn repo(&self, id: i64) -> Result<Option<Repo>, StoreError>`, `fn repo_by_name(&self, source_id: i64, owner: &str, name: &str) -> Result<Option<Repo>, StoreError>`, `fn delete_repo(&self, id: i64) -> Result<(), StoreError>`
  - `fn repo_etag(&self, id: i64) -> Result<Option<String>, StoreError>` and `fn record_poll(&self, id: i64, etag: Option<&str>, at: DateTime<Utc>, error: Option<&str>) -> Result<(), StoreError>`. With `Some(error)` the old etag is kept and `etag` is ignored. With `error: None` the poll succeeded, so the stored etag becomes exactly `etag`: `None` clears it (Task 14 passes `None` for a multi-page list).
  - `enum StoreError { Sqlite(rusqlite::Error), Conflict(String), NotFound(String), Corrupt(String) }`. A UNIQUE violation maps to `Conflict`.

Schema, `0001_init.sql`. Migrations are append-only: `migrate.rs` holds `const MIGRATIONS: &[&str] = &[include_str!("../../migrations/0001_init.sql")]` and applies each index `>= user_version` in one transaction, then sets `user_version`. Later plans add `0002_*.sql` and beyond.

```sql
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
```

`pull_requests.id` is a stable integer key for later review-run, attention and snooze tables to reference.

- [ ] **Step 1: Write the failing tests** (`store/mod.rs` tests module, all on `Store::open_in_memory()`)

```rust
#[test] fn fresh_store_is_at_latest_schema() { assert_eq!(store().schema_version().unwrap(), 1); }
#[test] fn reopening_a_file_store_does_not_rerun_migrations() {
    let t = tempfile::tempdir().unwrap(); let p = t.path().join("r.db");
    Store::open(&p).unwrap().insert_source(&new_source("gh"), "me").unwrap();
    let s = Store::open(&p).unwrap();
    assert_eq!(s.schema_version().unwrap(), 1);
    assert_eq!(s.sources().unwrap().len(), 1);
}
#[test] fn duplicate_source_name_is_conflict() {
    let s = store(); s.insert_source(&new_source("gh"), "me").unwrap();
    assert!(matches!(s.insert_source(&new_source("gh"), "me"), Err(StoreError::Conflict(_))));
}
#[test] fn repo_names_are_unique_case_insensitively_per_source() {
    let s = store(); let src = s.insert_source(&new_source("gh"), "me").unwrap();
    s.insert_repo(src.id, "Acme", "Widgets", "main").unwrap();
    assert!(matches!(s.insert_repo(src.id, "acme", "widgets", "main"), Err(StoreError::Conflict(_))));
    assert!(s.repo_by_name(src.id, "ACME", "widgets").unwrap().is_some());
}
#[test] fn repo_carries_its_source_name() {
    let s = store(); let src = s.insert_source(&new_source("work"), "me").unwrap();
    let r = s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
    assert_eq!((r.source_name.as_str(), r.full_name().as_str()), ("work", "acme/widgets"));
}
#[test] fn deleting_a_source_cascades_to_repos() {
    let s = store(); let src = s.insert_source(&new_source("gh"), "me").unwrap();
    s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
    s.delete_source(src.id).unwrap();
    assert!(s.repos().unwrap().is_empty());
}
#[test] fn poll_error_keeps_previous_etag() {
    let s = store(); let src = s.insert_source(&new_source("gh"), "me").unwrap();
    let r = s.insert_repo(src.id, "acme", "widgets", "main").unwrap();
    s.record_poll(r.id, Some("\"abc\""), Utc::now(), None).unwrap();
    s.record_poll(r.id, None, Utc::now(), Some("boom")).unwrap();
    assert_eq!(s.repo_etag(r.id).unwrap().as_deref(), Some("\"abc\""));
    assert_eq!(s.repo(r.id).unwrap().unwrap().last_error.as_deref(), Some("boom"));
}
#[test] fn successful_poll_clears_error() { /* record_poll(.., Some("boom")) then record_poll(.., None) → last_error None */ }
#[test] fn successful_poll_without_etag_clears_etag() { /* record_poll(Some("\"abc\""), None) then record_poll(None, None) → repo_etag None */ }
#[test] fn set_source_login_updates_login() {
    // insert_source(.., "me"); set_source_login(id, "octo") → source(id).login == Some("octo"); set_source_login(999, "x") → Err(NotFound)
}
#[test] fn no_column_can_hold_a_token() {
    // guard: the schema has no column whose name contains "token"
    let s = store();
    let n: i64 = s.conn().query_row(
        "SELECT count(*) FROM pragma_table_list t JOIN pragma_table_info(t.name) c WHERE c.name LIKE '%token%'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}
```

`store()` and `new_source(name)` are test-local helpers. `conn()` is a `#[cfg(test)]` accessor.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core store`
- [ ] **Step 3: Implement the migrator, then `sources.rs` and `repos.rs`.** Timestamps are stored as `TEXT` through rusqlite's chrono support, which writes `DateTime<Utc>` as `YYYY-MM-DD HH:MM:SS.f+00:00` and reads that or RFC 3339 back. Always bind `DateTime<Utc>` values rather than formatting strings by hand, so every row uses one format. `Store` methods take `&self`, so multi-statement writes use `Connection::unchecked_transaction()`. The migrator runs inside `open`, which owns the connection and can use `transaction()`. `repos` queries join `sources` to fill `source_name`.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core store`
- [ ] **Step 5: Lint, check for registry lines, commit:** `git commit -m "core: add SQLite store with migrations, sources and repos"`

---

### Task 5: Store for pull requests and repo summaries

**Files:**
- Create: `crates/repoman-core/src/store/pulls.rs`
- Modify: `crates/repoman-core/src/store/mod.rs`

**Interfaces:**
- Consumes: `model::{PullRequest, PrState, DraftFilter, RepoSummary, PrChange, PrChangeKind}`. The GitHub `Pull` type does not exist yet (Task 8), so the input is defined here as `store::PullInput`, with the same fields as `PullRequest` minus `repo_id`, `state`, `closed_at` and `merged_at`. Task 8 adds `impl From<&github::Pull> for PullInput`.
- Produces:
  - `struct PullInput { number: u64, title: String, author: String, draft: bool, head_sha: String, head_ref: String, base_ref: String, body: Option<String>, html_url: String, created_at: DateTime<Utc>, updated_at: DateTime<Utc> }`
  - `struct ApplyOutcome { changes: Vec<PrChange>, vanished: Vec<u64> }`
  - `fn apply_open_pulls(&self, repo_id: i64, pulls: &[PullInput], now: DateTime<Utc>) -> Result<ApplyOutcome, StoreError>` runs in one `unchecked_transaction()`. It upserts each PR as `open` and computes changes against the stored row: a new number gives `Opened`, a different head gives `HeadMoved`, a different draft flag gives `DraftChanged`, and a newer `updated_at` with neither of those gives `Updated`. A PR that was closed or merged and comes back open counts as `Opened`. `vanished` holds the numbers stored as `open` that are absent from `pulls`, ascending.
  - `enum ClosedAs { Merged(DateTime<Utc>), Closed(DateTime<Utc>) }` and `fn mark_pr_closed(&self, repo_id: i64, number: u64, how: ClosedAs) -> Result<PrChange, StoreError>`
  - `fn pull_requests(&self, repo_id: i64, filter: DraftFilter) -> Result<Vec<PullRequest>, StoreError>` returns open PRs only, `updated_at` descending
  - `fn pull_request(&self, repo_id: i64, number: u64) -> Result<Option<PullRequest>, StoreError>` returns any state
  - `fn repo_summaries(&self) -> Result<Vec<RepoSummary>, StoreError>` uses the same order as `repos()` and counts open PRs only

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn first_apply_reports_every_pr_opened() {
    let (s, r) = store_with_repo();
    let out = s.apply_open_pulls(r, &[pull(1, false, "a1"), pull(2, true, "b1")], now()).unwrap();
    assert_eq!(kinds(&out), vec![(1, PrChangeKind::Opened), (2, PrChangeKind::Opened)]);
    assert!(out.vanished.is_empty());
}
#[test] fn reapplying_identical_data_reports_nothing() {
    let (s, r) = store_with_repo(); let ps = [pull(1, false, "a1")];
    s.apply_open_pulls(r, &ps, now()).unwrap();
    assert!(s.apply_open_pulls(r, &ps, now()).unwrap().changes.is_empty());
}
#[test] fn head_and_draft_changes_are_detected() {
    let (s, r) = store_with_repo();
    s.apply_open_pulls(r, &[pull(1, true, "a1")], now()).unwrap();
    let out = s.apply_open_pulls(r, &[pull(1, false, "a2")], now()).unwrap();
    assert!(kinds(&out).contains(&(1, PrChangeKind::HeadMoved { from: "a1".into(), to: "a2".into() })));
    assert!(kinds(&out).contains(&(1, PrChangeKind::DraftChanged { draft: false })));
}
#[test] fn missing_open_prs_are_vanished_not_deleted() {
    let (s, r) = store_with_repo();
    s.apply_open_pulls(r, &[pull(1, false, "a"), pull(2, false, "b")], now()).unwrap();
    assert_eq!(s.apply_open_pulls(r, &[pull(2, false, "b")], now()).unwrap().vanished, vec![1]);
    assert!(s.pull_request(r, 1).unwrap().is_some());
}
#[test] fn merged_prs_leave_open_lists_but_stay_readable() {
    let (s, r) = store_with_repo();
    s.apply_open_pulls(r, &[pull(1, false, "a")], now()).unwrap();
    let c = s.mark_pr_closed(r, 1, ClosedAs::Merged(now())).unwrap();
    assert_eq!(c.kind, PrChangeKind::Merged);
    assert!(s.pull_requests(r, DraftFilter::Both).unwrap().is_empty());
    assert_eq!(s.pull_request(r, 1).unwrap().unwrap().state, PrState::Merged);
}
#[test] fn list_respects_draft_filter() {
    let (s, r) = store_with_repo();
    s.apply_open_pulls(r, &[pull(1, false, "a"), pull(2, true, "b"), pull(3, false, "c")], now()).unwrap();
    let nums = |f| s.pull_requests(r, f).unwrap().iter().map(|p| p.number).collect::<BTreeSet<_>>();
    assert_eq!(nums(DraftFilter::Ready), BTreeSet::from([1, 3]));
    assert_eq!(nums(DraftFilter::Draft), BTreeSet::from([2]));
    assert_eq!(nums(DraftFilter::Both).len(), 3);
}
#[test] fn summaries_count_open_ready_and_draft() {
    let (s, r) = store_with_repo();
    s.apply_open_pulls(r, &[pull(1, false, "a"), pull(2, true, "b"), pull(3, false, "c")], now()).unwrap();
    s.mark_pr_closed(r, 3, ClosedAs::Closed(now())).unwrap();
    let sum = &s.repo_summaries().unwrap()[0];
    assert_eq!((sum.open_ready, sum.open_draft), (1, 1));
}
#[test] fn repos_with_no_prs_still_summarised() { /* one repo, no pulls → one summary, counts 0/0 */ }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core store::pulls`
- [ ] **Step 3: Implement `pulls.rs`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core store`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: store pull requests, change detection and repo summaries"`

---

### Task 6: Token store

**Files:**
- Modify: `Cargo.toml` (`keyring = "4"`, default features, which enable `v1`: macOS Keychain and Linux Secret Service over zbus)
- Modify: `crates/repoman-core/Cargo.toml`
- Create: `crates/repoman-core/src/secrets.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Produces:
  - `struct Token(String)` with `fn new(s: impl Into<String>) -> Token`, `fn expose(&self) -> &str`, a `Debug` that prints `Token(***)`, `Serialize`/`Deserialize` as a plain string, and `Clone, PartialEq`. The protocol (Task 10) carries tokens as this type.
  - `trait TokenStore: Send + Sync { fn set(&self, source: &str, token: &Token) -> Result<(), SecretsError>; fn get(&self, source: &str) -> Result<Option<Token>, SecretsError>; fn delete(&self, source: &str) -> Result<(), SecretsError>; }`. `delete` on a missing entry is `Ok`.
  - `struct KeyringTokenStore { service: String }` with `fn new() -> Self` (service `"repoman"`, account = source name) and an `impl Default` that calls `new`, since clippy's `new_without_default` fails a public no-arg `new` under `-D warnings`. Use the keyring v1 API (`keyring::Entry::new(service, account)`, `set_password`, `get_password`, `delete_credential`, and `keyring::Error::NoEntry` → `None`/`Ok`), and confirm the exact names on docs.rs for 4.2.
  - `struct MemoryTokenStore` (a `Mutex<HashMap>`), `Default`, public so tests in other crates can use it
  - `enum SecretsError { Unavailable(String), Backend(String) }`. On Linux, a missing Secret Service maps to `Unavailable("no Secret Service available; install and unlock gnome-keyring or KeePassXC")`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn token_debug_is_redacted() { assert_eq!(format!("{:?}", Token::new("ghp_secret")), "Token(***)"); }
#[test] fn memory_store_round_trips_and_deletes() {
    let s = MemoryTokenStore::default();
    s.set("gh", &Token::new("t1")).unwrap();
    assert_eq!(s.get("gh").unwrap().unwrap().expose(), "t1");
    s.delete("gh").unwrap(); s.delete("gh").unwrap();
    assert!(s.get("gh").unwrap().is_none());
}
#[test] #[ignore = "touches the real OS keychain; run with --ignored"]
fn keyring_store_round_trips() {
    let s = KeyringTokenStore::with_service("repoman-test");
    s.set("probe", &Token::new("t")).unwrap();
    assert_eq!(s.get("probe").unwrap().unwrap().expose(), "t");
    s.delete("probe").unwrap();
    assert!(s.get("probe").unwrap().is_none());
}
```

Also expose `KeyringTokenStore::with_service(&str)` so the ignored test never touches the real `repoman` entries.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core secrets`
- [ ] **Step 3: Implement `secrets.rs`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core secrets`, then run `cargo test -p repoman-core secrets -- --ignored` once by hand on macOS. Expected: pass. The keychain may show an allow prompt.
- [ ] **Step 5: Lint, check for registry lines, commit:** `git commit -m "core: add keychain-backed token store"`

---

### Task 7: GitHub client requests, errors and rate limits

**Files:**
- Modify: `Cargo.toml` (`reqwest = { version = "0.13", features = ["json"] }`, `tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "io-util", "sync", "time", "signal"] }`, `wiremock = "0.6"`). `signal` is for Task 15's Ctrl-C and SIGTERM handling. The daemon is spawned with `std::process::Command`, so tokio's `process` feature is not needed. `repoman-mcp` keeps its own tokio line; do not change that crate.
- Modify: `crates/repoman-core/Cargo.toml`: `reqwest`, `tokio`, optional `wiremock` and `tempfile`, `[features] test-support = ["dep:wiremock", "dep:tempfile"]`, and `[dev-dependencies] wiremock, tempfile, tokio`
- Create: `crates/repoman-core/src/github/mod.rs`, `crates/repoman-core/src/github/error.rs`
- Create: `crates/repoman-core/src/testing/mod.rs` (`#[cfg(any(test, feature = "test-support"))] pub mod testing;` in lib.rs)

**Interfaces:**
- Consumes: `secrets::Token`, `model::{api_url_for, SourceKind}` (tests)
- Produces:
  - `struct GitHub` (`Clone`, with a hand-written `Debug` that omits the token) and `fn GitHub::new(api_url: Url, token: Token) -> Result<GitHub, GitHubError>`. Every request sends `Authorization: Bearer <token>`, `Accept: application/vnd.github+json`, `X-GitHub-Api-Version: 2022-11-28` and `User-Agent: repoman/<CARGO_PKG_VERSION>`, with a 30 s timeout. All paths are relative (`"user"`, `"repos/{o}/{r}"`) and joined onto `api_url`.
  - `async fn current_user(&self) -> Result<String, GitHubError>`, which is the `login` from `GET user`
  - `struct RepoInfo { owner: String, name: String, default_branch: String }` (canonical casing from the response) and `async fn get_repo(&self, owner: &str, name: &str) -> Result<RepoInfo, GitHubError>`
  - `struct RateLimit { remaining: u32, limit: u32, reset_at: DateTime<Utc> }` and `fn rate_limit(&self) -> Option<RateLimit>`. The last values seen in `x-ratelimit-*` headers are kept in an `Arc<Mutex<_>>` shared across clones.
  - `enum GitHubError { Unauthorized, NotFound, RateLimited { reset_at: DateTime<Utc> }, DiffTooLarge, Http { status: u16, message: String }, Transport(String), Decode(String) }`. 401 maps to `Unauthorized`. 404 maps to `NotFound`. A 403 or 429 with `x-ratelimit-remaining: 0` or a `retry-after` header maps to `RateLimited`. `reset_at` is `now + retry-after seconds` when `retry-after` is present (secondary limits), otherwise the `x-ratelimit-reset` epoch. Anything else becomes `Http`, with `message` taken from the JSON `message` field.
  - `testing` module fixture builders: `fn user_json(login: &str) -> serde_json::Value`, `fn repo_json(owner: &str, name: &str) -> Value`, and `fn pull_json(number: u64, title: &str, draft: bool, head_sha: &str) -> Value`. The pull JSON has the GitHub PR shape (`number, title, user.login, state:"open", draft, head{sha,ref}, base{ref}, body, html_url, created_at, updated_at, closed_at:null, merged_at:null`).

- [ ] **Step 1: Write the failing tests** (`#[tokio::test]` against `wiremock::MockServer`)

```rust
#[tokio::test] async fn current_user_sends_auth_and_version_headers() {
    let gh = MockServer::start().await;
    Mock::given(method("GET")).and(path("/user"))
        .and(header("authorization", "Bearer t0k")).and(header("x-github-api-version", "2022-11-28"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo"))).expect(1).mount(&gh).await;
    assert_eq!(client(&gh.uri(), "t0k").current_user().await.unwrap(), "octo");
}
#[tokio::test] async fn ghes_requests_stay_under_api_v3() {
    let gh = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/v3/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo"))).expect(1).mount(&gh).await;
    let url = api_url_for(SourceKind::Ghes, None, Some(&format!("{}/api/v3", gh.uri()))).unwrap();
    assert_eq!(GitHub::new(url, Token::new("t")).unwrap().current_user().await.unwrap(), "octo");
}
#[tokio::test] async fn status_codes_map_to_errors() {
    // 401 → Unauthorized; 404 → NotFound; 403 + x-ratelimit-remaining:0 + x-ratelimit-reset:<epoch> → RateLimited{reset_at == epoch};
    // 429 + retry-after: 60 → RateLimited{reset_at within 60±5 s of now};
    // 500 {"message":"boom"} → Http{status:500, message:"boom"}
}
#[tokio::test] async fn rate_limit_headers_are_recorded() {
    // 200 with x-ratelimit-remaining: 4321, x-ratelimit-limit: 5000, x-ratelimit-reset: 1765000000
    // → rate_limit() == Some(RateLimit{remaining:4321, limit:5000, reset_at: 2025-12-06T05:46:40Z})
}
#[tokio::test] async fn get_repo_returns_canonical_names() {
    // request repos/ACME/widgets, respond repo_json("acme","Widgets") with default_branch "trunk" → RepoInfo{acme, Widgets, trunk}
}
#[test] fn debug_never_prints_token() {
    let gh = GitHub::new("https://api.github.com/".parse().unwrap(), Token::new("ghp_supersecret")).unwrap();
    assert!(!format!("{gh:?}").contains("ghp_supersecret"));
}
```

`client(uri, token)` is a local helper. It calls `api_url_for(SourceKind::GitHub, None, Some(uri))`.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core github`
- [ ] **Step 3: Implement the client, the error mapping and the `testing` fixtures**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core github`
- [ ] **Step 5: Lint, check for registry lines, commit:** `git commit -m "core: add GitHub REST client with per-source base URL and token"`

---

### Task 8: GitHub open-PR listing, PR detail and diff

**Files:**
- Create: `crates/repoman-core/src/github/pulls.rs`
- Modify: `crates/repoman-core/src/github/mod.rs`

**Interfaces:**
- Consumes: `GitHub` (Task 7), `store::PullInput` (Task 5)
- Produces:
  - `struct Pull { number: u64, title: String, author: String, state: String, draft: bool, head_sha: String, head_ref: String, base_ref: String, body: Option<String>, html_url: String, created_at: DateTime<Utc>, updated_at: DateTime<Utc>, closed_at: Option<DateTime<Utc>>, merged_at: Option<DateTime<Utc>> }`, deserialized from GitHub JSON through a private wire struct, and `impl From<&Pull> for PullInput`
  - `enum Conditional<T> { NotModified, Modified { value: T, etag: Option<String> } }`
  - `async fn list_open_pulls(&self, owner: &str, name: &str, etag: Option<&str>) -> Result<Conditional<Vec<Pull>>, GitHubError>` uses `GET repos/{o}/{r}/pulls?state=open&per_page=100` and sends `If-None-Match` on page 1 only. A 304 on page 1 returns `NotModified`. Otherwise it follows `Link: <...>; rel="next"` until there is none. A `next` URL that was already requested, or a 101st page, is `GitHubError::Decode` (a loop guard; 100 pages is 10,000 open PRs, above the largest real repos). The returned `etag` is page 1's `ETag` only when there was exactly one page. With more pages it is `None`, because page 1's ETag cannot see changes on later pages (Review Focus #2).
  - Query strings go in the relative path passed to `join` (`"repos/{o}/{r}/pulls?state=open&per_page=100"`). Do not reach for `RequestBuilder::query()`: reqwest 0.13 gates it behind the non-default `query` feature, which this plan does not enable.
  - `async fn get_pull(&self, owner: &str, name: &str, number: u64) -> Result<Pull, GitHubError>`
  - `async fn get_pull_diff(&self, owner: &str, name: &str, number: u64) -> Result<String, GitHubError>` uses the same URL as `get_pull` with `Accept: application/vnd.github.diff`. A 406 maps to `GitHubError::DiffTooLarge`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn list_open_pulls_follows_link_pagination() {
    // page 1: 100 pull_json items, ETag "\"p1\"", Link: <{uri}/repos/acme/w/pulls?state=open&per_page=100&page=2>; rel="next"
    // page 2: 50 items, no Link
    // wiremock's path() ignores the query string, so page 1's mock adds query_param_is_missing("page")
    // and page 2's adds query_param("page", "2"); otherwise page 1 also answers page 2 and the Link loops
    let Conditional::Modified { value, etag } = gh.list_open_pulls("acme", "w", None).await.unwrap() else { panic!() };
    assert_eq!(value.len(), 150);
    assert_eq!(etag, None);   // multi-page lists are never conditional
}
#[tokio::test] async fn single_page_list_keeps_etag() { /* 3 items, ETag "\"p1\"", no Link → Modified{etag: Some("\"p1\"")} */ }
#[tokio::test] async fn repeated_next_link_is_refused() { /* page 1's Link points back at page 1 → Err(GitHubError::Decode(_)), not a hang */ }
#[tokio::test] async fn next_link_on_another_origin_is_refused() {
    // page 1 Link points at a second MockServer (different port, so a different origin) whose catch-all mock has .expect(0)
    // → Err(GitHubError::Decode(_)); the second server received nothing
}
#[tokio::test] async fn matching_etag_returns_not_modified() {
    // mock: header("if-none-match", "\"p1\"") → 304
    assert!(matches!(gh.list_open_pulls("acme", "w", Some("\"p1\"")).await.unwrap(), Conditional::NotModified));
}
#[tokio::test] async fn pull_fields_map_from_github_json() {
    // pull_json(7, "Fix it", true, "abc123") → Pull{number:7, title:"Fix it", author:"octo", draft:true, head_sha:"abc123", ..}
}
#[tokio::test] async fn get_pull_reports_merged_at() { /* merged_at "2026-12-01T00:00:00Z", state "closed" → merged_at Some */ }
#[tokio::test] async fn diff_uses_diff_media_type() {
    // mock requires header("accept", "application/vnd.github.diff"), body "diff --git a/x b/x\n..." → same string back
}
#[tokio::test] async fn diff_too_large_maps_406() {
    // 406 {"message":"Sorry, the diff exceeded the maximum number of lines (20000)"} → Err(GitHubError::DiffTooLarge)
}
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core github::pulls`
- [ ] **Step 3: Implement `pulls.rs`.** Parse `Link` by splitting on `,`, then finding the `rel="next"` part and taking the URL between `<` and `>`. Request that absolute URL as-is, but only if its origin (scheme, host, port) equals `api_url`'s. Otherwise return `GitHubError::Decode("pagination link left <api_url>")` before sending the bearer token anywhere else.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core github`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: list open PRs with ETag and pagination, fetch PR and diff"`

---

### Task 9: Unified diff parser

**Files:**
- Create: `crates/repoman-core/src/diff.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Produces (all `Debug, Clone, PartialEq`):
  - `fn parse(raw: &str) -> Diff`. This never fails. Lines it cannot place are kept as `DiffLine { kind: Meta, .. }` in the current file, or dropped before the first file.
  - `struct Diff { files: Vec<FileDiff> }`
  - `struct FileDiff { old_path: Option<String>, new_path: Option<String>, status: FileStatus, hunks: Vec<Hunk> }` with `fn display_path(&self) -> &str` (new path, else old), `fn additions(&self) -> usize`, `fn deletions(&self) -> usize` and `fn line_count(&self) -> usize`
  - `enum FileStatus { Added, Deleted, Modified, Renamed, Binary }`
  - `struct Hunk { header: String, lines: Vec<DiffLine> }`
  - `struct DiffLine { kind: LineKind, old_line: Option<u32>, new_line: Option<u32>, text: String }` where `text` has the `+`, `-` or space prefix removed
  - `enum LineKind { Context, Added, Removed, NoNewline, Meta }`

- [ ] **Step 1: Write the failing tests** (inline string fixtures)

```rust
#[test] fn modified_file_numbers_lines_from_hunk_header() {
    let d = parse("diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,3 @@ fn x()\n ctx\n-old\n+new\n ctx2\n");
    let f = &d.files[0];
    assert_eq!((f.status.clone(), f.display_path()), (FileStatus::Modified, "src/a.rs"));
    let l = &f.hunks[0].lines;
    assert_eq!((l[0].old_line, l[0].new_line), (Some(10), Some(10)));
    assert_eq!((l[1].kind.clone(), l[1].old_line, l[1].new_line), (LineKind::Removed, Some(11), None));
    assert_eq!((l[2].kind.clone(), l[2].old_line, l[2].new_line, l[2].text.as_str()), (LineKind::Added, None, Some(11), "new"));
    assert_eq!((f.additions(), f.deletions()), (1, 1));
}
#[test] fn new_deleted_renamed_and_binary_files() {
    // "new file mode" + "--- /dev/null" → Added with old_path None
    // "deleted file mode" + "+++ /dev/null" → Deleted with new_path None
    // "rename from a\nrename to b" with no hunks → Renamed, old a, new b
    // "Binary files a/img.png and b/img.png differ" → Binary, no hunks
}
#[test] fn no_newline_marker_is_its_own_kind() { /* "\\ No newline at end of file" → LineKind::NoNewline */ }
#[test] fn multiple_files_and_hunks() { /* two files, second with two hunks → files.len()==2, files[1].hunks.len()==2 */ }
#[test] fn empty_and_garbage_input_do_not_panic() { assert!(parse("").files.is_empty()); let _ = parse("@@ nonsense\n+x\n"); }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core diff`
- [ ] **Step 3: Implement `diff.rs`.** Use a line-by-line state machine. Paths come from `diff --git a/X b/Y` and are refined by `---`/`+++`/`rename from`/`rename to`. Parse the hunk header as `@@ -a[,b] +c[,d] @@`.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core diff`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: parse unified diffs into files, hunks and numbered lines"`

---

### Task 10: Socket protocol and framing

**Files:**
- Create: `crates/repoman-core/src/protocol.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Consumes: model types, `secrets::Token`
- Produces:
  - `const PROTOCOL_VERSION: u32 = 1;` and `const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;`
  - Framing is one JSON value per `\n`-terminated line. Each connection starts with `Request::Hello`. After that the client sends requests and the server answers each with one `ServerFrame::Response`, in order. After `Request::Subscribe` is answered with `Ok(Unit)`, the server sends only `ServerFrame::Event` until either side closes.
  - `enum Request` (`#[serde(tag = "op", rename_all = "snake_case")]`, `Debug, Clone, PartialEq`): `Hello { version: u32 }`, `Ping`, `AddSource { name: String, kind: SourceKind, host: Option<String>, api_url: Option<String>, token: Token }`, `SetToken { name: String, token: Token }`, `ListSources`, `RemoveSource { name: String }`, `AddRepo { source: String, full_name: String }`, `RemoveRepo { repo_id: i64 }`, `ListRepos`, `ListPrs { repo_id: i64, filter: DraftFilter }`, `GetPr { repo_id: i64, number: u64 }`, `GetDiff { repo_id: i64, number: u64 }`, `Refresh { repo_id: Option<i64> }`, `Subscribe`, `Shutdown`
  - `enum ResponseBody` (`#[serde(tag = "kind", content = "data", rename_all = "snake_case")]`): `Unit`, `Pong { version: String }`, `Source(Source)`, `Sources(Vec<Source>)`, `Repo(Repo)`, `Repos(Vec<RepoSummary>)`, `Prs(Vec<PullRequest>)`, `Pr(PullRequest)`, `Diff(String)`
  - `struct ApiError { kind: ErrorKind, message: String }` (`std::error::Error`, with `Display` = `message`) and `enum ErrorKind { NotFound, Invalid, Conflict, Auth, GitHub, RateLimited, DiffTooLarge, VersionMismatch, Unavailable, Internal }`
  - `enum ServerFrame` (`#[serde(tag = "type", rename_all = "snake_case")]`): `Response { result: Result<ResponseBody, ApiError> }`, `Event { event: Event }`
  - `enum Event` (`#[serde(tag = "event", rename_all = "snake_case")]`): `SourcesChanged`, `RepoChanged { repo_id: i64 }`, `RepoRemoved { repo_id: i64 }`, `PrChanged { change: PrChange }`, `PollFailed { repo_id: i64, message: String }`, `Resync`
  - `async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, value: &T) -> Result<(), FrameError>`, which writes the line and flushes
  - `async fn read_frame<R: AsyncBufRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<Option<T>, FrameError>`, which returns `None` on clean EOF. It reads with a bounded `take(MAX_FRAME_BYTES + 1)` and returns `FrameError::TooLarge` beyond the limit.
  - `enum FrameError { Io(std::io::Error), TooLarge, Json(serde_json::Error) }` (thiserror, so `ClientError::Frame` in Task 13 can wrap and display it)
  - `Request`, `ResponseBody`, `ApiError`, `ErrorKind`, `ServerFrame` and `Event` all derive `Debug, Clone, PartialEq, Serialize, Deserialize`. iced messages in Tasks 18-21 carry `Event` and need `Clone + Debug`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn frames_round_trip_over_a_duplex_pipe() {
    let (a, b) = tokio::io::duplex(1 << 16);
    let (mut w, mut r) = (a, BufReader::new(b));
    let req = Request::ListPrs { repo_id: 3, filter: DraftFilter::Both };
    write_frame(&mut w, &req).await.unwrap();
    assert_eq!(read_frame::<_, Request>(&mut r).await.unwrap(), Some(req));
}
#[tokio::test] async fn eof_reads_as_none() { /* drop writer → Ok(None) */ }
#[tokio::test] async fn oversized_frame_is_rejected() {
    // a spawned task writes MAX_FRAME_BYTES+10 bytes without a newline while the test awaits read_frame
    // → Err(FrameError::TooLarge). Do not write first and read after: the duplex buffer is 64 KiB, so that hangs.
    // Do not join the writer; it fails with a broken pipe once the reader drops.
}
#[test] fn request_wire_shape_is_stable() {
    assert_eq!(serde_json::to_value(Request::Refresh { repo_id: None }).unwrap(), json!({"op":"refresh","repo_id":null}));
}
#[test] fn request_debug_hides_token() {
    let r = Request::SetToken { name: "gh".into(), token: Token::new("ghp_abc") };
    assert!(!format!("{r:?}").contains("ghp_abc"));
}
#[test] fn event_frame_wire_shape() {
    assert_eq!(serde_json::to_value(ServerFrame::Event { event: Event::RepoChanged { repo_id: 1 } }).unwrap(),
               json!({"type":"event","event":{"event":"repo_changed","repo_id":1}}));
}
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core protocol`
- [ ] **Step 3: Implement `protocol.rs`.** If serde's internal tagging clashes with a newtype variant that wraps a tagged struct, adjust the attribute, not the wire-shape test.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core protocol`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: define socket protocol and line-delimited JSON framing"`

---

### Task 11: Service request handling

**Files:**
- Create: `crates/repoman-core/src/service.rs`
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Consumes: `Store` (Tasks 4-5), `TokenStore`/`Token` (Task 6), `GitHub`/`Conditional`/`Pull` (Tasks 7-8), protocol types (Task 10), `model::{api_url_for, validate_source_name, parse_full_name}`
- Produces:
  - `#[derive(Debug, Clone, PartialEq)] enum PollCommand { Now(i64), Added(i64), Removed(i64), All }`
  - `struct Service`, holding `std::sync::Mutex<Store>`, `Arc<dyn TokenStore>`, `broadcast::Sender<Event>` (capacity 256), `Mutex<HashMap<i64, GitHub>>` (one cached client per source, so rate-limit state stays per source), `mpsc::UnboundedSender<PollCommand>`, `watch::Sender<bool>` for shutdown, and a `tokio::sync::Mutex<()>` that `AddSource`, `SetToken` and `RemoveSource` hold for their whole run, so two concurrent adds of one name cannot overwrite or delete each other's keychain entry
  - `fn Service::new(store: Store, tokens: Arc<dyn TokenStore>) -> (Arc<Service>, mpsc::UnboundedReceiver<PollCommand>)`
  - `async fn handle(&self, req: Request) -> Result<ResponseBody, ApiError>` handles everything except `Hello` and `Subscribe`, which belong to the server (Task 12) and answer `Invalid` here
  - `fn subscribe(&self) -> broadcast::Receiver<Event>`, `fn emit(&self, e: Event)`, `fn shutdown_signal(&self) -> watch::Receiver<bool>`. A fresh receiver treats the current value as already seen, so `changed()` on one made after the flip never fires. Every loop that watches for shutdown (Tasks 12 and 14) takes one receiver before the loop and selects on `stopped(&mut rx)`, which also returns at once if shutdown is already `true`.
  - `pub async fn stopped(rx: &mut watch::Receiver<bool>)`, which is `let _ = rx.wait_for(|s| *s).await;`. Never put a raw `rx.wait_for(..)` in a `select!`: its output holds a `watch::Ref` (a std `RwLockReadGuard`, `!Send`), `select!` keeps that alive across the other arms' awaits, and the spawned connection and poller futures then fail with "future cannot be sent between threads safely". The wrapper drops the `Ref` before returning.
  - `fn store(&self) -> std::sync::MutexGuard<'_, Store>`, for the poller. Never hold it across `.await`; clippy's `await_holding_lock` enforces this.
  - `async fn github_for(&self, source_id: i64) -> Result<GitHub, ApiError>`, which reads the cache, or else reads the token from the `TokenStore` and the URL from the store. A missing token is `Auth` with the set-token message below.
  - Every `TokenStore` call (`set`, `get`, `delete`) runs in `tokio::task::spawn_blocking` on a clone of the `Arc`. Keychain calls block, and macOS can hold one open on an allow prompt.
  - `impl From<StoreError> for ApiError` and `impl From<ModelError> for ApiError`
  - `pub fn api_error(e: GitHubError, source: &str) -> ApiError`. A `From` impl cannot name the source, so this is a function, used by `Service` and by the poller (Task 14). `Unauthorized` becomes `Auth` with "token rejected for source <source>; run repoman-cli source set-token <source>". `RateLimited { reset_at }` becomes `RateLimited` with the reset time in the message. `DiffTooLarge` becomes `DiffTooLarge`. Everything else becomes `GitHub` with the error's `Display`.

Behavior per request:
- `Ping` returns `Pong { version: env!("CARGO_PKG_VERSION") }`.
- `AddSource`: validate the name, return `Conflict` if the name exists, build the URL with `api_url_for`, call `current_user`, `tokens.set`, then `insert_source(login)`. If `current_user` fails, nothing is stored and the error goes through `api_error`: only `Unauthorized` becomes `Auth`, so a DNS or TLS failure reads as `GitHub`, not as a bad token. If the insert fails, call `tokens.delete` (the source lock makes this safe). Emit `SourcesChanged` and return `Source`.
- `SetToken`: `NotFound` if the source is missing. Verify with `current_user`, then `tokens.set`, `set_source_login`, drop the cached client, send `PollCommand::All` and emit `SourcesChanged` (the login changed).
- `RemoveSource`: `NotFound` if missing. Collect the source's repo ids from `repos()`, delete the row (repos and PRs cascade), `tokens.delete`, drop the cached client, send `PollCommand::Removed(id)` for each removed repo, then emit `SourcesChanged` plus `RepoRemoved` for each.
- `AddRepo`: `parse_full_name`, look up the source by name (`NotFound` if missing), return `Conflict` if the repo exists, `get_repo` (`NotFound` reads "repository <full_name> not found on <source>, or the token cannot see it"), insert using the canonical casing, `PollCommand::Added`, emit `RepoChanged`.
- `RemoveRepo` returns `NotFound` if the id is missing. Otherwise it deletes the repo, sends `PollCommand::Removed` and emits `RepoRemoved`.
- `ListRepos` returns `repo_summaries`. `ListPrs` returns `NotFound` if the repo is missing. `GetPr` reads from the store.
- `GetDiff` looks up the repo and PR in the store, then calls `get_pull_diff` live. `DiffTooLarge` maps to `ErrorKind::DiffTooLarge` with the message "diff too large for GitHub to return; open <html_url>".
- `Refresh` sends `Now(id)`, or `All` when no id is given. Ignore `send` errors on the poll channel, because tests run without a poller.
- `Shutdown` sets the watch with `send_replace(true)` and returns `Unit`. Not `send`: with no live receiver it returns `Err` without storing the value, so a signal that lands before `serve` takes its receiver would be lost.
- All GitHub errors go through `api_error(e, &source.name)`, except the `AddRepo` `NotFound` and `GetDiff` `DiffTooLarge` messages above.

- [ ] **Step 1: Write the failing tests** (`#[tokio::test]`, `Store::open_in_memory`, `MemoryTokenStore`, wiremock)

```rust
#[tokio::test] async fn add_source_verifies_token_and_stores_it_outside_sqlite() {
    let (gh, svc, tokens, _rx) = setup().await; mock_user(&gh, "octo").await;
    let r = svc.handle(add_source("gh", &gh.uri(), "t1")).await.unwrap();
    let ResponseBody::Source(s) = r else { panic!() };
    assert_eq!(s.login.as_deref(), Some("octo"));
    assert_eq!(tokens.get("gh").unwrap().unwrap().expose(), "t1");
}
#[tokio::test] async fn rejected_token_stores_nothing() {
    // GET /user → 401 ⇒ Err(kind Auth); ListSources is empty; tokens.get("gh") is None
}
#[tokio::test] async fn duplicate_source_is_conflict_without_calling_github() { /* mock /user expect(1); second add → Conflict */ }
#[tokio::test] async fn add_repo_uses_canonical_name_and_requests_a_poll() {
    // mock repos/ACME/widgets → repo_json("acme","Widgets"); AddRepo{source:"gh", full_name:"ACME/widgets"}
    // → Repo.full_name()=="acme/Widgets"; rx.try_recv()==Ok(PollCommand::Added(repo.id))
}
#[tokio::test] async fn add_repo_unknown_source_is_not_found() {
    // AddRepo{source:"nope", full_name:"a/b"} → Err kind NotFound; a catch-all GitHub mock with .expect(0) got no request
}
#[tokio::test] async fn unreachable_github_on_add_source_is_not_auth() {
    // closed port: std::net::TcpListener::bind("127.0.0.1:0"), take local_addr().port(), drop the listener,
    // api_url "http://127.0.0.1:{port}" → Err kind GitHub, not Auth; nothing stored.
    // Not a dropped MockServer: MockServer::start() is pooled, so dropping it leaves the server listening
    // for the next test to reuse. Never use it for closed-port tests.
}
#[tokio::test] async fn set_token_updates_login_and_requests_full_poll() {
    // add source as "octo"; let mut ev = svc.subscribe(); gh.reset().await, then mock_user(&gh, "octo2")
    // (a second /user mock at the same priority would lose to the first-mounted one); SetToken{gh, t2} → ListSources login "octo2";
    // tokens.get("gh") == "t2"; rx.try_recv() == Ok(PollCommand::All); ev.try_recv() == Ok(SourcesChanged)
}
#[tokio::test] async fn subscribers_see_events_for_mutations() {
    // let mut ev = svc.subscribe(); add source → ev.try_recv()==Ok(SourcesChanged); add repo → Ok(RepoChanged{repo_id})
}
#[tokio::test] async fn remove_source_deletes_token_and_cascades() {
    // add source gh and repo acme/widgets; let mut ev = svc.subscribe(); RemoveSource{gh} → Ok(Unit);
    // tokens.get("gh") is None; ListRepos is empty; ev.try_recv() yields SourcesChanged and RepoRemoved{repo.id};
    // rx: drain the earlier Added(repo.id), then the next command is PollCommand::Removed(repo.id)
}
#[tokio::test] async fn get_diff_too_large_names_web_url() {
    // seed repo and PR in store via apply_open_pulls; diff → 406 ⇒ Err{kind: DiffTooLarge, message contains html_url}
}
#[tokio::test] async fn shutdown_flips_signal() { let mut s = svc.shutdown_signal(); svc.handle(Request::Shutdown).await.unwrap(); assert!(*s.borrow_and_update()); }
```

`handle` emits its events before it returns, so these tests read events with `try_recv`, never `recv`: a missing emit fails at once instead of hanging (`within` only arrives in Task 12).

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core service`
- [ ] **Step 3: Implement `service.rs`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core service`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: add Service request handler with events and token handling"`

---

### Task 12: Socket server

**Files:**
- Create: `crates/repoman-core/src/server.rs`
- Modify: `crates/repoman-core/src/lib.rs`, `crates/repoman-core/src/testing/mod.rs` (`within`)

**Interfaces:**
- Consumes: `Service` (Task 11), framing (Task 10), `Paths` (Task 3)
- Produces:
  - `fn bind(paths: &Paths) -> Result<UnixListener, ServerError>` runs `check_socket_len`. If the socket file exists, it tries `std::os::unix::net::UnixStream::connect`. Success means `ServerError::AlreadyRunning`. Refused or not-a-socket means the file is removed and `bind` proceeds. After binding it sets permissions to `0600`.
  - `async fn serve(listener: UnixListener, service: Arc<Service>) -> std::io::Result<()>` accepts until shutdown is `true` (one receiver taken before the loop, selected on through `stopped(&mut rx)` from Task 11), spawning each connection into a `JoinSet`. After shutdown it stops accepting, removes the socket file, then waits up to 2 s for the `JoinSet` to drain before returning. Without that wait the daemon's runtime drops as soon as `serve` returns, and the `Ok(Unit)` reply to `Shutdown` can be lost.
  - Per connection: the first frame must be `Hello`. If the version differs, it replies `Err(VersionMismatch, "client protocol N, service protocol 1")` and closes. Then it loops `read_frame` → `handle` → `write_frame`. On `Subscribe` it calls `service.subscribe()` first and only then replies `Ok(Unit)`, so no event emitted after the client sees `Ok(Unit)` can be missed. It then forwards `broadcast` events as `ServerFrame::Event`. `RecvError::Lagged` sends `Event::Resync` and continues. The task ends when the client disconnects or on shutdown: while waiting for the next request or event it also selects on `stopped(&mut rx)` with the connection's own shutdown receiver (taken once when the connection starts), but a request already being handled (including `Shutdown` itself) still gets its reply written first. A malformed frame replies `Err(Invalid, ..)` and closes the connection.
  - `enum ServerError { AlreadyRunning, SocketPathTooLong(..), Io(std::io::Error) }`
  - In `testing/mod.rs`: `async fn within<F: Future>(f: F) -> F::Output`, which is `tokio::time::timeout(Duration::from_secs(5), f)` and panics with "timed out" on expiry. Every test await that waits on the other side of a socket or channel (reading frames or events, `EventStream::next`, joining a task) goes through it, here and in Tasks 13-15, so a bug fails the test instead of hanging the run.

- [ ] **Step 1: Write the failing tests** (raw `UnixStream` plus `read_frame`/`write_frame`, tempdir `Paths`)

```rust
#[tokio::test] async fn hello_then_ping() { /* Hello{1} → Ok(Unit); Ping → Ok(Pong{..}) */ }
#[tokio::test] async fn wrong_protocol_version_is_refused() { /* Hello{99} → Err kind VersionMismatch; next read → None */ }
#[tokio::test] async fn requests_on_one_connection_are_answered_in_order() { /* ListSources, Ping, ListRepos → Sources, Pong, Repos */ }
#[tokio::test] async fn subscriber_receives_pushed_events() {
    // conn A: Hello, Subscribe → Ok(Unit). service.emit(RepoChanged{repo_id:7}) → A reads Event{RepoChanged{7}}
}
#[tokio::test] async fn lagging_subscriber_gets_resync() {
    // default current_thread flavor (not multi_thread): subscribe, then emit 300 events in a plain loop with no
    // .await, so the connection task cannot drain between sends and the 256-slot channel lags; read until Event::Resync,
    // the whole read loop wrapped in within(..)
}
#[tokio::test] async fn bind_replaces_stale_socket() {
    // create socket with std UnixListener::bind then drop it (file remains) → bind(&paths) succeeds
}
#[tokio::test] async fn bind_refuses_when_live_server_present() { /* bind twice while first listener alive → Err(AlreadyRunning) */ }
#[tokio::test] async fn socket_is_owner_only() { /* metadata(paths.socket).permissions().mode() & 0o777 == 0o600 */ }
#[tokio::test] async fn shutdown_stops_serve_and_removes_socket() { /* send Shutdown; serve future completes; !paths.socket.exists() */ }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core server`
- [ ] **Step 3: Implement `server.rs`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core server`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: add Unix socket server with subscription events"`

---

### Task 13: Client and the TestDaemon harness

**Files:**
- Create: `crates/repoman-core/src/client.rs`
- Modify: `crates/repoman-core/src/testing/mod.rs` (add `TestDaemon`)
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Consumes: protocol (Task 10), server (Task 12), `Service` (Task 11), `Paths` (Task 3)
- Produces:
  - `#[derive(Clone, Debug)] struct Client { socket: PathBuf }` and `fn Client::new(paths: &Paths) -> Client`
  - `async fn call(&self, req: Request) -> Result<ResponseBody, ClientError>` opens a connection, sends `Hello` and reads its reply (an `Err` there, such as `VersionMismatch`, returns `ClientError::Api`), then sends `req`, reads its reply and closes. A connection per call keeps `Client` `Clone` and free of state.
  - Typed helpers, each a thin `call` plus a match on the body (a mismatched body is `ClientError::Protocol`): `ping() -> String`, `add_source(name: String, kind: SourceKind, host: Option<String>, api_url: Option<String>, token: Token) -> Source`, `set_token(name: String, token: Token) -> ()`, `sources() -> Vec<Source>`, `remove_source(name: String) -> ()`, `add_repo(source: String, full_name: String) -> Repo`, `remove_repo(repo_id: i64) -> ()`, `repos() -> Vec<RepoSummary>`, `prs(repo_id: i64, filter: DraftFilter) -> Vec<PullRequest>`, `pr(repo_id: i64, number: u64) -> PullRequest`, `diff(repo_id: i64, number: u64) -> String`, `refresh(repo_id: Option<i64>) -> ()`, `shutdown() -> ()`. Each takes `&self`, and string parameters are plain `String` (not `impl Into<String>`), so `"nope".into()` infers. `shutdown` also treats a clean EOF after `Shutdown` was sent as `Ok(())`, since the daemon may exit before its reply is read.
  - `async fn find_repo(&self, source: &str, full_name: &str) -> Result<Repo, ClientError>` does a case-insensitive match over `repos()`. Missing is `ClientError::Api(ApiError{NotFound, "no watched repo <source> <full_name>"})`.
  - `async fn subscribe(&self) -> Result<EventStream, ClientError>` and `struct EventStream` with `async fn next(&mut self) -> Option<Result<Event, ClientError>>` (`None` when the daemon closes)
  - `enum ClientError { NotRunning, StartFailed(String), Io(std::io::Error), Frame(FrameError), Protocol(String), Api(ApiError) }` (thiserror; `Api(e)` displays as just `e.message`, which the CLI prints after `error: ` and the GUI keeps as its `String` errors). Connect errors `NotFound`/`ConnectionRefused` map to `NotRunning`.
  - `fn service_binary() -> PathBuf` returns `REPOMAN_SERVICE_BIN` if set, else `repoman-service` beside `std::env::current_exe()` if that file exists, else `"repoman-service"` (resolved through PATH)
  - `async fn connect_or_start(paths: &Paths) -> Result<Client, ClientError>` is `connect_or_start_with(paths, &service_binary())`
  - `async fn connect_or_start_with(paths: &Paths, bin: &Path) -> Result<Client, ClientError>` pings, and on `NotRunning` runs `paths.ensure_dirs()` (an error there is `StartFailed`) and spawns `bin` with `std::process::Command` (a failed `spawn`, such as a missing binary, is `StartFailed` naming `bin`, not `Io`). The child gets the env var `REPOMAN_HOME=<paths.home>`, so it computes the same socket path as the caller. Its stdin and stdout are null, its stderr is appended to `paths.log`, and `std::os::unix::process::CommandExt::process_group(0)` lets it outlive the caller. A detached `std::thread` calls `child.wait()` so a long-lived caller (the GUI) does not leave a zombie. It then retries the ping every 100 ms for up to 5 s. Failure is `StartFailed` with the log path in the message. Tests pass the binary path explicitly, so they never mutate the process env.
  - `testing::TestDaemon { pub paths: Paths, pub github: MockServer, pub service: Arc<Service>, pub tokens: Arc<MemoryTokenStore>, pub poll_commands: std::sync::Mutex<Option<mpsc::UnboundedReceiver<PollCommand>>>, _home: TempDir, _server: JoinHandle<()> }`. It keeps the receiver from `Service::new` so that Task 14 can `take()` it and run the poller. It has `async fn start() -> TestDaemon` (in-process `serve` on a tempdir socket, no poller), `fn client(&self) -> Client`, `fn home(&self) -> &Path`, `async fn seed(&self) -> Seed`, and `struct Seed { source: Source, repo: Repo }`. `seed` mocks `/user`, `repos/acme/widgets`, the pulls list (PR 1 ready "Add widgets", PR 2 draft "WIP: gears", PR 3 ready "Fix bolts", one page, `ETag: "e1"`) and the `pulls/1` diff. The diff mock matches `accept: application/vnd.github.diff`, so it never answers a `get_pull` on the same path. Every seed mock is mounted with `.with_priority(10)` and no `.expect`. wiremock 0.6 picks the lowest priority number and, on a tie, the first mounted mock, so a test's own mock at the default priority 5 overrides the seed for the same request, and its `.expect(n)` counts only the requests it served. It adds source `gh` with `api_url = github.uri()`, then adds the repo `acme/widgets` and runs one poll so the PRs are in the store. Before returning it drains `poll_commands` with `try_recv`, so the `Added` from its own `AddRepo` cannot trigger an extra poll once Task 14's test hands the receiver to `run`. The poll calls `poller::poll_repo` from Task 14, so give `seed` a `todo!()` body in this task and fill it in during Task 14.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn client_round_trips_against_test_daemon() {
    let d = TestDaemon::start().await;
    assert_eq!(d.client().ping().await.unwrap(), env!("CARGO_PKG_VERSION"));
    assert!(d.client().sources().await.unwrap().is_empty());
}
#[tokio::test] async fn api_errors_surface_as_client_api_errors() {
    let d = TestDaemon::start().await;
    let e = d.client().add_repo("nope".into(), "a/b".into()).await.unwrap_err();
    assert!(matches!(e, ClientError::Api(ApiError { kind: ErrorKind::NotFound, .. })));
}
#[tokio::test] async fn missing_socket_is_not_running() {
    let t = tempfile::tempdir().unwrap();
    assert!(matches!(Client::new(&Paths::in_dir(t.path())).ping().await, Err(ClientError::NotRunning)));
}
#[tokio::test] async fn event_stream_yields_events_and_ends_on_shutdown() {
    let d = TestDaemon::start().await; let mut ev = d.client().subscribe().await.unwrap();
    d.service.emit(Event::SourcesChanged);
    assert!(matches!(within(ev.next()).await, Some(Ok(Event::SourcesChanged))));
    d.client().shutdown().await.unwrap();
    assert!(within(ev.next()).await.is_none());
}
```

`connect_or_start` gets its test in Task 15, because it needs the daemon binary.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core client`
- [ ] **Step 3: Implement `client.rs` and `TestDaemon`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core client`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: add socket client, event stream and TestDaemon harness"`

---

### Task 14: Poller

**Files:**
- Create: `crates/repoman-core/src/poller.rs`
- Modify: `crates/repoman-core/src/testing/mod.rs` (fill in `TestDaemon::seed`)
- Modify: `crates/repoman-core/src/lib.rs`

**Interfaces:**
- Consumes: `Service`/`PollCommand`/`api_error` (Task 11), `GitHub::list_open_pulls`/`get_pull` (Task 8), `Store::{repo, apply_open_pulls, mark_pr_closed, record_poll, repo_etag}` (Tasks 4-5)
- Produces:
  - `const BASE_INTERVAL: Duration = Duration::from_secs(120); const MAX_INTERVAL: Duration = Duration::from_secs(900); const RATE_LIMIT_FLOOR: u32 = 100;`
  - `struct Backoff { current: Duration }` with `fn new() -> Self` (BASE) plus an `impl Default` that calls it (clippy `new_without_default`, as in Task 6), `fn on_change(&mut self) -> Duration` (reset to BASE), `fn on_quiet(&mut self) -> Duration` (double, capped at MAX) and `fn on_error(&mut self) -> Duration` (same as `on_quiet`). This is a pure function and fully unit-tested.
  - `enum PollOutcome { Changed, Unchanged, Gone }` and `enum PollError { RateLimited { until: DateTime<Utc> }, Failed(String) }`
  - `fn next_due(result: &Result<PollOutcome, PollError>, backoff: &mut Backoff, now: Instant, utc_now: DateTime<Utc>) -> Option<Instant>`, where `Instant` is `tokio::time::Instant` throughout this module (so `run` can `sleep_until` it), pure: `Changed` gives `now + on_change()`, `Unchanged` gives `now + on_quiet()`, `Failed` gives `now + on_error()`, `RateLimited { until }` gives `now + max(until - utc_now, 0) + 5 s`, and `Gone` gives `None` (drop the entry). `run` uses only this to schedule, so the no-hot-retry rule is tested here.
  - `async fn poll_repo(service: &Service, repo_id: i64) -> Result<PollOutcome, PollError>`:
    1. Read the repo. If it no longer exists (removed while queued), return `Ok(Gone)` quietly, with no event and no request. Get `github_for(source_id)`; if that fails (a missing token is `Auth`), take step 5's "any other error" path with that `ApiError`'s message. If its `rate_limit()` shows `remaining < RATE_LIMIT_FLOOR` and `reset_at` is in the future, return `RateLimited { until: reset_at }` without making a request.
    2. Run `list_open_pulls` with the stored etag. `NotModified` records the poll (`record_poll(stored etag, now, None)`). It emits `RepoChanged` only if the repo had a `last_error` before, because clearing it changes what clients show. Then it returns `Unchanged`.
    3. Otherwise run `apply_open_pulls`. For each vanished number, `get_pull`: `merged_at` set means `Merged`, otherwise `Closed` (a 404 also means `Closed` at now). If `get_pull` says the PR is still `open` (the list lagged), leave its row alone and record the poll with etag `None`, so the next poll re-lists instead of getting a 304 that hides it. Any other `get_pull` error fails the poll through step 5, which keeps the old etag, so the next poll gets a fresh list and retries the lookup. Otherwise `record_poll(etag, now, None)`, where `etag` is what `list_open_pulls` returned, so a multi-page list clears the stored etag.
    4. Emit `PrChanged` for every change, then `RepoChanged`. Return `Changed` if there were any changes, else `Unchanged`.
    5. On error, map with `api_error(e, &source.name)`. `GitHubError::RateLimited { reset_at }` runs `record_poll(None, now, Some(msg))`, emits `RepoChanged` (no `PollFailed`, since nothing is broken) and returns `PollError::RateLimited { until: reset_at }`. Any other error runs `record_poll(None, now, Some(msg))`, emits `PollFailed` and `RepoChanged`, and returns `Failed(msg)`, where `msg` is the `ApiError` message (for `Unauthorized`, "token rejected for source <name>; run repoman-cli source set-token <name>").
  - `async fn run(service: Arc<Service>, mut commands: mpsc::UnboundedReceiver<PollCommand>)` keeps a `HashMap<i64 /*repo_id*/, Due>` with `struct Due { at: Instant, backoff: Backoff, source_id: i64 }`, seeded from `store().repos()`, all due now. `source_id` is what the rate-limit rule below groups by. It takes one shutdown receiver before the loop, checks `*rx.borrow()` at the top of each pass (shutdown may flip while `poll_repo` runs), and loops on `select!` over `sleep_until` the earliest due time, `commands.recv()` and `stopped(&mut rx)` (Task 11). Each pass computes `let next = map.values().map(|d| d.at).min();` and the sleep branch is `_ = sleep_until(next.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))), if next.is_some()`. The fallback is required, not cosmetic: `select!` evaluates every branch's async expression, disabled ones included (it only skips polling them), so `sleep_until(next.unwrap())` behind the guard would panic on an empty map, which is how a fresh daemon starts, and the panic would die silently inside the spawned task. With an empty map `run` therefore waits only on commands and shutdown, with no spin. A closed command channel also returns. It polls due repos one at a time and reschedules each with `next_due`. `Now(id)`/`Added(id)` make a repo due now and reset its backoff (an id not yet in the map is read with `store().repo(id)` for its `source_id`, and ignored if gone), `All` re-reads `store().repos()` and makes every repo due now with a fresh backoff, `Removed` drops the entry, and shutdown returns. A `RateLimited` result also moves every other repo of that source to the same due time.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn backoff_doubles_to_cap_and_resets() {
    let mut b = Backoff::new();
    assert_eq!(b.on_quiet(), Duration::from_secs(240));
    assert_eq!(b.on_quiet(), Duration::from_secs(480));
    assert_eq!(b.on_quiet(), Duration::from_secs(900));
    assert_eq!(b.on_quiet(), Duration::from_secs(900));
    assert_eq!(b.on_change(), Duration::from_secs(120));
}
#[tokio::test] async fn first_poll_stores_prs_and_emits_events() {
    let d = TestDaemon::start().await; let mut ev = d.service.subscribe();
    let seed = d.seed().await;   // seed itself polls once
    assert_eq!(d.client().prs(seed.repo.id, DraftFilter::Both).await.unwrap().len(), 3);
    // drain ev: three PrChanged{Opened} and at least one RepoChanged{seed.repo.id}
}
#[test] fn failed_poll_is_not_retried_hot() {
    // let mut b = Backoff::new(); let now = tokio::time::Instant::now();
    // next_due(&Err(Failed("x")), &mut b, now, Utc::now()) >= Some(now + BASE_INTERVAL * 2)
    // next_due(&Ok(Gone), ..) == None; RateLimited{until: utc_now + 1h} → ≈ now + 1h + 5s
}
#[tokio::test] async fn second_poll_with_etag_is_unchanged() {
    // seed stored ETag "\"e1\""; mount 304 for header("if-none-match", "\"e1\"") with .expect(1) → poll_repo == Ok(Unchanged)
}
#[tokio::test] async fn page_two_change_is_detected() {
    // after seed, mount a two-page list (page 1: 100 PRs incl. 1-3 with ETag "\"p1\"" and Link to page 2; page 2: PR 200 head "a")
    // page 1 matches query_param_is_missing("page"), both page-2 mocks match query_param("page", "2") (see Task 8)
    // the first page-2 mock has .up_to_n_times(1); a second page-2 mock mounted after it returns PR 200 head "b"
    // poll → repo_etag == None. Poll again (page 1 identical) → Changed, event PrChanged{200, HeadMoved{a→b}}
}
#[tokio::test] async fn poll_after_repo_removed_is_quiet() { /* RemoveRepo, then poll_repo(old id) → Ok(Gone); no PollFailed event */ }
#[tokio::test] async fn not_modified_after_error_clears_it_and_notifies() {
    // after seed: 500 once (up_to_n_times(1)) → last_error Some; then 304 → last_error None and a RepoChanged event
}
#[tokio::test] async fn vanished_pr_is_resolved_as_merged() {
    // after seed, pulls list returns only 1 and 2; pulls/3 returns merged_at set → pr(repo,3).state==Merged, event PrChanged{Merged}
}
#[tokio::test] async fn vanished_pr_still_open_forces_relist() {
    // after seed, list (ETag "\"e2\"") returns only 1 and 2; pulls/3 returns state open → pr(repo,3).state==Open; repo_etag == None
}
#[tokio::test] async fn unauthorized_poll_records_error_and_backs_off() {
    // after seed, pulls → 401. poll_repo → Err(Failed(msg)); msg contains "set-token gh";
    // repos()[0].repo.last_error == Some(msg); event PollFailed{repo_id, ..} observed
}
#[tokio::test] async fn low_rate_limit_skips_request() {
    // after seed, mount a pulls mock with .expect(1) whose 200 carries x-ratelimit-remaining: 5 and reset in +1h;
    // poll_repo → Ok; poll_repo again → Err(RateLimited{until≈reset}); the mock saw exactly one request
}
#[tokio::test] async fn rate_limited_response_pauses_instead_of_failing() {
    // pulls → 429 with retry-after: 60 → Err(RateLimited{until ≈ now+60s}), not Failed
}
#[tokio::test] async fn run_polls_on_refresh_and_stops_on_shutdown() {
    // seed; let mut ev = d.service.subscribe(); let rx = d.poll_commands.lock().unwrap().take().unwrap();
    // spawn run(d.service.clone(), rx). run polls every repo at start, so first await (within) that poll's RepoChanged.
    // Then Refresh{Some(id)} via client → a second RepoChanged arrives (the next scheduled poll is ≥120 s away,
    // so only Refresh can cause it). client.shutdown(); timeout(Duration::from_secs(2), handle) is Ok
}
#[tokio::test] async fn run_on_empty_store_picks_up_added_repo() {
    // TestDaemon::start() with no seed; take poll_commands and spawn run (empty map); let mut ev = d.service.subscribe();
    // mock /user, repos/acme/widgets and the pulls list; add source and repo through the client;
    // within(..) sees a PrChanged{Opened} for the new repo (only a poll emits PrChanged; AddRepo's own RepoChanged proves nothing),
    // and !handle.is_finished()
}
```

Every test that changes a GitHub answer after `seed` mounts its own mock at the default priority, which outranks the seed's priority-10 mocks (Task 13).

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-core poller`
- [ ] **Step 3: Implement `poller.rs` and fill in `TestDaemon::seed`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-core`
- [ ] **Step 5: Lint, commit:** `git commit -m "core: poll watched repos with ETags, backoff and rate-limit pause"`

---

### Task 15: The `repoman-service` daemon binary

**Files:**
- Modify: `Cargo.toml` (`tracing = "0.1"`, `tracing-subscriber = { version = "0.3", features = ["env-filter"] }`, `assert_cmd = "2"`)
- Create: `crates/repoman-service/Cargo.toml` (package `repoman-service`, description "Background service for repoman", workspace package fields, deps `repoman-core`, `anyhow`, `tokio`, `tracing`, `tracing-subscriber`, dev-deps `repoman-core` with `features = ["test-support"]`, `tokio`, `tempfile`, `[lints] workspace = true`)
- Create: `crates/repoman-service/src/main.rs`
- Create: `crates/repoman-service/tests/daemon.rs`
- Create: `crates/repoman-core/src/daemon.rs` (and `pub mod daemon;` in lib.rs), so `main.rs` stays wiring only
- Modify: `AGENTS.md` (add the line "`crates/repoman-service` is the daemon: it owns the socket, the SQLite database and the poll loop. It is a thin host around `repoman-core`.", and list `repoman-mcp` as an interface crate)
- Modify: `justfile` (recipes `service: cargo run -p repoman-service`, `cli *args: cargo run -p repoman-cli -- {{args}}`, `check: cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`. Change `run` to `cargo build -p repoman-service && cargo run -p repoman`, so the GUI's auto-start finds `repoman-service` beside its own executable.)

**Interfaces:**
- Consumes: everything in core
- Produces:
  - `enum ServiceError { AlreadyRunning, Paths(PathsError), Store(StoreError), Server(ServerError), Io(std::io::Error) }`. `ServerError::AlreadyRunning` maps to `ServiceError::AlreadyRunning`.
  - `async fn daemon::run_service(paths: Paths, tokens: Arc<dyn TokenStore>, stop: impl Future<Output = ()> + Send + 'static) -> Result<(), ServiceError>`: `ensure_dirs`, then open `paths.lock` with `OpenOptions::new().create(true).write(true).truncate(false)` (an explicit `truncate` keeps `clippy::suspicious_open_options` quiet under `-D warnings`) and take `File::try_lock()` (std, stable since 1.89). If the lock is held it returns `ServiceError::AlreadyRunning`. Then `Store::open(&paths.db)`, `Service::new`, `server::bind`, spawn `poller::run`, and spawn a task that awaits `stop` and then calls `service.handle(Request::Shutdown)`. Run `server::serve` until shutdown, then drop the lock. `main` owns no `Service`, so this `stop` future is how a signal reaches it.
  - `fn daemon::shutdown_signal() -> std::io::Result<impl Future<Output = ()> + Send + 'static>` registers `signal(SignalKind::interrupt())` and `signal(SignalKind::terminate())` eagerly, when called, and returns a future that completes on whichever fires first. Not an `async fn`: tokio installs a handler only when `signal()` runs, so a lazy one leaves SIGTERM at its default (kill, non-zero exit) until the stop task is first polled, and `sigterm_shuts_down_cleanly` would race. It must be called inside the runtime.
  - `main`: `Paths::from_env()`, then a tracing subscriber to stderr (`RUST_LOG`, default `info`), then a multi-thread tokio runtime, and inside `block_on`: `let stop = daemon::shutdown_signal()?;` before `run_service(paths, Arc::new(KeyringTokenStore::new()), stop)`. `AlreadyRunning` prints "repoman-service is already running" and exits 0. Other errors exit 1.

- [ ] **Step 1: Write the failing tests** (`tests/daemon.rs`, spawning `env!("CARGO_BIN_EXE_repoman-service")` with `REPOMAN_HOME=<tempdir>`)

```rust
#[tokio::test] async fn daemon_serves_ping_and_stops_on_shutdown() {
    let t = tempdir(); let paths = Paths::in_dir(t.path());
    let mut child = spawn_daemon(t.path());
    let c = wait_ready(&paths).await;        // retries Client::ping for ≤5s
    c.shutdown().await.unwrap();
    assert!(child.wait_exit().success());
    assert!(!paths.socket.exists());
    assert!(paths.db.exists());
}
#[tokio::test] async fn second_daemon_exits_cleanly_when_one_runs() {
    // first running; second spawn exits 0 with stdout/stderr containing "already running"
}
#[tokio::test] async fn client_auto_starts_daemon() {
    // no daemon running; connect_or_start_with(&paths, Path::new(env!("CARGO_BIN_EXE_repoman-service")))
    // → Ok(client); client.ping() works; paths.log exists; client.shutdown()
}
#[tokio::test] async fn stale_socket_from_crashed_daemon_is_replaced() {
    // spawn daemon, wait_ready; child.kill().unwrap(); child.wait().unwrap() (kill only sends SIGKILL; without the wait the
    // second daemon can start while the first still holds the lock and exit "already running"); assert socket file exists;
    // spawn again → ping works
}
#[tokio::test] async fn sigterm_shuts_down_cleanly() {
    // spawn daemon, wait_ready ping, send SIGTERM (`kill -TERM <pid>` via std::process::Command) → exits 0, socket removed
}
```

`spawn_daemon` returns a test-local `DaemonChild(std::process::Child)` guard with `Deref` and `DerefMut` (the stale-socket test calls `child.kill()`). Its `wait_exit(&mut self)` polls `try_wait` every 50 ms and panics after 5 s (a blocking `wait()` cannot be timed out), and its `Drop` kills and reaps the child if it is still running, so a failed assertion never leaves a daemon behind. `client_auto_starts_daemon` has no `Child`, so it uses a separate `StopOnDrop(PathBuf)` guard holding the socket path, whose `Drop` writes the `hello` and `shutdown` lines over a blocking `std::os::unix::net::UnixStream`, ignoring errors. `second_daemon_exits_cleanly_when_one_runs` needs the second process's output, so it spawns that one with piped stdout and stderr, still wrapped in `DaemonChild`, calls `wait_exit`, and then reads both pipes with `read_to_string` (it prints one line, so the pipes cannot fill). Not `Command::output()`: it has no timeout and would hang if the lock and bind checks were both broken. Awaits in these tests go through `testing::within` (Task 12).

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-service`
- [ ] **Step 3: Implement `daemon.rs`, `main.rs`, the AGENTS.md line and the justfile recipes**
- [ ] **Step 4: Run and confirm pass:** `cargo test --workspace`
- [ ] **Step 5: Manual smoke test:** run `just service` in one terminal, then in another `printf '{"op":"hello","version":1}\n{"op":"ping"}\n' | nc -U "$HOME/Library/Application Support/repoman/repoman.sock"`. Expected: two response lines, the second with `"pong"`. On Linux the socket is `~/.local/share/repoman/repoman.sock`, and OpenBSD `nc` needs `-N` to close after stdin ends. If `nc` stays open after printing both lines, press Ctrl-C. Stop the daemon with Ctrl-C. Expected: it exits 0 and the socket file is gone.
- [ ] **Step 6: Lint, check for registry lines, commit:** `git commit -m "Add repoman-service daemon binary"`

---

### Task 16: CLI for sources and repos

**Files:**
- Modify: `Cargo.toml` (`clap = { version = "4", features = ["derive"] }`, `rpassword = "7"`)
- Modify: `crates/repoman-cli/Cargo.toml` (deps `clap`, `rpassword`, `tokio`, `serde_json`; dev-deps `assert_cmd`, `tokio`, `wiremock`, `tempfile`, `repoman-core` with `test-support`. The tests mount their own `wiremock::Mock`s on `d.github` and need empty tempdirs, and `testing` does not re-export either crate.)
- Modify: `crates/repoman-cli/src/main.rs`
- Create: `crates/repoman-cli/src/args.rs` (clap types), `crates/repoman-cli/src/output.rs` (table and JSON rendering)
- Create: `crates/repoman-cli/tests/cli.rs`

**Interfaces:**
- Consumes: `client::{connect_or_start, Client}`, `Paths::from_env`, model types
- Produces the commands. Binary `repoman-cli`; the global `--json` flag prints the response as pretty JSON instead of a table.
  - `source add <NAME> --kind <github|emu|ghes> [--host <HOST>] [--api-url <URL>]` reads the token from stdin when stdin is not a TTY (trimmed), otherwise prompts with `rpassword::prompt_password("Token for <NAME>: ")`. It never takes the token as an argument. It prints `added source <name> (<kind>) as <login>`.
  - `source set-token <NAME>` reads the token the same way
  - `source list` prints the columns `NAME KIND API_URL LOGIN`
  - `source remove <NAME>`
  - `repo add <SOURCE> <OWNER/NAME>` prints `watching <source> <owner/name>`
  - `repo list [--filter ready|draft|both]` (default `ready`) prints `SOURCE REPO OPEN LAST_POLLED ERROR`, where `OPEN` is `RepoSummary::open_count(filter)`
  - `repo remove <SOURCE> <OWNER/NAME>`
  - Exit codes: 0 on success, 1 on `ClientError::Api` (message printed to stderr as `error: <message>`), 2 on usage errors (clap), 3 when the daemon cannot be reached or started, which is every `ClientError` other than `Api` (`NotRunning`, `StartFailed`, `Io`, `Frame`, `Protocol`), also printed as `error: <message>`

- [ ] **Step 1: Write the failing tests** (`tests/cli.rs`: start `TestDaemon` on a multi-thread tokio runtime, run the binary with `assert_cmd::Command::cargo_bin("repoman-cli")` inside `spawn_blocking`, with `.env("REPOMAN_HOME", d.home())`)

```rust
#[tokio::test(flavor = "multi_thread")] async fn source_add_reads_token_from_stdin() {
    // d.github mocks /user → "octo"
    // repoman-cli source add gh --kind github --api-url <d.github.uri()>  with write_stdin("tok\n")
    // → success, stdout contains "added source gh (github) as octo"; d.tokens.get("gh") == "tok"
}
#[tokio::test(flavor = "multi_thread")] async fn source_list_json_is_machine_readable() {
    // after seed: `--json source list` → serde_json::from_slice::<Vec<Source>>(stdout).len()==1
}
#[tokio::test(flavor = "multi_thread")] async fn repo_list_defaults_to_ready_counts() {
    // after seed (2 ready, 1 draft): `repo list` stdout row for "acme/widgets" has OPEN 2; `repo list --filter both` has 3
}
#[tokio::test(flavor = "multi_thread")] async fn api_error_exits_1_with_message() {
    // `repo add nope a/b` → code 1, stderr contains "error:" and "nope"
}
#[tokio::test(flavor = "multi_thread")] async fn bad_kind_is_usage_error() { /* --kind gitlab → code 2 */ }
#[test] fn unreachable_daemon_exits_3() {
    // no TestDaemon: `source list` with REPOMAN_HOME=<empty tempdir> and REPOMAN_SERVICE_BIN=/nonexistent set on the
    // child command only → code 3
}
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-cli`
- [ ] **Step 3: Implement `args.rs`, `output.rs` and `main.rs`.** Each subcommand maps to one `Client` call. Tables are left-aligned columns padded to the widest cell, with no dependency.
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman-cli`
- [ ] **Step 5: Lint, check for registry lines, commit:** `git commit -m "cli: manage sources and watched repos over the daemon socket"`

---

### Task 17: CLI for PRs, refresh, status and stop

**Files:**
- Modify: `crates/repoman-cli/src/args.rs`, `crates/repoman-cli/src/output.rs`, `crates/repoman-cli/src/main.rs`
- Modify: `crates/repoman-cli/tests/cli.rs`

**Interfaces:**
- Consumes: `Client::{find_repo, prs, pr, diff, refresh, ping, shutdown}`, `model::total_open` (Task 2)
- Produces:
  - `pr list <SOURCE> <OWNER/NAME> [--filter ready|draft|both]` prints `#NUM TITLE AUTHOR DRAFT HEAD UPDATED`, where `HEAD` is the first 7 characters of the SHA
  - `pr show <SOURCE> <OWNER/NAME> <NUMBER>` prints the title line `#N title`, then `author`, `state`, `draft`, `head_ref -> base_ref @ sha7`, `html_url`, a blank line and the body
  - `pr diff <SOURCE> <OWNER/NAME> <NUMBER>` prints the raw unified diff, unchanged, to stdout
  - `refresh [<SOURCE> <OWNER/NAME>]`
  - `status` prints `repoman-service <version> at <socket path>`, then `<n> sources, <m> repos, <k> open PRs (ready)`, where `k` is `model::total_open(&repos, DraftFilter::Ready)`
  - `service stop` sends `Shutdown`. It does not auto-start the daemon: if the daemon isn't running it prints `repoman-service is not running` and exits 0.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test(flavor = "multi_thread")] async fn pr_list_hides_drafts_by_default() {
    // after seed: `pr list gh acme/widgets` → stdout contains "Add widgets" and "Fix bolts", not "WIP: gears"
}
#[tokio::test(flavor = "multi_thread")] async fn pr_list_accepts_any_repo_casing() { /* `pr list gh ACME/Widgets` succeeds */ }
#[tokio::test(flavor = "multi_thread")] async fn pr_diff_prints_raw_diff() { /* stdout == seeded diff text for PR 1 */ }
#[tokio::test(flavor = "multi_thread")] async fn pr_diff_too_large_exits_1_naming_url() {
    // after seed, mount pulls/1 with header("accept", "application/vnd.github.diff") → 406 (default priority beats the seed's diff mock);
    // code 1, stderr contains "too large" and the PR html_url
}
#[tokio::test(flavor = "multi_thread")] async fn status_reports_counts() { /* "1 sources, 1 repos, 2 open PRs (ready)" */ }
#[tokio::test(flavor = "multi_thread")] async fn service_stop_when_not_running_is_ok() { /* REPOMAN_HOME=empty tempdir → code 0, "not running" */ }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman-cli`
- [ ] **Step 3: Implement the subcommands**
- [ ] **Step 4: Run and confirm pass:** `cargo test --workspace`
- [ ] **Step 5: Manual end-to-end check with a real token.** Run `just service`. Then run `gh auth token --hostname github.com --user kerryhatcher | just cli source add personal --kind github`, `just cli repo add personal kerryhatcher/repoman`, `just cli repo list` and `just cli pr list personal kerryhatcher/repoman --filter both`. Expected: the source is listed with its login, the repo shows up with a `LAST_POLLED` time within a few seconds, and the PR list matches GitHub. Then run `just cli service stop`. On macOS the keychain ties item access to the calling binary, and an unsigned `repoman-service` changes with every rebuild, so expect the allow prompt again after rebuilding. That is not a bug.
- [ ] **Step 6: Lint, commit:** `git commit -m "cli: list, show and diff PRs; refresh, status and stop"`

**Checkpoint:** the daemon plus CLI MVP is complete. Tasks 18-21 add the GUI.

---

### Task 18: GUI shell, connection, live events and the repo grid with filter

**Files:**
- Modify: `crates/repoman/Cargo.toml` (`iced = { version = "0.14", features = ["tokio"] }`, add `tokio` and `chrono` (`Utc::now()` for `relative_time`, and `PullRequest` fixtures in Task 19 tests). No dev-deps: the GUI tests touch `App` state only, never `TestDaemon`.) Sending on the `iced::stream::channel` sender needs `use iced::futures::SinkExt;`, since it is a `futures` `mpsc::Sender`.
- Modify: `crates/repoman/src/main.rs` (wiring only: `iced::application(App::new, App::update, App::view).subscription(App::subscription).title("repoman").run()`)
- Create: `crates/repoman/src/app.rs` (`App`, `Message`, `Screen`, `update`, `view` dispatch, `subscription`)
- Create: `crates/repoman/src/screens/mod.rs`, `crates/repoman/src/screens/repos.rs`

**Interfaces:**
- Consumes: `Client`, `connect_or_start`, `EventStream`, `Paths::from_env`, `RepoSummary::open_count`, `DraftFilter::ALL`
- Produces (later GUI tasks extend these):
  - `enum Screen { Repos, Prs { repo_id: i64 } }`. Task 20 adds `Pr`. Each task adds variants only when something constructs them, because `-D warnings` rejects never-constructed variants in a binary crate.
  - `enum Connection { Connecting, Connected, Disconnected(String) }`
  - `struct App { client: Option<Client>, connection: Connection, stream_up: bool, screen: Screen, filter: DraftFilter, repos: Vec<RepoSummary>, repos_loading: bool, error: Option<String> }`. Later tasks add fields.
  - `enum Message { Connected(Result<Client, String>), Event(Event), StreamLost(String), ReposLoaded(Result<Vec<RepoSummary>, String>), FilterChanged(DraftFilter), OpenRepo(i64), Refresh, Refreshed(Result<(), String>), DismissError }`. Task 19 adds `Back` with the back button.
  - `fn App::new() -> (App, Task<Message>)` starts in `Connecting` with `Task::perform(connect_or_start(..), Message::Connected)`. The filter defaults to `DraftFilter::Ready`.
  - `fn App::update(&mut self, m: Message) -> Task<Message>`:
    - `Connected(Ok)` sets `Connected` and loads repos (`repos_loading = true`). `Connected(Err(e))` sets `Disconnected(e)`.
    - `Event(Resync)` sets `stream_up = true`. `StreamLost(e)` sets `Disconnected(e)` only if `stream_up` was true (a live stream was lost), then clears `stream_up`. Otherwise it is ignored: at boot the subscription can fail while `connect_or_start` is still spawning the daemon, and that `StreamLost` may arrive after `Connected(Ok)`, which would show "disconnected" for 2 s. A failed first connect already shows `Disconnected` through `Connected(Err)`. The next `Event::Resync` from the reconnecting stream sets `Connected` and reloads the current screen. If `client` is `None` (the first connect failed and the daemon was started by hand later), `Resync` first sets `client = Some(Client::new(&Paths::from_env()?))`, and on a `Paths` error it stays `Disconnected` with that message.
    - `Event(SourcesChanged | RepoChanged | RepoRemoved | Resync)` reloads repos. `RepoRemoved` for the open repo also returns the screen to `Repos`.
    - `FilterChanged` sets the filter. The repo grid recounts with `open_count`, so no reload is needed.
    - `OpenRepo(id)` sets `Screen::Prs { repo_id: id }`. Until Task 19 that screen renders a placeholder line. `Refresh` runs `client.refresh(None)` through `Task::perform`, mapped to `Refreshed`. `Refreshed(Ok(()))` does nothing (the poll's events reload the grid).
    - Any `Err` (including `Refreshed(Err)`) sets `error`. `view` shows it in a banner with a dismiss button that sends `DismissError`, which clears it.
  - `fn App::subscription(&self) -> Subscription<Message>` uses `Subscription::run(event_stream)`. `event_stream` is a free fn built on `iced::stream::channel`. It loops forever: `Client::new(&Paths::from_env()?)`, then `subscribe()`. On success it sends `Message::Event(Event::Resync)` once, then forwards each event. When the stream ends or errors it sends `Message::StreamLost`, sleeps 2 s and retries.
  - `screens::repos::view(app: &App) -> Element<Message>` shows a header with a three-way filter (`DraftFilter::ALL` as buttons or a `pick_list`), a Refresh button and a connection indicator, which shows `Disconnected(msg)` as "disconnected: <msg>" (reading the field also keeps `dead_code` quiet in the bin target). Below it is a wrapping grid of cards, one per `RepoSummary`, showing `source_name`, `full_name()`, `open_count(filter)` labelled "open PRs", and `last_error` in red when set. Clicking a card sends `OpenRepo(id)`. While `repos_loading` is set the header shows "Loading…" (the view must read the field, or `dead_code` fails the bin target under `-D warnings`). `ReposLoaded` clears it. The empty state reads "No watched repos. Add one with `repoman-cli repo add <source> <owner/name>`." (Task 21 adds "or the Add repo button".)

- [ ] **Step 1: Write the failing tests** (`app.rs` tests on `App` state only. `Task` is opaque in iced 0.14, so assert fields.)

```rust
#[test] fn starts_connecting_with_ready_filter() {
    let (app, _) = App::new();
    assert!(matches!(app.connection, Connection::Connecting));
    assert_eq!(app.filter, DraftFilter::Ready);
}
#[test] fn repo_events_trigger_reload() {
    let mut app = connected_app();
    let _ = app.update(Message::Event(Event::RepoChanged { repo_id: 1 }));
    assert!(app.repos_loading);
}
#[test] fn removing_open_repo_returns_to_grid() {
    let mut app = connected_app(); app.screen = Screen::Prs { repo_id: 4 };
    let _ = app.update(Message::Event(Event::RepoRemoved { repo_id: 4 }));
    assert!(matches!(app.screen, Screen::Repos));
}
#[test] fn stream_loss_then_resync_reconnects() {
    let mut app = connected_app();
    let _ = app.update(Message::StreamLost("daemon gone".into()));
    assert!(matches!(app.connection, Connection::Disconnected(_)));
    let _ = app.update(Message::Event(Event::Resync));
    assert!(matches!(app.connection, Connection::Connected) && app.repos_loading);
}
#[test] fn stream_loss_before_first_resync_is_ignored() {
    // connected_app() with stream_up false; StreamLost("not yet") → still Connection::Connected
}
#[test] fn load_error_is_shown() {
    let mut app = connected_app();
    let _ = app.update(Message::ReposLoaded(Err("boom".into())));
    assert_eq!(app.error.as_deref(), Some("boom"));
    // then DismissError → error None; Refreshed(Err("x")) → error Some("x")
}
#[test] fn resync_without_client_creates_one() {
    // app with client None and Disconnected; Event(Resync) → client.is_some(), Connected, repos_loading
}
```

`connected_app()` builds an `App` with `client: Some(Client::new(&Paths::in_dir(Path::new("/nonexistent"))))`, `Connected` and `stream_up: true`. Tasks are never run in these tests.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman`
- [ ] **Step 3: Implement `app.rs` and `screens/repos.rs`**
- [ ] **Step 4: Run and confirm pass:** `cargo test -p repoman`
- [ ] **Step 5: Manual check.** With the daemon running and the repo from Task 17 watched, run `just run`. Expected: the grid shows the repo card, switching the filter changes the count, `just cli refresh` in another terminal updates the card without a restart, and stopping the daemon shows "disconnected" with a reconnect after `just service` is restarted.
- [ ] **Step 6: Lint, check for registry lines, commit:** `git commit -m "gui: connect to daemon, live repo grid with draft/ready filter"`

---

### Task 19: GUI PR grid

**Files:**
- Create: `crates/repoman/src/screens/prs.rs`
- Modify: `crates/repoman/src/app.rs`, `crates/repoman/src/screens/mod.rs`, `crates/repoman-core/src/model.rs` (`relative_time`)

**Interfaces:**
- Consumes: `Client::prs`, `Screen::Prs`, `App.filter`
- Produces:
  - `App` gains `prs: Vec<PullRequest>` and `prs_loading: bool`
  - `Message` gains `PrsLoaded(i64 /*repo_id*/, Result<Vec<PullRequest>, String>)` and `Back`
  - `Back` from `Prs` returns to `Repos` (Task 20 adds `Pr` → `Prs`). PR rows are not clickable yet: `OpenPr` and the row click arrive with `Screen::Pr` in Task 20, because a variant that is constructed but whose fields are never read fails `clippy -D warnings` (dead_code, "fields `0` and `1` are never read").
  - `OpenRepo(id)` sets `Screen::Prs`, clears `prs` and loads them with the current filter. `FilterChanged` on the PR screen reloads. `Event(PrChanged { change })` with `change.repo_id` matching the open repo reloads, and so does `Event(Resync)` while this screen is open. `PrsLoaded` clears `prs_loading`; `view` shows "Loading…" while it is set. `PrsLoaded` for a repo that is no longer open is ignored. The same ignore rule protects later screens from stale responses.
  - `screens::prs::view(app: &App) -> Element<Message>` shows a header with a back button, `source full_name`, the same filter control and Refresh. Below it is a grid with one row per PR: `#number`, title, author, a "draft" badge, `head_sha[..7]` and relative `updated_at` ("3h ago"). Add `fn relative_time(t: DateTime<Utc>, now: DateTime<Utc>) -> String` to `repoman-core::model`, with a unit test there for `"just now"`, `"5m ago"`, `"3h ago"` and `"2d ago"`. The empty state reads "No open PRs match this filter."

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn opening_repo_loads_prs() { let mut a = connected_app(); let _ = a.update(Message::OpenRepo(4)); assert!(matches!(a.screen, Screen::Prs{repo_id:4}) && a.prs_loading); }
#[test] fn filter_change_on_pr_screen_reloads() { /* screen Prs; FilterChanged(Both) → prs_loading */ }
#[test] fn pr_event_for_other_repo_is_ignored() { /* screen Prs{4}; PrChanged{repo_id:5} → !prs_loading */ }
#[test] fn stale_pr_response_is_dropped() { /* screen Prs{4}; PrsLoaded(9, Ok(vec![pr])) → prs empty */ }
#[test] fn back_from_prs_returns_to_grid() { /* screen Prs{4}; Back → Screen::Repos */ }
```

Plus the `relative_time` test in core.

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman && cargo test -p repoman-core relative_time`
- [ ] **Step 3: Implement**
- [ ] **Step 4: Run and confirm pass:** `cargo test --workspace`
- [ ] **Step 5: Manual check:** `just run`, then open the repo card. Expected: the PRs match `just cli pr list`, and the filter works.
- [ ] **Step 6: Lint, commit:** `git commit -m "gui: PR grid per repo with live updates"`

---

### Task 20: GUI PR detail and diff

**Files:**
- Create: `crates/repoman/src/screens/pr.rs`, `crates/repoman/src/screens/diff.rs`
- Modify: `crates/repoman/src/app.rs`, `crates/repoman/src/screens/mod.rs`, `crates/repoman/src/screens/prs.rs` (clickable rows)

**Interfaces:**
- Consumes: `Client::{pr, diff}`, `diff::{parse, Diff, FileDiff, LineKind}` (Task 9), `ErrorKind::DiffTooLarge`
- Produces:
  - `Screen` gains `Pr { repo_id: i64, number: u64 }`. `Back` from `Pr` returns to `Prs { repo_id }` and reloads the PR list (`prs_loading = true`), because the list ignores events while `Pr` is open and may be stale. `RepoRemoved` for the open repo returns to `Repos` from `Pr` too.
  - `enum DiffState { NotLoaded, Loading, Loaded(Diff), Failed(String) }`
  - `App` gains `pr: Option<PullRequest>`, `diff: DiffState` and `collapsed: HashSet<usize>` (file indexes)
  - `Message` gains `OpenPr(i64, u64)`, `PrLoaded((i64, u64), Result<PullRequest, String>)`, `DiffLoaded((i64, u64), Result<String, String>)` and `ToggleFile(usize)`
  - Each PR row in `screens::prs::view` (Task 19) becomes a button that sends `OpenPr(repo_id, number)`. `OpenPr(r, n)` sets `Screen::Pr` and loads the PR and the diff in parallel (`Task::batch`). `DiffLoaded(Ok(raw))` runs `parse(&raw)`, and every file with `line_count() > 400` starts collapsed. `Event(PrChanged { change })` for the open PR reloads the PR. If the kind is `HeadMoved`, the diff is reloaded too. `Event(Resync)` while this screen is open reloads both the PR and the diff. Responses for a different `(repo_id, number)` are dropped.
  - `screens::pr::view` shows the back button, `#n title`, author, a draft or ready badge, `head_ref → base_ref @ sha7`, the web URL as selectable text, the body in a scrollable text block, and then `screens::diff::view`. A short "Review: not started" line holds the place for the later review-record panel.
  - `screens::diff::view(diff: &DiffState, collapsed: &HashSet<usize>) -> Element<Message>` shows one section per file: a header row with `display_path`, the status and `+a −d`, clickable to toggle. Expanded files show hunk headers, then lines in a monospace font with old and new line-number gutters. Added lines get a green tint and removed lines a red tint, and `Meta`/`NoNewline` lines are dimmed. `Binary` files show "Binary file not shown". `Failed(msg)` shows `msg` in a bordered notice. `Loading` shows "Loading diff…".

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn opening_pr_loads_pr_and_diff() { /* OpenPr(4,1) → screen Pr, diff Loading */ }
#[test] fn large_files_start_collapsed() {
    // DiffLoaded((4,1), Ok(raw with file0 = 3 lines, file1 = 450 added lines)) → collapsed == {1}
}
#[test] fn toggle_file_flips_collapse() {
    // collapsed {} → ToggleFile(0) → {0} → ToggleFile(0) → {}
}
#[test] fn back_from_pr_returns_to_pr_grid() { /* screen Pr{4,1}; Back → Screen::Prs{repo_id:4} and prs_loading */ }
#[test] fn head_moved_reloads_diff() {
    // screen Pr{4,1}, diff Loaded; Event PrChanged{4,1,HeadMoved} → diff Loading
}
#[test] fn diff_too_large_shows_message() {
    // DiffLoaded((4,1), Err("diff too large for GitHub to return; open https://github.com/acme/widgets/pull/1"))
    // → DiffState::Failed(msg) with msg containing the URL
}
#[test] fn stale_diff_response_is_dropped() { /* screen Pr{4,1}; DiffLoaded((4,2), Ok(..)) → diff still Loading */ }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman`
- [ ] **Step 3: Implement `pr.rs` and `diff.rs`.** Build the line list for expanded files only. Do not build widgets for collapsed files.
- [ ] **Step 4: Run and confirm pass:** `cargo test --workspace`
- [ ] **Step 5: Manual check:** `just run`, then open a PR. Expected: the description and diff render, the colors and line numbers match `just cli pr diff`, collapse works, and a PR with a large diff stays responsive.
- [ ] **Step 6: Lint, commit:** `git commit -m "gui: PR detail with collapsible, line-numbered diff"`

---

### Task 21: GUI add-repo form

**Files:**
- Create: `crates/repoman/src/screens/add_repo.rs`
- Modify: `crates/repoman/src/app.rs`, `crates/repoman/src/screens/repos.rs`, `crates/repoman/src/screens/mod.rs`

**Interfaces:**
- Consumes: `Client::{sources, add_repo}`, `model::parse_full_name`
- Produces:
  - `struct AddRepoForm { open: bool, sources: Vec<Source>, source: Option<String>, full_name: String, submitting: bool, error: Option<String> }` (`Debug, Default, PartialEq`, which `success_resets_form` needs), as `App.add_repo`
  - `Message` gains `AddRepoOpen`, `AddRepoSources(Result<Vec<Source>, String>)`, `AddRepoSource(String)`, `AddRepoName(String)`, `AddRepoSubmit`, `AddRepoDone(Result<Repo, String>)` and `AddRepoCancel`
  - `AddRepoOpen` loads the sources and preselects the first. `AddRepoSubmit` validates with `parse_full_name` first and sets `error` locally without a round trip if invalid. `AddRepoDone(Ok)` closes and resets the form; the repo grid refreshes from the `RepoChanged` event. `AddRepoDone(Err)` keeps the form open with the error and sets `submitting = false`, so the Add button works again.
  - An "Add repo" button on the repo grid header opens an inline panel with a source `pick_list`, a `text_input` with the placeholder `owner/name`, and Add and Cancel buttons. With zero sources the panel reads "Add a source first: `repoman-cli source add <name> --kind github|emu|ghes`". The repo grid's empty state gains "or the Add repo button".
  - While `submitting` is `true` the Add button is disabled (no `on_press`) and reads "Adding…", so a second click cannot send a duplicate `AddRepo`.
  - Adding sources and setting tokens stays CLI-only in this slice by design: the token is read from stdin or a no-echo prompt, and the GUI gets no token field.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn invalid_name_is_rejected_locally() { /* name "acme" → submit → error Some, submitting false */ }
#[test] fn submit_with_valid_name_marks_submitting() { /* source "gh", name "acme/widgets" → submitting true */ }
#[test] fn server_error_keeps_form_open() { /* submitting true; AddRepoDone(Err("not found")) → open true, error Some("not found"), !submitting */ }
#[test] fn success_resets_form() { /* AddRepoDone(Ok(repo)) → add_repo == AddRepoForm::default() */ }
```

- [ ] **Step 2: Run and confirm failure:** `cargo test -p repoman`
- [ ] **Step 3: Implement**
- [ ] **Step 4: Run and confirm pass:** `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] **Step 5: Manual check:** add a second repo through the GUI. Expected: it appears in the grid within a few seconds and polls.
- [ ] **Step 6: Commit:** `git commit -m "gui: add watched repos from the repo grid"`

---

## Follow-on plans

Each of these is its own plan, in the design's order. Here is what this slice leaves ready for each.

1. **Review pipeline** (worktrees, local tests, role reviews, synthesis, verification, verdict). It needs the `hc` adapter and roles below, so plan those first or as its opening tasks. This slice leaves it:
   - `pull_requests.id` as a stable key for `review_runs` and `stage_runs` tables
   - append-only numbered migrations (`0002_*.sql`)
   - `Paths.home` as the root for the bare-clone and worktree cache
   - `Event` and `Request` enums that extend by adding variants, with `PROTOCOL_VERSION` bumped on breaking changes
   - the PR screen's "Review: not started" placeholder. The spec's per-PR review status column in the PR grid lands with this plan, not as an empty column now.
   - a `testing::TestDaemon` harness to drive pipeline tests
2. **herdr-core (`hc`) adapter.** Add `trait SessionRunner` in core, behind which `hc run/get/wait/read/send/kill/rm` sit, with a fake for tests and a CLI-shelling impl first. `Service` already takes its dependencies as constructor args (`Arc<dyn TokenStore>`), so the runner is passed in the same way. Nothing in this slice calls `hc`.
3. **`hc`-template roles.** Read `~/.config/herdr-core/templates/*.md` and keep repoman-only settings (per-role enabled, pipeline list) in a new SQLite `settings`/`roles` table. The schema has room, because the follow-on plan adds the tables.
4. **Polling-driven attention ranking ("needs me"), comment and review tracking.** The poller already emits `PrChanged` with `Opened`, `HeadMoved`, `DraftChanged`, `Updated`, `Merged` and `Closed`, and stores `updated_at`. Next: fetch issue and review comments when `Updated` fires, then add `pr_attention` (seen, snoozed-until-change) keyed by `pull_requests.id`. `HeadMoved` is the hook for "updated since your review".
5. **Re-review** seeded with the previous report and the commits between the reviewed SHA and the new head. Each review run records its `head_sha`. The SHA history is in `PrChangeKind::HeadMoved { from, to }`.
6. **Posting reviews** (approve, request changes or comment, with inline comments). The `GitHub` client and per-source tokens are reused. Add write methods, and gate them behind an explicit user action in the protocol.
7. **MCP over the daemon.** Make `repoman-mcp` a socket client (`connect_or_start`) that exposes the same operations as tools. It currently calls `greeting()`, which then goes away.
