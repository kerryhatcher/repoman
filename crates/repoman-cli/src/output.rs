//! Table and JSON rendering.

use repoman_core::model::{DraftFilter, Repo, RepoSummary, Source};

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

fn last_polled(repo: &Repo) -> String {
    repo.last_polled_at
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".into())
}

/// Pretty JSON for any serializable response.
pub fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).expect("responses serialize to JSON")
}
