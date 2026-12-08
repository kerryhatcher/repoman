//! End-to-end tests: the real `repoman-cli` binary against an in-process daemon.

use assert_cmd::Command;
use repoman_core::model::Source;
use repoman_core::secrets::TokenStore;
use repoman_core::testing::{SEED_DIFF, TestDaemon, user_json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, ResponseTemplate};

/// Output of one CLI run.
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs `repoman-cli` against `home` on a blocking thread.
async fn cli(home: &std::path::Path, args: &[&str], stdin: Option<&str>) -> Run {
    cli_with_gor(home, None, args, stdin).await
}

/// Like [`cli`], with gor's config directory redirected into `gor_home`.
async fn cli_with_gor(
    home: &std::path::Path,
    gor_home: Option<&std::path::Path>,
    args: &[&str],
    stdin: Option<&str>,
) -> Run {
    let home = home.to_path_buf();
    let gor_home = gor_home.map(std::path::Path::to_path_buf);
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let stdin = stdin.map(str::to_string);
    tokio::task::spawn_blocking(move || {
        let mut cmd = Command::cargo_bin("repoman-cli").unwrap();
        cmd.env("REPOMAN_HOME", &home).args(&args);
        if let Some(gor_home) = gor_home {
            cmd.env("HOME", &gor_home)
                .env("XDG_CONFIG_HOME", gor_home.join(".config"));
        }
        cmd.write_stdin(stdin.unwrap_or_default());
        let out = cmd.output().unwrap();
        Run {
            code: out.status.code().unwrap(),
            stdout: String::from_utf8(out.stdout).unwrap(),
            stderr: String::from_utf8(out.stderr).unwrap(),
        }
    })
    .await
    .unwrap()
}

/// A fake home holding a `gor` login for `fake.invalid`, in both places gor
/// looks for its config (`~/Library/Application Support` and `~/.config`).
fn gor_home() -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("gor").tempdir().unwrap();
    let hosts = "hosts:\n  fake.invalid:\n    token: gor-secret\n    user: octo\n  nouser.invalid:\n    token: other-secret\n";
    for cfg in [
        dir.path().join("Library/Application Support"),
        dir.path().join(".config"),
    ] {
        std::fs::create_dir_all(cfg.join("gor")).unwrap();
        std::fs::write(cfg.join("gor/hosts.yml"), hosts).unwrap();
    }
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn source_add_reads_token_from_stdin() {
    let d = TestDaemon::start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
        .mount(&d.github)
        .await;
    let uri = d.github.uri();
    let r = cli(
        d.home(),
        &["source", "add", "gh", "--kind", "github", "--api-url", &uri],
        Some("tok\n"),
    )
    .await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(
        r.stdout.contains("added source gh (github) as octo"),
        "{}",
        r.stdout
    );
    let stored = d.tokens.get("gh").unwrap().unwrap();
    assert_eq!(stored.expose(), "tok");
}

#[tokio::test(flavor = "multi_thread")]
async fn source_list_json_is_machine_readable() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["--json", "source", "list"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let sources: Vec<Source> = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].name, "gh");
}

#[tokio::test(flavor = "multi_thread")]
async fn source_list_table_has_header() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["source", "list"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let mut lines = r.stdout.lines();
    let header: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
    assert_eq!(header, ["NAME", "KIND", "API_URL", "LOGIN"]);
    let row: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
    assert_eq!(row[0], "gh");
    assert_eq!(row[1], "github");
    assert_eq!(row[3], "octo");
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_list_defaults_to_ready_counts() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let open_of = |stdout: &str| -> String {
        let line = stdout
            .lines()
            .find(|l| l.contains("acme/widgets"))
            .expect("row")
            .to_string();
        line.split_whitespace().nth(2).unwrap().to_string()
    };
    let r = cli(d.home(), &["repo", "list"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let header: Vec<&str> = r
        .stdout
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(header, ["SOURCE", "REPO", "OPEN", "LAST_POLLED", "ERROR"]);
    assert_eq!(open_of(&r.stdout), "2");
    let r = cli(d.home(), &["repo", "list", "--filter", "both"], None).await;
    assert_eq!(open_of(&r.stdout), "3");
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_add_and_remove_round_trip() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["repo", "remove", "gh", "acme/widgets"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(d.client().repos().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn set_token_replaces_stored_token() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["source", "set-token", "gh"], Some("new\n")).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert_eq!(d.tokens.get("gh").unwrap().unwrap().expose(), "new");
}

#[tokio::test(flavor = "multi_thread")]
async fn api_error_exits_1_with_message() {
    let d = TestDaemon::start().await;
    let r = cli(d.home(), &["repo", "add", "nope", "a/b"], None).await;
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("error:"), "{}", r.stderr);
    assert!(r.stderr.contains("nope"), "{}", r.stderr);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_kind_is_usage_error() {
    let d = TestDaemon::start().await;
    let r = cli(
        d.home(),
        &["source", "add", "x", "--kind", "gitlab"],
        Some("t\n"),
    )
    .await;
    assert_eq!(r.code, 2);
}

#[test]
fn unreachable_daemon_exits_3() {
    let home = tempfile::Builder::new().prefix("rm").tempdir().unwrap();
    let out = Command::cargo_bin("repoman-cli")
        .unwrap()
        .env("REPOMAN_HOME", home.path())
        .env("REPOMAN_SERVICE_BIN", "/nonexistent")
        .args(["source", "list"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("error:"));
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_list_hides_drafts_by_default() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["pr", "list", "gh", "acme/widgets"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(r.stdout.contains("Add widgets"), "{}", r.stdout);
    assert!(r.stdout.contains("Fix bolts"), "{}", r.stdout);
    assert!(!r.stdout.contains("WIP: gears"), "{}", r.stdout);
    let header: Vec<&str> = r
        .stdout
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    assert_eq!(
        header,
        ["#NUM", "TITLE", "AUTHOR", "DRAFT", "HEAD", "UPDATED"]
    );
    let r = cli(
        d.home(),
        &["pr", "list", "gh", "acme/widgets", "--filter", "both"],
        None,
    )
    .await;
    assert!(r.stdout.contains("WIP: gears"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_list_accepts_any_repo_casing() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["pr", "list", "gh", "ACME/Widgets"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(r.stdout.contains("Add widgets"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_show_prints_details() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["pr", "show", "gh", "acme/widgets", "1"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let first = r.stdout.lines().next().unwrap();
    assert_eq!(first, "#1 Add widgets");
    assert!(
        r.stdout.contains("https://github.com/acme/widgets/pull/1"),
        "{}",
        r.stdout
    );
    assert!(r.stdout.contains("author:"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_diff_prints_raw_diff() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["pr", "diff", "gh", "acme/widgets", "1"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert_eq!(r.stdout, SEED_DIFF);
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_diff_too_large_exits_1_naming_url() {
    let d = TestDaemon::start().await;
    d.seed().await;
    Mock::given(method("GET"))
        .and(path("/repos/acme/widgets/pulls/1"))
        .and(header("accept", "application/vnd.github.diff"))
        .respond_with(ResponseTemplate::new(406))
        .mount(&d.github)
        .await;
    let r = cli(d.home(), &["pr", "diff", "gh", "acme/widgets", "1"], None).await;
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("too large"), "{}", r.stderr);
    assert!(
        r.stderr.contains("https://github.com/acme/widgets/pull/1"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_succeeds() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["refresh"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let r = cli(d.home(), &["refresh", "gh", "acme/widgets"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
}

#[tokio::test(flavor = "multi_thread")]
async fn status_reports_counts() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let r = cli(d.home(), &["status"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    let mut lines = r.stdout.lines();
    let first = lines.next().unwrap();
    assert!(first.starts_with("repoman-service "), "{first}");
    assert!(
        first.contains(&d.paths.socket.display().to_string()),
        "{first}"
    );
    assert_eq!(
        lines.next().unwrap(),
        "1 sources, 1 repos, 2 open PRs (ready)"
    );
}

#[test]
fn service_stop_when_not_running_is_ok() {
    let home = tempfile::Builder::new().prefix("rm").tempdir().unwrap();
    let out = Command::cargo_bin("repoman-cli")
        .unwrap()
        .env("REPOMAN_HOME", home.path())
        .env("REPOMAN_SERVICE_BIN", "/nonexistent")
        .args(["service", "stop"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("not running"));
}

#[tokio::test(flavor = "multi_thread")]
async fn gor_logins_lists_hosts_without_tokens() {
    let d = TestDaemon::start().await;
    let g = gor_home();
    let r = cli_with_gor(d.home(), Some(g.path()), &["source", "gor-logins"], None).await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(r.stdout.contains("fake.invalid"), "{}", r.stdout);
    assert!(r.stdout.contains("octo"), "{}", r.stdout);
    assert!(r.stdout.contains("fake-invalid"), "{}", r.stdout);
    assert!(!r.stdout.contains("gor-secret"), "{}", r.stdout);

    let r = cli_with_gor(
        d.home(),
        Some(g.path()),
        &["--json", "source", "gor-logins"],
        None,
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2, "{}", r.stdout);
    assert!(!r.stdout.contains("secret"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn gor_logins_with_none_says_how_to_log_in() {
    let d = TestDaemon::start().await;
    let empty = tempfile::Builder::new().prefix("gor").tempdir().unwrap();
    let r = cli_with_gor(
        d.home(),
        Some(empty.path()),
        &["source", "gor-logins"],
        None,
    )
    .await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(r.stdout.contains("gor auth login"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn source_add_with_gor_host_uses_gors_token() {
    let d = TestDaemon::start().await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .and(header("authorization", "Bearer gor-secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(user_json("octo")))
        .mount(&d.github)
        .await;
    let g = gor_home();
    let uri = d.github.uri();
    let r = cli_with_gor(
        d.home(),
        Some(g.path()),
        &[
            "source",
            "add",
            "work",
            "--gor-host",
            "fake.invalid",
            "--api-url",
            &uri,
        ],
        None,
    )
    .await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert!(
        r.stdout.contains("added source work (ghes) as octo"),
        "{}",
        r.stdout
    );
    assert_eq!(
        d.tokens.get("work").unwrap().unwrap().expose(),
        "gor-secret"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn source_add_with_unknown_gor_host_names_the_fix() {
    let d = TestDaemon::start().await;
    let g = gor_home();
    let r = cli_with_gor(
        d.home(),
        Some(g.path()),
        &["source", "add", "x", "--gor-host", "missing.invalid"],
        None,
    )
    .await;
    assert_eq!(r.code, 2);
    assert!(
        r.stderr
            .contains("gor auth login --hostname missing.invalid"),
        "{}",
        r.stderr
    );
    assert!(d.client().sources().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn gor_host_conflicts_with_kind_and_host() {
    let d = TestDaemon::start().await;
    for extra in [["--kind", "github"], ["--host", "a.invalid"]] {
        let mut args = vec!["source", "add", "x", "--gor-host", "fake.invalid"];
        args.extend(extra);
        let r = cli(d.home(), &args, None).await;
        assert_eq!(r.code, 2, "{extra:?}: {}", r.stderr);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_token_with_gor_host_replaces_stored_token() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let g = gor_home();
    let r = cli_with_gor(
        d.home(),
        Some(g.path()),
        &["source", "set-token", "gh", "--gor-host", "nouser.invalid"],
        None,
    )
    .await;
    assert_eq!(r.code, 0, "stderr: {}", r.stderr);
    assert_eq!(
        d.tokens.get("gh").unwrap().unwrap().expose(),
        "other-secret"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn set_token_from_gor_needs_a_recognisable_url() {
    let d = TestDaemon::start().await;
    d.seed().await;
    let g = gor_home();
    let r = cli_with_gor(
        d.home(),
        Some(g.path()),
        &["source", "set-token", "gh", "--from-gor"],
        None,
    )
    .await;
    assert_eq!(r.code, 2, "stderr: {}", r.stderr);
    assert!(r.stderr.contains("--gor-host"), "{}", r.stderr);
}
