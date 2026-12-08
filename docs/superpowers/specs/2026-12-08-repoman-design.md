# repoman design

Status: draft for approval, 2026-12-08.

## Intent and why

A senior developer reviews dozens of PRs at once across github.com, a GitHub EMU enterprise and one or more GHES instances. Today each PR lives in its own terminal tab: they check out the branch, run tests, have several Claude Code agents review it independently, have another agent merge those reviews, have a final agent give a go/no-go, then post feedback. Tabs stay open for days because the review state exists nowhere else. When the dev pushes fixes, the review restarts from scratch because the earlier findings are lost.

repoman is one app where that work happens. It keeps a durable record of every PR review, runs the review pipeline for the user, and surfaces what needs the user's attention so they never reconstruct state from memory.

## Goals

- One place to watch repos from multiple GitHub sources and see their open PRs.
- A durable per-PR review record: stage results, each reviewer's findings, the unified report, the verdict, what the user sent, and the head commit each was done against.
- Run the review pipeline without a manager agent: orchestration is deterministic code, so tokens go only to the actual reviewing.
- Detect PR lifecycle changes (new commits, replies, merged, closed) on its own and rank PRs by "needs me".
- Re-review after the dev pushes fixes, seeded with the previous review rather than from scratch.
- Every agent run is watchable and takeable-over in herdr.

## Non-goals

- Not a general GitHub client: no issue tracking, no authoring PRs, no repo administration.
- Not multi-user or networked: one user, one machine. The service listens only on a local socket.
- No direct Anthropic API usage. Agents are interactive Claude Code sessions.
- No auto-posting. Nothing is sent to GitHub without the user's explicit action.

## Anti-goals

- Becoming another pile of tabs: if the user has to remember where something was, the design failed.
- Silent token spend: agent runs only start when the user starts them .
- Losing review history when the service, GUI or herdr restarts.

## Constraints

- Rust workspace already scaffolded: `repoman-core` (library), `repoman-cli`, `repoman` (iced GUI), `repoman-mcp` (rmcp stdio server). Work happens on `main`. `AGENTS.md` requires primary logic to live in `repoman-core`.
- Sources: github.com, EMU, GHES. Each source has its own base URL and token. EMU and GHES are never reachable from the same credentials as github.com.
- Agents run through herdr-core (`hc`). herdr-core says agents run interactively, never in one-shot print mode, so they stay watchable and steerable. That rules out `claude -p` with stream-json as the capture mechanism.
- Personal repo, MIT: no work-registry config or work-only dependencies in manifests.

## Approaches considered

1. **Service runs the pipeline itself, agents launched through herdr-core (chosen).** Rust drives the stages; each agent is an interactive Claude Code session started with `hc run --bg`. Findings come back as files, not scraped output.
2. **Embedded terminals inside repoman.** Feels like today's tabs, but needs terminal-emulator work in two UIs and yields screens, not structured findings. Rejected; herdr already is the terminal view.
3. **A manager Claude instance spawns the sub-agents.** Least work, but it is the token cost and opacity the user wants gone. Rejected.

The user chose approach 1 and asked specifically for herdr-core as the session runner.

## Architecture

```
GUI (iced) ─┐
CLI ────────┼── local Unix socket ──▶ repoman service (daemon) ──▶ SQLite
MCP server ─┘                                │
                                             ├─▶ GitHub REST per source
                                             ├─▶ git (clones, worktrees)
                                             └─▶ hc ──▶ Claude Code sessions (visible in herdr)
```

- **`repoman-core`** holds all logic: source/config model, GitHub client, SQLite store and migrations, pipeline engine, the herdr-core adapter, the request/response types the clients and service share.
- **A new daemon crate** (name left to the builder, e.g. `repoman-service`) is a thin host around core: it owns the socket, the poll loop and the running pipelines. It is the only process that writes SQLite.
- **GUI, CLI and MCP crates** are clients. They send requests over the socket and render responses; they hold no state of their own.
- The socket protocol is the builder's call, but it must support server-to-client events so the dashboard updates live.

### Sources and GitHub access

A source has a name, a base URL and a token. github.com, EMU and each GHES instance are separate sources. Repos are added to a source. The service uses the GitHub REST API with per-source tokens (not `gh`), so one code path serves all three with only base URL and token differing. Tokens are stored where the builder judges safest on the platform (OS keychain preferred, never in plain config); the SQLite database must not hold token plaintext.

### Polling

The service polls watched repos on an interval to track: open PRs, draft or ready state, head SHA, new comments/reviews, merged/closed. A change in head SHA or a new reply marks the PR's review record as stale or needing attention. Interval and backoff are the builder's call.

## The review pipeline

```
checkout → local tests → N role reviews (parallel) → synthesis → verification → verdict
                                                                        │
                       user reads, edits, then submits ◀── report + requested changes
```

- Each PR gets its own git worktree so concurrent reviews can't interfere.
- Stages are deterministic code. Local tests run as a normal process (through `hc` so they are viewable). Role reviews, synthesis and verification are each one interactive Claude Code session started with `hc run --bg --outlive-parent --name <pr>-<role> --cwd <worktree> claude "<task>"`. `--outlive-parent` matters: restarting the service must not kill running reviews.
- **Roles are configuration**, not code: name, focus, prompt, model and allowed tools. Defaults are a small set (e.g. correctness, security, tests/maintainability); the user edits them. **`hc` template compatibility is in the MVP (decided by the user).** A role is an `hc` template: a Markdown file with frontmatter (`name`, `description`, `command` including model) and a body of instructions, as in `~/.config/herdr-core/templates/`. repoman reads roles from that directory so existing templates (e.g. `pr-reviewer`) work as roles and roles authored in repoman work with `hc run <template>` elsewhere. repoman-specific settings (the findings-file schema instructions, per-role enabled/disabled for the pipeline) are added by repoman at launch or kept in its own SQLite config, never by requiring extra frontmatter that would break the template for `hc`. Launching a role uses `hc run ... <template> "<task>"`, which combines the template's instructions with repoman's task. The builder decides how roles are selected for the pipeline (e.g. a configured list of template names).
- **Findings return as files.** Each task tells the agent to write a structured JSON file at a path the service chooses and then report its path (`hc send`). The service validates the file against a schema; if invalid, it asks the agent to fix it rather than scraping the screen. The schema (finding: file, line, severity, message, suggestion) is part of core.
- Synthesis reads the role files and writes one unified report; verification reads that and writes a verdict (go/no-go) plus requested changes. Both are also file-based.
- The service learns stage state from `hc` (`hc get`, `hc wait` and status words) and the files. A session in `blocked` (a permission prompt, a question) shows on the dashboard as needing the user.
- The user can attach to any run through `hc attach` or the herdr GUI instead of reconstructing it, and can take over from there. The service must tolerate a run being steered by hand.

### herdr-core contract the adapter relies on

Documented in `hc --skill` (installed at `~/.local/bin/hc`):

- `hc run --bg --outlive-parent --name N --cwd DIR claude "<first task>"` starts an interactive session. Put the task in the launch; a send to a still-booting agent can be dropped. Check `first_message.sent` in the JSON result; if false the task was not delivered, so read the screen before resending.
- `hc get N` returns state (`live` or `finished`) and status (`idle`, `working`, `done`, `blocked`, `error`; plain programs report none). `blocked` means a person is needed. `hc wait N` returns when it stops working or exits. `hc read N --lines K` reads output. `hc send N "text"` types into a session and is refused while it is `blocked`. `hc attach N` is the take-over. `hc kill` then `hc rm` clean up.
- Piped output is JSON except `run`, `exec`, `read` and `file read`. Errors are `{error:{kind,message,hint}}` on stderr with distinct exit codes.
- `hc` wakes its own core on demand. The core is per user session, so the repoman service must run as the user (a launchd user agent or started on demand), never as a system daemon.

### Run completion and failure

A role run is complete when its findings file exists and validates **and** the session status is `done` or `idle`. If the session reaches `done`/`idle` without a valid file, the service sends one fix request naming the schema error; after two failed attempts the stage is marked failed and shown on the dashboard with a link to attach. A stage has a configurable timeout (default 30 minutes) after which it is marked stalled, not killed. A session in `blocked` or `error` is surfaced as needing the user and is never auto-answered. If the user steers or restarts a session by hand, the service keeps trusting only the findings file and the status, not its own assumptions about screen content. *(My call.)*

### Re-review

Each review record is tied to the head SHA it was run against. When the head moves, the PR is flagged "updated since your review". Re-review starts a new pipeline run seeded with the previous report and the commits since, so reviewers check whether prior findings were addressed instead of starting cold. The old run stays in history.

### Human gate and posting

Nothing is posted automatically. The user reads the report and requested changes, edits, then chooses: submit a review (approve, request changes, comment) with inline comment threads or general comments. Posting goes through the GitHub REST API with the source's token.

## Workspace and checkouts *(my calls)*

- repoman keeps its own cache directory with one bare clone per watched repo, and creates a worktree per PR under it. It does not touch the user's existing checkouts.
- Fork PRs are fetched from the base repo via `refs/pull/<n>/head`, so the head repo does not matter.
- Worktrees are removed when the PR is merged or closed, after a grace period; the review record stays.
- Local tests use a per-repo configured command, with `cargo test` auto-detected for Rust repos as the only built-in default, run in the worktree with the user's own toolchain.

## Platforms and polling scale *(my calls)*

macOS and Linux only; Windows is out of scope. Plan for roughly 50 watched repos and a few hundred open PRs. Use REST with ETags and conditional requests, per-source rate-limit tracking, and polling intervals that back off when nothing changes.

## "Needs me" model *(my call)*

Signals, highest first: agent blocked, review ready to send, agent finished with findings, dev replied, PR updated since review. Each item can be marked seen and snoozed until the PR's next change, so the view can reach empty. Seen/snooze state lives in SQLite per PR.

## User-facing behavior

- **Dashboard:** a grid of watched repos with open PR counts, filterable draft / ready / both, default ready. A "needs me" view across all repos is the working view for dozens of PRs: it sorts by what is waiting on the user (agent finished, agent blocked, PR updated, dev replied, review ready to send).
- **Repo view:** a grid of that repo's PRs with review status for each.
- **PR view:** description, review record (stages and results, verdict), the diff, and actions: start or re-run review, attach to a running agent, post feedback.
- **CLI:** same capabilities for scripting and quick checks (add a source, add a repo, list PRs, start a review, show status).
- **MCP:** exposes the same operations as tools so another agent can query review state.

## First slice (MVP direction)

The original story, end to end, before agents: add a source, add repos, see the repo grid with draft/ready filter, open a repo's PR grid, open a PR and read its diff. This requires the daemon, socket protocol, SQLite, GitHub client with multiple sources, and the GUI and CLI over the daemon. The pipeline, polling-driven attention ranking, re-review and posting follow in that order. Each is its own build effort.

## Decided by the user

- Roles are `hc` templates, compatible both ways (MVP).
- Interactive Claude Code through herdr-core is the agent runner; no Anthropic API.
- Deterministic orchestration in Rust, no manager agent.
- A long-running service with SQLite state; GUI and CLI control it.
- Work stays on `main` until MVP.

## My calls (not yet confirmed by the user)

- Unix socket for local IPC; REST API with per-source tokens rather than `gh`.
- Files, not scraped screen output, as the agent-to-service result channel.
- Which template names form the default pipeline, and the default role prompts.
- Default role set and pipeline stage order as drawn above.

## Deferred past MVP *(my calls)*

- Per-repo auto-start rules for reviews. Reviews start only when the user starts them.
- Inline comment threading details: for the first posting version, findings are edited individually and the user chooses which become inline comments versus a summary comment. Relocating findings whose lines moved after a push is later work.
- The daemon is its own binary. The CLI and MCP crates auto-start it if the socket is absent. MVP order: daemon plus CLI first, then the GUI over the same protocol.

## Left to the builder

- Daemon crate name; socket protocol and framing; SQLite schema and migrations; polling intervals.
- Token storage mechanism; how the service is started (launchd, on demand by the first client).
- Diff rendering in iced; GitHub pagination and rate-limit handling.
- Whether the `hc` adapter shells out to the CLI or speaks its socket API (a trait in core should hide this).
