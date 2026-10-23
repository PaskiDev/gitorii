//! What every front end decides the same way before a clone starts:
//! which hosts can be browsed, which protocol to use, and where the
//! clone lands. The TUI and the GUI both read from here, so the path a
//! user sees in one is the path they would see in the other.

use std::path::{Path, PathBuf};

use crate::config::ToriiConfig;
use crate::error::{Result, ToriiError};

/// The git hosts a clone browser offers, in a fixed order so a menu does
/// not reshuffle under the cursor.
///
/// `cargo` is in `auth::PROVIDERS` but is a package registry, not a
/// place repositories are cloned from, so it is not here. Nothing here
/// predicts *which* hosts can list repositories: that lives in the
/// clients in [`crate::remote`], and a second copy of it in a UI would
/// be the one that goes stale. A host with no listing answers with its
/// own "not yet wired" message.
pub const CLONE_PLATFORMS: &[&str] = &[
    "github",
    "gitlab",
    "codeberg",
    "forgejo",
    "gitea",
    "bitbucket",
    "sourcehut",
    "azure",
    "radicle",
];

/// Whether `platform` can be asked for its repositories from here.
/// `repo_path` is where a per-repo token would be looked up.
pub fn platform_has_token<P: AsRef<Path>>(platform: &str, repo_path: P) -> bool {
    // The local node is the auth. Asking for a token would skip the
    // listing that `rad ls` already has.
    if platform == "radicle" {
        return true;
    }
    crate::auth::resolve_token(platform, repo_path)
        .value
        .is_some()
}

/// SSH or HTTPS, decided the way `torii clone` decides it: the config
/// says so, or the presence of a key does.
pub fn prefers_ssh(cfg: &ToriiConfig) -> bool {
    if cfg.mirror.default_protocol == "https" {
        false
    } else {
        crate::ssh::SshHelper::has_ssh_keys()
    }
}

/// The directory name a URL clones into, matching git's own rule.
pub fn dir_from_url(url: &str) -> &str {
    url.trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git")
}

/// `owner/repo` from a repository's web URL, falling back to the API's
/// own name when the URL is missing or shaped unexpectedly.
///
/// The web URL rather than the API's `name`: GitLab's `name` is a
/// display name and may hold spaces, and every platform's is the bare
/// repository without its owner, which is not enough to tell two `api`
/// repositories apart.
pub fn slug(url: &str, name: &str) -> String {
    // Everything after the scheme, or the whole string when there is
    // none — an scp-like `git@host:owner/repo` has no `://` to cut at.
    let path = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .trim_end_matches('/');
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // [host, owner, …, repo] — everything after the host, so a GitLab
    // subgroup keeps its path instead of losing its middle.
    if segments.len() >= 3 {
        return segments[1..].join("/");
    }
    name.to_string()
}

/// `<base_dir>/<name>`, with `~` expanded. An empty or `.` base gives
/// `./name`, which is what `git clone` would have done.
pub fn dest_for(base_dir: &str, name: &str) -> String {
    let base = base_dir.trim();
    let base = if base.is_empty() { "." } else { base };
    expand_tilde(Path::new(base))
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// `~` and `~/…` resolved against the home directory; anything else, and
/// everything when there is no home, as given.
pub fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(stripped);
        }
    }
    if s == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    p.to_path_buf()
}

/// True when the string looks like something `git clone` would accept as
/// a URL or local path, distinguishing it from a platform shorthand
/// (`github`, `gitlab`, …) used in `torii clone <plat> <user/repo>`.
///
/// Accepted shapes:
///   http://… https://… git://… ssh://… ftp(s)://… file://…
///   git@host:owner/repo.git           (scp-like SSH)
///   user@host:owner/repo.git          (any scp-like)
///   /absolute/path/to/repo            (Unix abs)
///   ./relative/path  ../sibling       (relative explicit)
///   C:\… or C:/…                      (Windows abs)
///   rad:z…  rad://z…                  (Radicle RID; cloned with `rad`)
pub fn looks_like_clone_url(s: &str) -> bool {
    // Explicit scheme — anything before `://` and at least one alphanum.
    if let Some(idx) = s.find("://") {
        if idx > 0
            && s[..idx]
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
        {
            return true;
        }
    }
    // Local paths.
    if s.starts_with('/') || s.starts_with("./") || s.starts_with("../") {
        return true;
    }
    // Windows drive (C:\ or C:/).
    let bytes = s.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
    {
        return true;
    }
    // scp-like: <user>@<host>:<path>. Requires '@' before ':' with both
    // sides non-empty. Excludes IPv6-ish patterns.
    if let Some(at) = s.find('@') {
        if at > 0 {
            if let Some(colon) = s[at + 1..].find(':') {
                let host = &s[at + 1..at + 1 + colon];
                let path = &s[at + 1 + colon + 1..];
                if !host.is_empty()
                    && !path.is_empty()
                    && !host.contains('/')
                    && !host.contains('\\')
                {
                    return true;
                }
            }
        }
    }
    // Radicle URN (`rad:z…`). No `://`, so the scheme check above
    // misses it; libgit2 cannot clone it either.
    if crate::radicle::is_radicle_url(s) {
        return true;
    }
    false
}

/// Host[:port] from an API base URL (`https://git.example.com` →
/// `git.example.com`). Empty or unparseable input yields `None`.
fn host_from_base_url(raw: &str) -> Option<String> {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let rest = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
    let rest = rest.rsplit_once('@').map(|(_, h)| h).unwrap_or(rest);
    let hostport = rest.split('/').next()?.trim();
    if hostport.is_empty() {
        None
    } else {
        Some(hostport.to_string())
    }
}

fn host_from_env(var: &str, default_host: &str) -> String {
    match std::env::var(var) {
        Ok(raw) if !raw.trim().is_empty() => {
            host_from_base_url(&raw).unwrap_or_else(|| default_host.to_string())
        }
        _ => default_host.to_string(),
    }
}

/// scp-like SSH cannot carry a port; strip `:digits` (and `[ipv6]:port`).
fn ssh_host(hostport: &str) -> &str {
    if let Some(end) = hostport.find(']') {
        if end >= 1 {
            return &hostport[1..end];
        }
    }
    match hostport.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => hostport,
    }
}

/// `owner/repo`, or `group/sub/repo` on hosts with nested groups: an
/// owner and a repository at least, neither of them empty.
fn owner_and_repo(user_repo: &str) -> Result<()> {
    let segments: Vec<&str> = user_repo.split('/').collect();
    if segments.len() < 2 || segments.iter().any(|s| s.trim().is_empty()) {
        return Err(ToriiError::Usage(format!(
            "expected owner/repo, got '{user_repo}'"
        )));
    }
    Ok(())
}

fn git_clone_url(hostport: &str, user_repo: &str, use_ssh: bool) -> String {
    if use_ssh {
        format!("git@{}:{}.git", ssh_host(hostport), user_repo)
    } else {
        format!("https://{}/{}.git", hostport, user_repo)
    }
}

/// Sourcehut owners are `~user`. Accept both `~user/repo` and `user/repo`.
fn sourcehut_slug(user_repo: &str) -> Result<String> {
    let (owner, repo) = user_repo.split_once('/').ok_or_else(|| {
        ToriiError::Usage(format!(
            "sourcehut shorthand is ~user/repo, got '{user_repo}'"
        ))
    })?;
    if owner.is_empty() || repo.is_empty() {
        return Err(ToriiError::Usage(format!(
            "sourcehut shorthand is ~user/repo, got '{user_repo}'"
        )));
    }
    let owner = if owner.starts_with('~') {
        owner.to_string()
    } else {
        format!("~{owner}")
    };
    Ok(format!("{owner}/{repo}"))
}

/// Azure clone URLs are three-level: `org/project/repo`.
fn azure_parts(user_repo: &str) -> Result<(String, String, String)> {
    let mut parts: Vec<&str> = user_repo.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 3 {
        return Err(ToriiError::Usage(format!(
            "Azure shorthand is org/project/repo, got '{user_repo}'"
        )));
    }
    let repo = parts.remove(parts.len() - 1).to_string();
    let org = parts.remove(0).to_string();
    let project = parts.join("/");
    Ok((org, project, repo))
}

fn clone_url_with(
    platform: &str,
    user_repo: &str,
    use_ssh: bool,
    gitea_host: &str,
    forgejo_host: &str,
) -> Result<String> {
    let user_repo = user_repo.trim().trim_matches('/');
    if !matches!(platform, "sourcehut" | "azure" | "radicle") {
        owner_and_repo(user_repo)?;
    }
    match platform {
        "github" => Ok(git_clone_url("github.com", user_repo, use_ssh)),
        "gitlab" => Ok(git_clone_url("gitlab.com", user_repo, use_ssh)),
        "codeberg" => Ok(git_clone_url("codeberg.org", user_repo, use_ssh)),
        "bitbucket" => Ok(git_clone_url("bitbucket.org", user_repo, use_ssh)),
        "gitea" => Ok(git_clone_url(gitea_host, user_repo, use_ssh)),
        "forgejo" => Ok(git_clone_url(forgejo_host, user_repo, use_ssh)),
        "sourcehut" => {
            let slug = sourcehut_slug(user_repo)?;
            if use_ssh {
                Ok(format!("git@git.sr.ht:{slug}"))
            } else {
                Ok(format!("https://git.sr.ht/{slug}"))
            }
        }
        "azure" => {
            let (org, project, repo) = azure_parts(user_repo)?;
            if use_ssh {
                Ok(format!("git@ssh.dev.azure.com:v3/{org}/{project}/{repo}"))
            } else {
                Ok(format!(
                    "https://dev.azure.com/{org}/{project}/_git/{repo}"
                ))
            }
        }
        "radicle" => crate::radicle::normalize_rid(user_repo),
        _ => Err(ToriiError::Usage(format!(
            "Unknown platform '{platform}'. Supported: github, gitlab, codeberg, bitbucket, gitea, forgejo, sourcehut, azure, radicle"
        ))),
    }
}

pub fn clone_url_for(platform: &str, user_repo: &str, use_ssh: bool) -> Result<String> {
    clone_url_with(
        platform,
        user_repo,
        use_ssh,
        &host_from_env("GITEA_URL", "gitea.com"),
        &host_from_env("FORGEJO_URL", "codeberg.org"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_and_paths_are_urls() {
        for s in [
            "https://github.com/u/r.git",
            "http://gitlab.com/u/r",
            "git://host/repo.git",
            "ssh://git@host:2222/repo.git",
            "file:///tmp/repo",
            "/abs/path/repo",
            "./relative/repo",
            "../sibling/repo",
            "C:\\repos\\foo",
            "C:/repos/foo",
            "git@github.com:user/repo.git",
            "deploy@10.0.0.5:srv/app.git",
            "git@git.sr.ht:~user/repo",
            "https://git.sr.ht/~user/repo",
            "git@ssh.dev.azure.com:v3/org/proj/repo",
            "https://dev.azure.com/org/proj/_git/repo",
            "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5",
            "rad://z3gqcJUoA1n9HaHKufZs5FCSGazv5",
        ] {
            assert!(looks_like_clone_url(s), "should be URL-like: {s}");
        }
    }

    #[test]
    fn platform_shorthands_are_not_urls() {
        for s in [
            "github",
            "gitlab",
            "codeberg",
            "user/repo",
            "bitbucket",
            "gitea",
            "forgejo",
            "sourcehut",
            "azure",
            "radicle",
        ] {
            assert!(!looks_like_clone_url(s), "should be shorthand: {s}");
        }
    }

    #[test]
    fn scp_like_needs_host_and_path() {
        assert!(!looks_like_clone_url("@host:path")); // empty user
        assert!(!looks_like_clone_url("user@host:")); // empty path
        assert!(!looks_like_clone_url("user@ho/st:x")); // slash in host
    }

    #[test]
    fn host_from_base_url_strips_scheme_and_path() {
        assert_eq!(
            host_from_base_url("https://git.example.com").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            host_from_base_url("https://git.example.com/").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            host_from_base_url("https://git.example.com:3000/api/v1").as_deref(),
            Some("git.example.com:3000")
        );
        assert_eq!(
            host_from_base_url("git.example.com").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(host_from_base_url("").as_deref(), None);
        assert_eq!(host_from_base_url("   /").as_deref(), None);
    }

    #[test]
    fn ssh_host_drops_a_numeric_port() {
        assert_eq!(ssh_host("git.example.com:3000"), "git.example.com");
        assert_eq!(ssh_host("git.example.com"), "git.example.com");
        assert_eq!(ssh_host("[::1]:3000"), "::1");
    }

    #[test]
    fn sourcehut_slug_adds_the_tilde() {
        assert_eq!(sourcehut_slug("user/repo").unwrap(), "~user/repo");
        assert_eq!(sourcehut_slug("~user/repo").unwrap(), "~user/repo");
        assert!(sourcehut_slug("nopath").is_err());
    }

    #[test]
    fn azure_parts_need_three_levels() {
        let (org, project, repo) = azure_parts("org/proj/repo").unwrap();
        assert_eq!(
            (org, project, repo),
            ("org".into(), "proj".into(), "repo".into())
        );
        let (org, project, repo) = azure_parts("org/team/proj/repo").unwrap();
        assert_eq!(
            (org, project, repo),
            ("org".into(), "team/proj".into(), "repo".into())
        );
        assert!(azure_parts("org/repo").is_err());
        assert!(azure_parts("repo").is_err());
    }

    #[test]
    fn shorthand_urls_match_the_host() {
        let url =
            |plat, slug, ssh| clone_url_with(plat, slug, ssh, "gitea.com", "codeberg.org").unwrap();
        assert_eq!(url("github", "u/r", true), "git@github.com:u/r.git");
        assert_eq!(url("github", "u/r", false), "https://github.com/u/r.git");
        assert_eq!(
            url("sourcehut", "user/repo", true),
            "git@git.sr.ht:~user/repo"
        );
        assert_eq!(
            url("sourcehut", "~user/repo", false),
            "https://git.sr.ht/~user/repo"
        );
        assert_eq!(
            url("azure", "org/proj/widget", true),
            "git@ssh.dev.azure.com:v3/org/proj/widget"
        );
        assert_eq!(
            url("azure", "org/proj/widget", false),
            "https://dev.azure.com/org/proj/_git/widget"
        );
        assert_eq!(url("forgejo", "u/r", false), "https://codeberg.org/u/r.git");
        assert_eq!(
            clone_url_with("forgejo", "u/r", true, "gitea.com", "git.example.com:3000").unwrap(),
            "git@git.example.com:u/r.git"
        );
        assert_eq!(
            clone_url_with("forgejo", "u/r", false, "gitea.com", "git.example.com:3000").unwrap(),
            "https://git.example.com:3000/u/r.git"
        );
        assert_eq!(
            clone_url_with("gitea", "u/r", false, "git.example.com", "codeberg.org").unwrap(),
            "https://git.example.com/u/r.git"
        );
        assert_eq!(
            url("radicle", "z3gqcJUoA1n9HaHKufZs5FCSGazv5", true),
            "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5"
        );
        assert_eq!(
            url("radicle", "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5", false),
            "rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5"
        );
        // Spaces and slashes around a pasted slug do not reach the URL.
        assert_eq!(url("github", " u/r/ ", false), "https://github.com/u/r.git");
        let err = clone_url_with("nope", "u/r", true, "gitea.com", "codeberg.org")
            .unwrap_err()
            .to_string();
        assert!(err.contains("sourcehut"), "{err}");
        assert!(err.contains("azure"), "{err}");
        assert!(err.contains("radicle"), "{err}");
    }

    #[test]
    fn a_slug_is_everything_after_the_host() {
        assert_eq!(
            slug("https://github.com/torvalds/linux", "linux"),
            "torvalds/linux"
        );
        // A GitLab subgroup is part of the path, not noise to drop.
        assert_eq!(
            slug("https://gitlab.com/group/sub/api", "api"),
            "group/sub/api"
        );
        // Nothing usable in the URL — the API's own name stands in.
        assert_eq!(slug("", "lonely"), "lonely");
        assert_eq!(slug("https://codeberg.org/", "lonely"), "lonely");
    }

    #[test]
    fn a_radicle_slug_is_the_project_name() {
        assert_eq!(
            slug("rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5", "heartwood"),
            "heartwood"
        );
    }

    #[test]
    fn the_directory_comes_off_the_end_of_the_url() {
        assert_eq!(dir_from_url("https://github.com/u/repo.git"), "repo");
        assert_eq!(dir_from_url("https://github.com/u/repo"), "repo");
        assert_eq!(dir_from_url("git@github.com:u/repo.git"), "repo");
        assert_eq!(dir_from_url("/tmp/source.git"), "source");
        assert_eq!(dir_from_url("https://github.com/u/repo/"), "repo");
        assert_eq!(
            dir_from_url("rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5"),
            "z3gqcJUoA1n9HaHKufZs5FCSGazv5"
        );
    }

    #[test]
    fn the_destination_is_the_base_plus_the_name() {
        assert_eq!(dest_for(".", "repo"), "./repo");
        assert_eq!(dest_for("", "repo"), "./repo");
        assert_eq!(dest_for("/srv/src", "repo"), "/srv/src/repo");
        if let Some(home) = dirs::home_dir() {
            assert_eq!(
                dest_for("~/repos", "repo"),
                home.join("repos/repo").to_string_lossy()
            );
        }
    }

    #[test]
    fn expand_tilde_home() {
        if let Some(home) = dirs::home_dir() {
            assert_eq!(expand_tilde(Path::new("~/foo")), home.join("foo"));
            assert_eq!(expand_tilde(Path::new("~")), home);
        }
        assert_eq!(
            expand_tilde(Path::new("/abs/path")),
            PathBuf::from("/abs/path")
        );
        assert_eq!(
            expand_tilde(Path::new("rel/path")),
            PathBuf::from("rel/path")
        );
    }

    #[test]
    fn radicle_needs_no_token_and_is_on_the_menu() {
        assert!(CLONE_PLATFORMS.contains(&"radicle"));
        assert!(platform_has_token("radicle", "."));
    }

    #[test]
    fn a_shorthand_needs_an_owner_and_a_repo() {
        let url = |plat, slug| clone_url_with(plat, slug, false, "gitea.com", "codeberg.org");
        assert!(url("github", "repo").is_err());
        assert!(url("github", "owner/").is_err());
        assert!(url("github", "/repo").is_err());
        assert!(url("gitlab", "a//b").is_err());
        assert_eq!(
            url("gitlab", "group/sub/api").unwrap(),
            "https://gitlab.com/group/sub/api.git"
        );
    }
}
