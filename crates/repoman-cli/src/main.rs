//! `repoman-cli`: a thin command-line front end over the repoman service.

mod args;
mod output;

use std::io::{IsTerminal, Read};
use std::process::ExitCode;

use clap::Parser;
use repoman_core::client::{Client, ClientError, connect_or_start};
use repoman_core::paths::Paths;
use repoman_core::secrets::Token;

use args::{Cli, Command, RepoCommand, SourceCommand};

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
            println!("{out}");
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

async fn run(cli: Cli) -> Result<String, Failure> {
    let paths = Paths::from_env().map_err(|e| Failure::Unreachable(e.to_string()))?;
    let json = cli.json;
    // Read the token before starting the service, so a bad stdin fails fast.
    let token = match &cli.command {
        Command::Source(SourceCommand::Add(a)) => Some(read_token(&a.name)?),
        Command::Source(SourceCommand::SetToken { name }) => Some(read_token(name)?),
        _ => None,
    };
    let client = connect_or_start(&paths).await?;
    match cli.command {
        Command::Source(cmd) => source(&client, cmd, token, json).await,
        Command::Repo(cmd) => repo(&client, cmd, json).await,
    }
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
            let s = client
                .add_source(a.name, a.kind, a.host, a.api_url, token)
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
        SourceCommand::SetToken { name } => {
            let token = token.expect("token read for set-token");
            client.set_token(name.clone(), token).await?;
            Ok(done(json, format!("updated token for {name}")))
        }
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
