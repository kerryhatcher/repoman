//! Core library for repoman.

pub mod client;
pub mod daemon;
pub mod diff;
pub mod github;
pub mod gor_login;
pub mod model;
pub mod paths;
pub mod poller;
pub mod protocol;
pub mod secrets;
pub mod server;
pub mod service;
pub mod store;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// Returns the greeting shown by the CLI.
pub fn greeting() -> &'static str {
    "repoman"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greets() {
        assert_eq!(greeting(), "repoman");
    }
}
