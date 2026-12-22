//! `librarian cloud`: Claude Code cloud environments.
//!
//! A cloud container is rebuilt from the environment's setup script, which is cached and cannot
//! read the environment's variables, then thrown away after each session. So the work is split:
//! `cloud setup` runs in the setup script (link the binary where hooks find it, add the hooks)
//! and `cloud session` runs as the first SessionStart hook, where the variables are set (update
//! librarian, give the GitHub token to the config and source repos, clone, sync). Keeping both
//! in the binary means a new release changes them without editing any setup script.

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// Any SessionStart hook whose command contains this is librarian's cloud hook.
pub const SESSION_MARKER: &str = "librarian cloud session";
/// The hook of the older shell setup script, replaced by `cloud setup`.
pub const LEGACY_BOOTSTRAP: &str = "librarian-bootstrap";
pub const DEFAULT_TOKEN_ENV: &str = "LIBRARIAN_GITHUB_TOKEN";
pub const DEFAULT_LINK_DIR: &str = "/usr/local/bin";
/// Seconds Claude Code gives the session hook (update, clone and sync).
pub const SESSION_TIMEOUT_SECS: u64 = 120;
/// Set on the re-run of `cloud session` by a freshly installed binary.
pub const UPDATED_FROM_ENV: &str = "LIBRARIAN_CLOUD_UPDATED_FROM";

/// The remote goes into a hook command line, so only URL and path characters are allowed.
pub fn validate_remote(remote: &str) -> Result<()> {
    // Windows paths use backslashes (a Linux shell would read them as escapes).
    let ok = |c: char| c.is_ascii_alphanumeric() || "@:/._~+-%".contains(c) || (cfg!(windows) && c == '\\');
    if remote.is_empty() || !remote.chars().all(ok) || remote.starts_with('-') {
        bail!("--remote '{remote}': expected a git URL or path made of letters, digits and @:/._~+-%");
    }
    Ok(())
}

/// An environment variable name (it ends up in a shell credential helper).
pub fn validate_env_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_');
    if !first_ok || !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        bail!("--token-env '{name}': expected an environment variable name like {DEFAULT_TOKEN_ENV}");
    }
    Ok(())
}

/// The SessionStart hook's command line.
pub fn session_command(remote: Option<&str>, token_env: &str) -> String {
    let mut cmd = SESSION_MARKER.to_string();
    if let Some(remote) = remote {
        cmd.push_str(&format!(" --remote {remote}"));
    }
    if token_env != DEFAULT_TOKEN_ENV {
        cmd.push_str(&format!(" --token-env {token_env}"));
    }
    cmd
}

/// A git credential helper that answers with the token in `$token_env`, read when git asks, so
/// the token itself is never written anywhere.
pub fn credential_helper(token_env: &str) -> String {
    format!(r#"!f() {{ test "$1" = get && printf "username=x-access-token\npassword=%s\n" "${token_env}"; }}; f"#)
}

/// The URLs that get the token: the config remote and every source, normalized as librarian
/// clones them, and only `https://github.com/` ones. Exact repos, not the whole owner, so the
/// token never replaces the session's own access to the repos attached to it.
pub fn credential_urls(remote: Option<&str>, sources: &[String]) -> Vec<String> {
    let mut out: Vec<String> = remote
        .map(str::to_string)
        .into_iter()
        .chain(sources.iter().map(|s| crate::config::normalize_repo_url(s)))
        .filter(|u| u.starts_with("https://github.com/"))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `git config --global credential.<url>.helper <helper>`, replacing an earlier value.
pub fn set_credential(url: &str, helper: &str) -> Result<()> {
    crate::git::run(&["config", "--global", "--replace-all", &format!("credential.{url}.helper"), helper])?;
    Ok(())
}

/// Link the running binary as `<dir>/librarian`, so hooks find it on PATH. Returns the link.
#[cfg(unix)]
pub fn link_binary(dir: &Path) -> Result<PathBuf> {
    use anyhow::Context;
    let exe = std::env::current_exe().context("Could not find the running librarian binary")?;
    let exe = crate::paths::canonicalize(&exe).unwrap_or(exe);
    let link = dir.join("librarian");
    if crate::paths::canonicalize(&link).is_ok_and(|p| p == exe) {
        return Ok(link);
    }
    std::fs::create_dir_all(dir).with_context(|| format!("Could not create {}", dir.display()))?;
    let tmp = dir.join(".librarian.link.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(&exe, &tmp).with_context(|| format!("Could not link {} into {}", exe.display(), dir.display()))?;
    std::fs::rename(&tmp, &link).with_context(|| format!("Could not replace {}", link.display()))?;
    Ok(link)
}

#[cfg(not(unix))]
pub fn link_binary(_dir: &Path) -> Result<PathBuf> {
    bail!("linking the binary is only done on Linux and macOS (Claude Code cloud runs Linux)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_command_names_the_remote_and_a_non_default_variable() {
        let url = "https://github.com/o/config.git";
        assert_eq!(session_command(Some(url), DEFAULT_TOKEN_ENV), format!("librarian cloud session --remote {url}"));
        assert_eq!(session_command(Some(url), "MY_TOKEN"), format!("librarian cloud session --remote {url} --token-env MY_TOKEN"));
        assert_eq!(session_command(None, DEFAULT_TOKEN_ENV), "librarian cloud session");
    }

    #[test]
    fn refuses_what_would_break_the_hook_command() {
        assert!(validate_remote("https://github.com/o/config.git").is_ok());
        assert!(validate_remote("/tmp/config").is_ok());
        for bad in ["", "x; rm -rf ~", "a b", "$(id)", "--upload-pack=x"] {
            assert!(validate_remote(bad).is_err(), "{bad}");
        }
        assert!(validate_env_name("LIBRARIAN_GITHUB_TOKEN").is_ok());
        for bad in ["", "lower", "1X", "A-B", "X;Y"] {
            assert!(validate_env_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_token_goes_to_exact_github_repos_only() {
        let urls = credential_urls(
            Some("https://github.com/o/config.git"),
            &["o/skills".into(), "git@github.com:o/ssh.git".into(), "https://gitlab.com/o/x.git".into(), "/local/repo".into(), "https://github.com/o/config.git".into()],
        );
        assert_eq!(urls, vec!["https://github.com/o/config.git", "https://github.com/o/skills.git"]);
        assert!(credential_urls(Some("/tmp/config"), &[]).is_empty());
    }

    #[test]
    fn the_helper_reads_the_variable_when_git_asks() {
        let h = credential_helper("MY_TOKEN");
        assert!(h.starts_with("!f() {") && h.contains(r#""$MY_TOKEN""#) && h.ends_with("f"), "{h}");
    }
}
