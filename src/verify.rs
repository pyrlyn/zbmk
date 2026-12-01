//! Output verification: decides whether one run produced the expected exit code, stdout and
//! stderr. A wrong answer is a failure, not a slow success.

use crate::config::{Expect, MatchMode};
use crate::measure::Measurement;

/// True when `actual` matches `expected` under `mode`.
pub fn matches(mode: MatchMode, expected: &str, actual: &str) -> bool {
    match mode {
        MatchMode::Exact => actual == expected,
        MatchMode::Trimmed => actual.trim() == expected.trim(),
        MatchMode::Contains => actual.contains(expected),
        MatchMode::LastToken => actual.split_whitespace().last() == Some(expected.trim()),
    }
}

/// Checks one run against `expect`; the error says what differed.
pub fn check(expect: &Expect, run: &Measurement) -> Result<(), String> {
    if run.timed_out {
        return Err("timed out".to_owned());
    }
    if let Some(signal) = run.signal {
        return Err(format!("killed by signal {signal}"));
    }
    if run.exit_code != Some(expect.exit_code) {
        return Err(format!(
            "exit code {} (expected {}); stderr: {}",
            run.exit_code
                .map_or_else(|| "unknown".to_owned(), |code| code.to_string()),
            expect.exit_code,
            excerpt(&run.stderr)
        ));
    }
    if let Some(expected) = &expect.stdout
        && !matches(expect.mode, expected, &run.stdout)
    {
        return Err(format!(
            "stdout mismatch ({:?}): expected {:?}, got {:?}",
            expect.mode,
            expected,
            excerpt(&run.stdout)
        ));
    }
    if let Some(expected) = &expect.stderr
        && !matches(expect.mode, expected, &run.stderr)
    {
        return Err(format!(
            "stderr mismatch ({:?}): expected {:?}, got {:?}",
            expect.mode,
            expected,
            excerpt(&run.stderr)
        ));
    }
    Ok(())
}

/// Longest output quoted in an error message.
const EXCERPT_CHARS: usize = 200;

fn excerpt(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= EXCERPT_CHARS {
        trimmed.to_owned()
    } else {
        let head: String = trimmed.chars().take(EXCERPT_CHARS).collect();
        format!("{head}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(stdout: &str, stderr: &str, exit_code: i32) -> Measurement {
        Measurement {
            exit_code: Some(exit_code),
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
            ..Measurement::default()
        }
    }

    fn expect_stdout(stdout: &str, mode: MatchMode) -> Expect {
        Expect {
            stdout: Some(stdout.to_owned()),
            mode,
            ..Expect::default()
        }
    }

    #[test]
    fn exact_mode_is_byte_for_byte() {
        assert!(matches(MatchMode::Exact, "42\n", "42\n"));
        assert!(!matches(MatchMode::Exact, "42", "42\n"));
    }

    #[test]
    fn trimmed_mode_ignores_surrounding_whitespace() {
        assert!(matches(MatchMode::Trimmed, "42", "  42\n"));
        assert!(!matches(MatchMode::Trimmed, "42", "4 2"));
    }

    #[test]
    fn contains_mode_finds_a_substring() {
        assert!(matches(MatchMode::Contains, "ok", "all ok here"));
        assert!(!matches(MatchMode::Contains, "ok", "fail"));
    }

    #[test]
    fn last_token_mode_accepts_decorated_results() {
        assert!(matches(MatchMode::LastToken, "6765", "Result: 6765\n"));
        assert!(matches(MatchMode::LastToken, "6765", "6765"));
        assert!(!matches(MatchMode::LastToken, "6765", "6765 extra"));
        assert!(!matches(MatchMode::LastToken, "6765", ""));
    }

    #[test]
    fn matching_run_passes() {
        let expect = expect_stdout("6765", MatchMode::LastToken);
        assert!(check(&expect, &run("Result: 6765\n", "", 0)).is_ok());
    }

    #[test]
    fn wrong_stdout_fails() {
        let expect = expect_stdout("6765", MatchMode::Trimmed);
        let err = check(&expect, &run("6766\n", "", 0)).unwrap_err();
        assert!(err.contains("stdout mismatch"), "{err}");
    }

    #[test]
    fn wrong_exit_code_fails_even_with_correct_stdout() {
        let expect = expect_stdout("1", MatchMode::Trimmed);
        let err = check(&expect, &run("1", "trap", 1)).unwrap_err();
        assert!(err.contains("exit code 1"), "{err}");
    }

    #[test]
    fn stderr_is_checked_when_expected() {
        let expect = Expect {
            stderr: Some("warn".into()),
            mode: MatchMode::Contains,
            ..Expect::default()
        };
        assert!(check(&expect, &run("", "an error", 0)).is_err());
        assert!(check(&expect, &run("", "warn: x", 0)).is_ok());
    }

    #[test]
    fn timeout_and_signal_fail() {
        /// POSIX SIGKILL. libc does not define this constant on Windows.
        const SIGKILL: i32 = 9;
        let expect = Expect::default();
        let timed_out = Measurement {
            timed_out: true,
            ..run("", "", 0)
        };
        assert_eq!(check(&expect, &timed_out).unwrap_err(), "timed out");
        let killed = Measurement {
            signal: Some(SIGKILL),
            exit_code: None,
            ..Measurement::default()
        };
        assert!(check(&expect, &killed).unwrap_err().contains("signal"));
    }
}
