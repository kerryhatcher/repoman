//! `repoman-cli`: a thin command-line front end over the repoman service.

mod args;
mod output;

use std::io::{IsTerminal, Read};
use std::process::ExitCode;

use clap::Parser;
use repoman_core::client::{Client, ClientError, connect_or_start};
use repoman_core::gor_login;
use repoman_core::paths::Paths;
use repoman_core::secrets::Token;

use args::{Cli, Command, PrCommand, RepoCommand, ServiceCommand, SourceCommand};
use repoman_core::model::{DraftFilter, total_open};

/// Why a command failed, which decides the exit code.
enum Failure {
    /// Exit 1: the service answered with an error.
    Api(String),
    /// Exit 2: bad input that clap cannot catch.
    Usage(String),
    /// Exit 3: the service could not be reached or started.
    Unreachable(String),
}

impl From<ClientError> for Failure {
    fn from(e: ClientError) -> Failure {
        match e {
            ClientError::Api(e) => Failure::Api(e.message),
            other => Failure::Unreachable(other.to_string()),
        }
    }
}

impl Failure {
    fn code(&self) -> u8 {
        match self {
            Failure::Api(_) => 1,
            Failure::Usage(_) => 2,
            Failure::Unreachable(_) => 3,
        }
    }

    fn message(&self) -> &str {
        match self {
            Failure::Api(m) | Failure::Usage(m) | Failure::Unreachable(m) => m,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: could not start the async runtime: {e}");
            return ExitCode::from(3);
        }
    };
    match runtime.block_on(run(cli)) {
        Ok(out) => {
            // A raw diff already ends in a newline; add one only where missing.
            if out.ends_with('\n') {
                print!("{out}");
            } else {
                println!("{out}");
            }
            ExitCode::SUCCESS
        }
        Err(f) => {
            eprintln!("error: {}", f.message());
            ExitCode::from(f.code())
        }
    }
}

/// Reads a token from stdin when it is piped, or prompts for it on a terminal.
fn read_token(name: &str) -> Result<Token, Failure> {
    let raw = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("Token for {name}: "))
            .map_err(|e| Failure::Usage(format!("could not read the token: {e}")))?
    } else {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| Failure::Usage(format!("could not read the token from stdin: {e}")))?;
        s
    };
    let token = raw.trim();
    if token.is_empty() {
        return Err(Failure::Usage("the token is empty".into()));
    }
    Ok(Token::new(token))
}

/// Reads gor's stored token for `host`, or explains how to create one.
async fn gor_token(host: &str) -> Result<Token, Failure> {
    gor_login::token_for(host)
        .await
        .map_err(|e| Failure::Usage(e.to_string()))?
        .ok_or_else(|| {
            Failure::Usage(format!(
                "gor has no login for {host}; run: gor auth login --hostname {host}"
            ))
        })
}

async fn gor_logins(json: bool) -> Result<String, Failure> {
    let logins = gor_login::stored_logins()
        .await
        .map_err(|e| Failure::Usage(e.to_string()))?;
    Ok(if json {
        output::json(&logins)
    } else if logins.is_empty() {
        "no gor logins found; run: gor auth login --hostname <host>".to_owned()
    } else {
        output::gor_logins_table(&logins)
    })
}

async fn run(cli: Cli) -> Result<String, Failure> {
    let paths = Paths::from_env().map_err(|e| Failure::Unreachable(e.to_string()))?;
    let json = cli.json;
    // Listing gor's logins is local; it must not start a service.
    if let Command::Source(SourceCommand::GorLogins) = cli.command {
        return gor_logins(json).await;
    }
    // Read the token before starting the service, so a bad stdin fails fast.
    // `set-token --from-gor` needs the source's URL, so it reads in `source`.
    let token = match &cli.command {
        Command::Source(SourceCommand::Add(a)) => Some(match &a.gor_host {
            Some(host) => gor_token(host).await?,
            None => read_token(&a.name)?,
        }),
        Command::Source(SourceCommand::SetToken {
            gor_host: Some(host),
            ..
        }) => Some(gor_token(host).await?),
        Command::Source(SourceCommand::SetToken { from_gor: true, .. }) => None,
        Command::Source(SourceCommand::SetToken { name, .. }) => Some(read_token(name)?),
        _ => None,
    };
    // Stopping must not start a service just to stop it.
    if let Command::Service(ServiceCommand::Stop) = cli.command {
        return service_stop(&paths, json).await;
    }
    let client = connect_or_start(&paths).await?;
    match cli.command {
        Command::Source(cmd) => source(&client, cmd, token, json).await,
        Command::Repo(cmd) => repo(&client, cmd, json).await,
        Command::Pr(cmd) => pr(&client, cmd, json).await,
        Command::Refresh { source, full_name } => {
            let repo_id = match (source, full_name) {
                (Some(s), Some(n)) => Some(client.find_repo(&s, &n).await?.id),
                _ => None,
            };
            client.refresh(repo_id).await?;
            Ok(done(json, "refresh requested".into()))
        }
        Command::Status => status(&client, &paths, json).await,
        Command::Service(ServiceCommand::Stop) => unreachable!("handled above"),
    }
}

async fn pr(client: &Client, cmd: PrCommand, json: bool) -> Result<String, Failure> {
    match cmd {
        PrCommand::List {
            source,
            full_name,
            filter,
        } => {
            let r = client.find_repo(&source, &full_name).await?;
            let prs = client.prs(r.id, filter).await?;
            Ok(if json {
                output::json(&prs)
            } else {
                output::prs_table(&prs)
            })
        }
        PrCommand::Show {
            source,
            full_name,
            number,
        } => {
            let r = client.find_repo(&source, &full_name).await?;
            let p = client.pr(r.id, number).await?;
            Ok(if json {
                output::json(&p)
            } else {
                output::pr_detail(&p)
            })
        }
        PrCommand::Diff {
            source,
            full_name,
            number,
        } => {
            let r = client.find_repo(&source, &full_name).await?;
            Ok(client.diff(r.id, number).await?)
        }
    }
}

async fn status(client: &Client, paths: &Paths, json: bool) -> Result<String, Failure> {
    let version = client.ping().await?;
    let sources = client.sources().await?;
    let repos = client.repos().await?;
    let open = total_open(&repos, DraftFilter::Ready);
    let socket = paths.socket.display().to_string();
    Ok(if json {
        output::json(&serde_json::json!({
            "version": version,
            "socket": socket,
            "sources": sources.len(),
            "repos": repos.len(),
            "open_prs_ready": open,
        }))
    } else {
        format!(
            "repoman-service {version} at {socket}\n{} sources, {} repos, {open} open PRs (ready)",
            sources.len(),
            repos.len()
        )
    })
}

async fn service_stop(paths: &Paths, json: bool) -> Result<String, Failure> {
    let client = Client::new(paths);
    match client.ping().await {
        Err(ClientError::NotRunning) => {
            return Ok(done(json, "repoman-service is not running".into()));
        }
        other => {
            other?;
        }
    }
    client.shutdown().await?;
    Ok(done(json, "repoman-service stopped".into()))
}

async fn source(
    client: &Client,
    cmd: SourceCommand,
    token: Option<Token>,
    json: bool,
) -> Result<String, Failure> {
    match cmd {
        SourceCommand::Add(a) => {
            let token = token.expect("token read for source add");
            // `--gor-host` fills in what the flags left out; `--api-url` still wins.
            let (kind, host, derived_url) = match (&a.gor_host, a.kind) {
                (Some(h), _) => {
                    let p = gor_login::source_params(h);
                    (p.kind, p.host, p.api_url)
                }
                (None, Some(kind)) => (kind, a.host, None),
                (None, None) => unreachable!("clap requires --kind without --gor-host"),
            };
            let api_url = a.api_url.or(derived_url);
            let s = client
                .add_source(a.name, kind, host, api_url, token)
                .await?;
            Ok(if json {
                output::json(&s)
            } else {
                format!(
                    "added source {} ({}) as {}",
                    s.name,
                    s.kind,
                    s.login.as_deref().unwrap_or("-")
                )
            })
        }
        SourceCommand::SetToken { name, from_gor, .. } => {
            let token = match token {
                Some(token) => token,
                None => {
                    debug_assert!(from_gor);
                    let host = gor_host_of(client, &name).await?;
                    gor_token(&host).await?
                }
            };
            client.set_token(name.clone(), token).await?;
            Ok(done(json, format!("updated token for {name}")))
        }
        SourceCommand::GorLogins => unreachable!("handled before connecting"),
        SourceCommand::List => {
            let sources = client.sources().await?;
            Ok(if json {
                output::json(&sources)
            } else {
                output::sources_table(&sources)
            })
        }
        SourceCommand::Remove { name } => {
            client.remove_source(name.clone()).await?;
            Ok(done(json, format!("removed source {name}")))
        }
    }
}

/// The gor host that holds the token for source `name`, from its API URL.
async fn gor_host_of(client: &Client, name: &str) -> Result<String, Failure> {
    let sources = client.sources().await?;
    let source = sources
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| Failure::Api(format!("no source named {name}")))?;
    gor_login::host_for_api_url(&source.api_url).ok_or_else(|| {
        Failure::Usage(format!(
            "cannot tell which gor host matches {}; pass --gor-host <host>",
            source.api_url
        ))
    })
}

async fn repo(client: &Client, cmd: RepoCommand, json: bool) -> Result<String, Failure> {
    match cmd {
        RepoCommand::Add { source, full_name } => {
            let r = client.add_repo(source, full_name).await?;
            Ok(if json {
                output::json(&r)
            } else {
                format!("watching {} {}", r.source_name, r.full_name())
            })
        }
        RepoCommand::List { filter } => {
            let repos = client.repos().await?;
            Ok(if json {
                output::json(&repos)
            } else {
                output::repos_table(&repos, filter)
            })
        }
        RepoCommand::Remove { source, full_name } => {
            let r = client.find_repo(&source, &full_name).await?;
            client.remove_repo(r.id).await?;
            Ok(done(json, format!("stopped watching {source} {full_name}")))
        }
    }
}

/// The reply for a command with no payload.
fn done(json: bool, message: String) -> String {
    if json {
        output::json(&serde_json::json!({ "ok": true }))
    } else {
        message
    }
}
