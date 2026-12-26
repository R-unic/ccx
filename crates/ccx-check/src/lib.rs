//! Test tools for agents (docs/design/agent-tools.md): failed tests run again alone, and `ccx check`, which tests what
//! the uncommitted files can affect. Cargo only.

pub mod check;
pub mod command;
pub mod exec;
pub mod history;
pub mod output;
pub mod rerun;
pub mod workspace;

/// `n` as `1st`, `2nd`, `3rd`, `4th`.
pub fn ordinal(n: u64) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// `1 test`, `2 tests`.
pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_for_numbers() {
        assert_eq!([1, 2, 3, 4, 11, 12, 21].map(super::ordinal), ["1st", "2nd", "3rd", "4th", "11th", "12th", "21st"]);
        assert_eq!((super::plural(1, "test"), super::plural(3, "test")), ("1 test".into(), "3 tests".into()));
    }
}
