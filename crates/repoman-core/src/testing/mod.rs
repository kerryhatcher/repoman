//! Test fixtures shared by core tests and, via the `test-support` feature, other crates.

use serde_json::{Value, json};

/// A GitHub user object.
pub fn user_json(login: &str) -> Value {
    json!({ "login": login, "id": 1, "type": "User" })
}

/// A GitHub repository object with default branch `main`.
pub fn repo_json(owner: &str, name: &str) -> Value {
    json!({
        "name": name,
        "full_name": format!("{owner}/{name}"),
        "owner": { "login": owner },
        "default_branch": "main",
        "private": false,
        "html_url": format!("https://github.com/{owner}/{name}"),
    })
}

/// A GitHub pull request object in the shape of the REST API.
pub fn pull_json(number: u64, title: &str, draft: bool, head_sha: &str) -> Value {
    json!({
        "number": number,
        "title": title,
        "user": { "login": "octo" },
        "state": "open",
        "draft": draft,
        "head": { "sha": head_sha, "ref": "feature" },
        "base": { "ref": "main" },
        "body": null,
        "html_url": format!("https://github.com/acme/widgets/pull/{number}"),
        "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-02T00:00:00Z",
        "closed_at": null,
        "merged_at": null,
    })
}
