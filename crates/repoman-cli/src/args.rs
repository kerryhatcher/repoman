//! Command-line argument types.

use clap::{Args, Parser, Subcommand};
use repoman_core::model::{DraftFilter, SourceKind};

/// Manage the sources and repositories repoman watches.
#[derive(Debug, Parser)]
#[command(name = "repoman-cli", version, about)]
pub struct Cli {
    /// Print the response as pretty JSON instead of a table.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Manage GitHub sources.
    #[command(subcommand)]
    Source(SourceCommand),
    /// Manage watched repositories.
    #[command(subcommand)]
    Repo(RepoCommand),
    /// List and inspect pull requests.
    #[command(subcommand)]
    Pr(PrCommand),
    /// Poll now: every watched repo, or just one.
    Refresh {
        /// Both or neither of source and repo must be given.
        #[arg(requires = "full_name")]
        source: Option<String>,
        #[arg(requires = "source")]
        full_name: Option<String>,
    },
    /// Show the service version, socket and counts.
    Status,
    /// Control the repoman service.
    #[command(subcommand)]
    Service(ServiceCommand),
}

#[derive(Debug, Subcommand)]
pub enum PrCommand {
    /// List open pull requests of a watched repository.
    List {
        source: String,
        full_name: String,
        #[arg(long, default_value_t = DraftFilter::Ready)]
        filter: DraftFilter,
    },
    /// Show one pull request.
    Show {
        source: String,
        full_name: String,
        number: u64,
    },
    /// Print the unified diff of one pull request.
    Diff {
        source: String,
        full_name: String,
        number: u64,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServiceCommand {
    /// Stop the service. Does nothing if it is not running.
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum SourceCommand {
    /// Add a source. The token is read from stdin, prompted for on a terminal,
    /// or taken from a `gor auth login` with `--gor-host`.
    Add(AddSource),
    /// Replace a source's token. The token is read like `source add`, or taken
    /// from a `gor auth login` with `--from-gor` or `--gor-host`.
    SetToken {
        name: String,
        /// Take the token from gor's login for this source's host.
        #[arg(long, conflicts_with = "gor_host")]
        from_gor: bool,
        /// Take the token from gor's login for this host.
        #[arg(long)]
        gor_host: Option<String>,
    },
    /// List the logins stored by `gor auth login` that a source can reuse.
    GorLogins,
    /// List sources.
    List,
    /// Remove a source and its watched repos.
    Remove { name: String },
}

#[derive(Debug, Args)]
pub struct AddSource {
    pub name: String,
    /// Required unless `--gor-host` is given, which derives it from the host.
    #[arg(
        long,
        required_unless_present = "gor_host",
        conflicts_with = "gor_host"
    )]
    pub kind: Option<SourceKind>,
    /// Use gor's stored login for this host as the token, and derive the kind
    /// and host from it. See `source gor-logins`.
    #[arg(long, conflicts_with = "host")]
    pub gor_host: Option<String>,
    /// Host of a GitHub Enterprise Server (`ghes` only; for an EMU data-residency
    /// host, pass `--api-url`).
    #[arg(long)]
    pub host: Option<String>,
    /// Explicit REST API base URL, overriding the one derived from the kind and host.
    #[arg(long)]
    pub api_url: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum RepoCommand {
    /// Watch a repository.
    Add { source: String, full_name: String },
    /// List watched repositories with their open PR counts.
    List {
        #[arg(long, default_value_t = DraftFilter::Ready)]
        filter: DraftFilter,
    },
    /// Stop watching a repository.
    Remove { source: String, full_name: String },
}
