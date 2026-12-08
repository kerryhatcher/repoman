//! Table and JSON rendering.

use repoman_core::gor_login::GorLogin;
use repoman_core::model::{DraftFilter, PrState, PullRequest, Repo, RepoSummary, Source};

/// Renders `rows` under `header` as left-aligned columns padded to the widest cell.
pub fn table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let last = cells.len().saturating_sub(1);
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i == last {
                out.push_str(cell);
            } else {
                out.push_str(&format!("{cell:<w$}  ", w = widths[i]));
            }
        }
        out.trim_end().to_string()
    };
    let mut lines = vec![line(header.to_vec())];
    lines.extend(
        rows.iter()
            .map(|r| line(r.iter().map(String::as_str).collect())),
    );
    lines.join("\n")
}

pub fn sources_table(sources: &[Source]) -> String {
    let rows: Vec<Vec<String>> = sources
        .iter()
        .map(|s| {
            vec![
                s.name.clone(),
                s.kind.to_string(),
                s.api_url.to_string(),
                s.login.clone().unwrap_or_else(|| "-".into()),
            ]
        })
        .collect();
    table(&["NAME", "KIND", "API_URL", "LOGIN"], &rows)
}

pub fn gor_logins_table(logins: &[GorLogin]) -> String {
    let rows: Vec<Vec<String>> = logins
        .iter()
        .map(|l| {
            vec![
                l.host.clone(),
                l.user.clone().unwrap_or_else(|| "-".into()),
                l.suggested_name(),
            ]
        })
        .collect();
    table(&["HOST", "USER", "SUGGESTED_NAME"], &rows)
}

pub fn repos_table(repos: &[RepoSummary], filter: DraftFilter) -> String {
    let rows: Vec<Vec<String>> = repos
        .iter()
        .map(|s| {
            vec![
                s.repo.source_name.clone(),
                s.repo.full_name(),
                s.open_count(filter).to_string(),
                last_polled(&s.repo),
                s.repo.last_error.clone().unwrap_or_default(),
            ]
        })
        .collect();
    table(&["SOURCE", "REPO", "OPEN", "LAST_POLLED", "ERROR"], &rows)
}

pub fn prs_table(prs: &[PullRequest]) -> String {
    let rows: Vec<Vec<String>> = prs
        .iter()
        .map(|p| {
            vec![
                format!("#{}", p.number),
                p.title.clone(),
                p.author.clone(),
                if p.draft { "yes" } else { "no" }.to_string(),
                sha7(&p.head_sha).to_string(),
                p.updated_at.format("%Y-%m-%d %H:%M:%S").to_string(),
            ]
        })
        .collect();
    table(
        &["#NUM", "TITLE", "AUTHOR", "DRAFT", "HEAD", "UPDATED"],
        &rows,
    )
}

/// The title line, details, a blank line and the body of one pull request.
pub fn pr_detail(p: &PullRequest) -> String {
    let state = match p.state {
        PrState::Open => "open",
        PrState::Closed => "closed",
        PrState::Merged => "merged",
    };
    format!(
        "#{} {}\nauthor: {}\nstate: {}\ndraft: {}\n{} -> {} @ {}\n{}\n\n{}",
        p.number,
        p.title,
        p.author,
        state,
        p.draft,
        p.head_ref,
        p.base_ref,
        sha7(&p.head_sha),
        p.html_url,
        p.body.as_deref().unwrap_or("")
    )
}

/// The first 7 characters of a commit SHA.
fn sha7(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn last_polled(repo: &Repo) -> String {
    repo.last_polled_at
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".into())
}

/// Pretty JSON for any serializable response.
pub fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).expect("responses serialize to JSON")
}
