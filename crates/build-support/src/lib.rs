//! Shared build-script helpers for OpenPdfReader crates.
//!
//! Zero external dependencies (`std` only) so build scripts stay fast,
//! deterministic, and strictly offline.

use std::collections::HashSet;
use std::env;
use std::sync::OnceLock;

/// Environment variable that opts out of native host CLI / data checks
/// (for two-stage packagers building without runtime tools on `PATH`).
pub const SKIP_HOST_TOOLS_ENV: &str = "OPENPDFREADER_SKIP_HOST_TOOLS_CHECK";

/// Default set of values that mark a boolean-style environment variable as
/// enabled (`"1"`, `"true"`, `"yes"`, `"y"`).
///
/// Backed by a lazily initialized [`HashSet`] for `O(1)` average-time lookups.
pub fn default_truthy_values() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| HashSet::from(["1", "true", "yes", "y"]))
}

/// Returns `true` if environment variable `var_name` is set and its trimmed
/// value belongs to `truthy_values`.
///
/// # Parameters
/// - `var_name`: Name of the environment variable to inspect.
/// - `truthy_values`: Set of string values considered `true` (for example,
///   [`default_truthy_values()`], i.e. `{"1", "true", "yes", "y"}`). When
///   `case_sensitive` is `false`, entries in `truthy_values` must be
///   ASCII-lowercase so membership checks stay `O(1)` without scanning the set.
/// - `case_sensitive`: When `true`, matches byte-for-byte; when `false`,
///   folds the variable's trimmed value to ASCII lowercase before lookup.
///
/// # Complexity
/// `O(1)` average-time lookup in `truthy_values` (`O(|value|)` to trim and,
/// when case-insensitive, lowercase the env value).
///
/// Returns `false` if the variable is unset, not valid UTF-8, or not present
/// in `truthy_values`.
pub fn is_env_truthy(
    var_name: &str,
    truthy_values: &HashSet<&str>,
    case_sensitive: bool,
) -> bool {
    let Ok(value) = env::var(var_name) else {
        return false;
    };
    is_value_truthy(&value, truthy_values, case_sensitive)
}

/// Pure helper backing [`is_env_truthy`] so value matching can be unit-tested
/// without mutating process-global environment variables.
pub fn is_value_truthy(
    value: &str,
    truthy_values: &HashSet<&str>,
    case_sensitive: bool,
) -> bool {
    let trimmed = value.trim();
    if case_sensitive {
        truthy_values.contains(trimmed)
    } else {
        let lowered = trimmed.to_ascii_lowercase();
        truthy_values.contains(lowered.as_str())
    }
}

/// Returns `Some((host, target))` when Cargo is cross-compiling
/// (`HOST != TARGET`), or `None` for native builds.
pub fn cross_compiling() -> Option<(String, String)> {
    let host = env::var("HOST").unwrap_or_default();
    let target = env::var("TARGET").unwrap_or_default();
    if !host.is_empty() && !target.is_empty() && host != target {
        Some((host, target))
    } else {
        None
    }
}

/// Emits standard `cargo:rerun-if-*` directives and checks whether native host
/// tool/data validation should be skipped (either due to cross-compilation or
/// [`SKIP_HOST_TOOLS_ENV`]).
///
/// Returns `true` when the caller should skip host checks (after emitting an
/// informational `cargo:warning=`), or `false` when native checks must run.
pub fn should_skip_host_checks(subject: &str) -> bool {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={SKIP_HOST_TOOLS_ENV}");

    if let Some((host, target)) = cross_compiling() {
        println!(
            "cargo:warning=Cross-compilation detected ({host} -> {target}); \
             skipping {subject}."
        );
        return true;
    }

    if is_env_truthy(SKIP_HOST_TOOLS_ENV, default_truthy_values(), false) {
        println!("cargo:warning={SKIP_HOST_TOOLS_ENV} is set; skipping {subject}.");
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_truthy_values_match_case_insensitively() {
        let truthy = default_truthy_values();
        for raw in ["1", "true", "TRUE", "True", "yes", "YES", "y", "Y", "  yes  "] {
            assert!(
                is_value_truthy(raw, truthy, false),
                "expected `{raw}` to be truthy"
            );
        }
    }

    #[test]
    fn non_matching_values_are_falsy() {
        let truthy = default_truthy_values();
        for raw in ["", "   ", "0", "false", "no", "n", "2", "enabled", "on"] {
            assert!(
                !is_value_truthy(raw, truthy, false),
                "expected `{raw}` to be falsy"
            );
        }
    }

    #[test]
    fn case_sensitive_mode_enforces_exact_case() {
        let truthy = default_truthy_values();
        assert!(is_value_truthy("true", truthy, true));
        assert!(is_value_truthy(" 1 ", truthy, true));
        assert!(!is_value_truthy("TRUE", truthy, true));
        assert!(!is_value_truthy("Yes", truthy, true));
        assert!(!is_value_truthy("Y", truthy, true));
    }

    #[test]
    fn custom_truthy_set_and_unset_env_var() {
        let custom = HashSet::from(["on", "enabled"]);
        let empty: HashSet<&str> = HashSet::new();
        assert!(is_value_truthy("ON", &custom, false));
        assert!(!is_value_truthy("ON", &custom, true));
        assert!(!is_value_truthy("1", &empty, false));
        assert!(!is_env_truthy(
            "OPENPDFREADER_TEST_DEFINITELY_UNSET_VAR",
            default_truthy_values(),
            false
        ));
    }
}
