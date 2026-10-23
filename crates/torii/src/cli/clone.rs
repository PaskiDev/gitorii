//! `torii clone` — clone via platform shorthand or URL.

use crate::config::ToriiConfig;
use crate::core::GitRepo;
use crate::ssh::SshHelper;
use anyhow::Result;
use torii_lib::workspace::clone::{clone_url_for, looks_like_clone_url};

pub(crate) fn run(
    source: &String,
    args: &[String],
    directory: &Option<String>,
    protocol: &Option<String>,
) -> Result<()> {
    // Match git clone's positional shape:
    //   torii clone <platform> <user/repo> [<path>]
    //   torii clone <url> [<path>]
    // The trailing path arg silently used to be ignored, surprising
    // users coming from `git clone <url> <path>`.
    //
    // Disambiguation: if `source` already looks like a URL/path
    // (http(s)://, git://, ssh://, file://, /abs, ./rel,
    // user@host:path), treat the first positional `args[0]` as
    // the destination — NOT as user/repo. Without this guard,
    // `torii clone file:///tmp/foo dest` errored with
    // "Unknown platform 'file:///tmp/foo'".
    let source_is_url = looks_like_clone_url(source);

    let url = if !args.is_empty() && !source_is_url {
        // Shorthand: torii clone <platform> <user/repo>
        let platform = source;
        let user_repo = &args[0];

        // Protocol priority: --protocol flag > config > auto-detect
        let use_ssh = match protocol.as_deref() {
            Some("https") | Some("http") => false,
            Some("ssh") => true,
            _ => {
                let cfg = ToriiConfig::load_global().unwrap_or_default();
                if cfg.mirror.default_protocol == "https" {
                    false
                } else {
                    SshHelper::has_ssh_keys()
                }
            }
        };

        clone_url_for(platform, user_repo, use_ssh)?
    } else if looks_like_clone_url(source) {
        source.clone()
    } else {
        anyhow::bail!(
                        "Usage:\n  torii clone <platform> <user/repo>        e.g. torii clone github user/repo\n  torii clone <platform> <user/repo> --protocol https\n  torii clone <url>                          e.g. torii clone https://github.com/user/repo.git\n  torii clone <local-path-or-file:///url>    e.g. torii clone /tmp/source.git"
                    )
    };

    // Resolve destination. Precedence:
    //   1. -d / --directory flag
    //   2. trailing positional arg (git-style):
    //        torii clone <plat> <user/repo> <path>   → args[1]
    //        torii clone <url> <path>                → args[0]
    //   3. derive from URL (default)
    let positional_dest: Option<&str> = if source_is_url {
        // URL form: first positional after the URL is the dest.
        args.first().map(|s| s.as_str())
    } else if !args.is_empty() {
        // Shorthand: args[0] is user/repo, args[1] is dest.
        args.get(1).map(|s| s.as_str())
    } else {
        None
    };
    let target_dir = directory.as_deref().or(positional_dest);
    if crate::radicle::is_radicle_url(&url) {
        crate::radicle::rad_clone(&url, target_dir)?;
    } else {
        GitRepo::clone_repo(&url, target_dir)?;
    }

    let dir_name = target_dir.unwrap_or_else(|| {
        url.split('/')
            .next_back()
            .unwrap_or("repo")
            .trim_end_matches(".git")
    });
    println!("✅ Cloned repository to: {}", dir_name);
    Ok(())
}
