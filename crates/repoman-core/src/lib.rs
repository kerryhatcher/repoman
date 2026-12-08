//! Core library for repoman.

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
