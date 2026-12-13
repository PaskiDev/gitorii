use crate::core::{push_checked, GitRepo};
use crate::duration::format_duration;
use crate::error::{Result, ToriiError};
use dirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Clone, PartialEq)]
pub enum MirrorType {
    Primary,
    Replica,
}

impl<'de> serde::Deserialize<'de> for MirrorType {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.as_str() {
            "Primary" | "Master" => Ok(MirrorType::Primary),
            "Replica" | "Slave" => Ok(MirrorType::Replica),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["Primary", "Replica"],
            )),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum AccountType {
    User,
    Organization,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum Protocol {
    SSH,
    HTTPS,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Mirror {
    pub name: String,
    pub platform: String,
    pub account_type: AccountType,
    pub account_name: String,
    pub repo_name: String,
    pub url: String,
    pub protocol: Protocol,
    pub mirror_type: MirrorType,
    pub enabled: bool,
}

/// The outcome of pushing to one replica: `error` is `None` when it worked.
#[derive(Debug, Serialize, Clone)]
pub struct MirrorSync {
    pub platform: String,
    pub account_name: String,
    pub repo_name: String,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct MirrorConfig {
    mirrors: Vec<Mirror>,
    #[serde(default)]
    autofetch_enabled: bool,
    #[serde(default = "default_autofetch_interval")]
    autofetch_interval_minutes: u32,
}

fn default_autofetch_interval() -> u32 {
    30 // Default: 30 minutes
}

impl Mirror {
    /// Generate URL based on platform, account info, and protocol
    pub fn generate_url(
        platform: &str,
        _account_type: &AccountType,
        account_name: &str,
        repo_name: &str,
        protocol: &Protocol,
    ) -> String {
        match protocol {
            Protocol::SSH => match platform.to_lowercase().as_str() {
                "github" => format!("git@github.com:{}/{}.git", account_name, repo_name),
                "gitlab" => format!("git@gitlab.com:{}/{}.git", account_name, repo_name),
                "bitbucket" => format!("git@bitbucket.org:{}/{}.git", account_name, repo_name),
                "codeberg" => format!("git@codeberg.org:{}/{}.git", account_name, repo_name),
                "gitea" => format!("git@gitea.com:{}/{}.git", account_name, repo_name),
                "forgejo" => format!("git@codeberg.org:{}/{}.git", account_name, repo_name),
                "sourcehut" | "srht" => format!("git@git.sr.ht:~{}/{}", account_name, repo_name),
                "sourceforge" => format!("git@git.code.sf.net:p/{}/{}", account_name, repo_name),
                _ => format!("git@{}:{}/{}.git", platform, account_name, repo_name),
            },
            Protocol::HTTPS => match platform.to_lowercase().as_str() {
                "github" => format!("https://github.com/{}/{}.git", account_name, repo_name),
                "gitlab" => format!("https://gitlab.com/{}/{}.git", account_name, repo_name),
                "bitbucket" => format!("https://bitbucket.org/{}/{}.git", account_name, repo_name),
                "codeberg" => format!("https://codeberg.org/{}/{}.git", account_name, repo_name),
                "gitea" => format!("https://gitea.com/{}/{}.git", account_name, repo_name),
                "forgejo" => format!("https://codeberg.org/{}/{}.git", account_name, repo_name),
                "sourcehut" | "srht" => {
                    format!("https://git.sr.ht/~{}/{}", account_name, repo_name)
                }
                "sourceforge" => {
                    format!("https://git.code.sf.net/p/{}/{}", account_name, repo_name)
                }
                _ => format!("https://{}/{}/{}.git", platform, account_name, repo_name),
            },
        }
    }

    /// Get display name for the mirror
    #[allow(dead_code)]
    pub fn display_name(&self) -> String {
        format!("{}/{}", self.account_name, self.repo_name)
    }
}

pub struct MirrorManager {
    repo_path: PathBuf,
    config_path: PathBuf,
}

impl MirrorManager {
    pub fn new<P: AsRef<Path>>(repo_path: P) -> Result<Self> {
        let repo_path = repo_path.as_ref().to_path_buf();
        let torii_dir = repo_path.join(".torii");
        fs::create_dir_all(&torii_dir)?;

        let config_path = torii_dir.join("mirrors.json");

        Ok(Self {
            repo_path,
            config_path,
        })
    }

    /// Load mirror configuration
    fn load_config(&self) -> Result<MirrorConfig> {
        if !self.config_path.exists() {
            return Ok(MirrorConfig {
                mirrors: vec![],
                autofetch_enabled: false,
                autofetch_interval_minutes: 30,
            });
        }

        let config_str = fs::read_to_string(&self.config_path)?;
        let config: MirrorConfig = serde_json::from_str(&config_str)?;

        Ok(config)
    }

    /// Save mirror configuration
    fn save_config(&self, config: &MirrorConfig) -> Result<()> {
        let config_str = serde_json::to_string_pretty(config)?;
        fs::write(&self.config_path, config_str)?;
        Ok(())
    }

    /// Add a new mirror with simplified interface
    pub fn add_mirror(
        &self,
        platform: &str,
        account_type: AccountType,
        account_name: &str,
        repo_name: &str,
        protocol: Protocol,
        is_primary: bool,
    ) -> Result<()> {
        let mut config = self.load_config()?;

        // Check if master already exists
        if is_primary
            && config
                .mirrors
                .iter()
                .any(|m| m.mirror_type == MirrorType::Primary)
        {
            return Err(ToriiError::Mirror(
                "A primary mirror already exists. Use 'torii mirror promote' to change it."
                    .to_string(),
            ));
        }

        // Generate URL automatically
        let url = Mirror::generate_url(platform, &account_type, account_name, repo_name, &protocol);

        // Generate remote name
        let remote_name = if is_primary {
            "origin".to_string()
        } else {
            format!("{}-{}", platform, account_name)
        };

        let mirror = Mirror {
            name: remote_name.clone(),
            platform: platform.to_string(),
            account_type,
            account_name: account_name.to_string(),
            repo_name: repo_name.to_string(),
            url: url.clone(),
            protocol,
            mirror_type: if is_primary {
                MirrorType::Primary
            } else {
                MirrorType::Replica
            },
            enabled: true,
        };

        // Add the git remote first — if that fails (invalid URL, libgit2
        // error) we haven't yet polluted mirrors.json. Then persist the
        // config; if THAT fails (disk full, perms), roll the remote back
        // so disk state matches mirrors.json.
        //
        // A remote of that name already pointing at the mirror's URL — the
        // usual case for a primary, whose `origin` came from the clone or
        // `torii remote create` — is adopted as is, and never removed.
        let repo = GitRepo::open(&self.repo_path)?;
        let created = match existing_remote_url(&repo, &remote_name)? {
            Some(existing) if same_remote_url(&existing, &url) => false,
            Some(existing) => {
                return Err(ToriiError::Mirror(format!(
                    "remote '{remote_name}' already exists and points to {existing}, not {url}. \
                     Change it with `git remote set-url {remote_name} {url}` or remove it first."
                )));
            }
            None => {
                self.add_git_remote(&repo, &remote_name, &url)?;
                true
            }
        };

        config.mirrors.push(mirror);
        if let Err(e) = self.save_config(&config) {
            if created {
                // Best effort: the save error is the one worth reporting.
                if let Err(rollback) = repo.repository().remote_delete(&remote_name) {
                    eprintln!("⚠️  Could not remove remote '{remote_name}' again: {rollback}");
                }
            }
            return Err(e);
        }

        Ok(())
    }

    /// Set a mirror as master
    pub fn set_primary(&self, platform: &str, account_name: &str) -> Result<()> {
        let mut config = self.load_config()?;

        // Find the mirror
        let mirror_index = config
            .mirrors
            .iter()
            .position(|m| m.platform == platform && m.account_name == account_name)
            .ok_or_else(|| ToriiError::Mirror("Mirror not found".to_string()))?;

        // Set all to replica
        for mirror in &mut config.mirrors {
            mirror.mirror_type = MirrorType::Replica;
        }

        // Set selected as primary
        config.mirrors[mirror_index].mirror_type = MirrorType::Primary;

        self.save_config(&config)?;
        Ok(())
    }

    /// Add git remote
    fn add_git_remote(&self, repo: &GitRepo, name: &str, url: &str) -> Result<()> {
        repo.repository().remote(name, url)?;
        Ok(())
    }

    /// The configured mirrors, in `mirrors.json` order.
    pub fn mirrors(&self) -> Result<Vec<Mirror>> {
        Ok(self.load_config()?.mirrors)
    }

    /// List all mirrors
    pub fn list_mirrors(&self) -> Result<()> {
        let config = self.load_config()?;

        if config.mirrors.is_empty() {
            println!("No mirrors configured");
            println!();
            println!("💡 Add a primary mirror first:");
            println!("   torii mirror add <platform> <user|org> <account> <repo> --primary");
            return Ok(());
        }

        println!("🪞 Configured Mirrors:");
        println!();

        // Show primary first
        for mirror in config
            .mirrors
            .iter()
            .filter(|m| m.mirror_type == MirrorType::Primary)
        {
            let status = if mirror.enabled { "✅" } else { "❌" };
            let account_type = match mirror.account_type {
                AccountType::User => "👤",
                AccountType::Organization => "🏢",
            };
            let protocol_icon = match mirror.protocol {
                Protocol::SSH => "🔑",
                Protocol::HTTPS => "🌐",
            };
            println!(
                "  {} 👑 PRIMARY - {} {} {} {}/{}",
                status,
                protocol_icon,
                account_type,
                mirror.platform,
                mirror.account_name,
                mirror.repo_name
            );
            println!("     {}", mirror.url);
            println!();
        }

        // Show replicas
        let replicas: Vec<_> = config
            .mirrors
            .iter()
            .filter(|m| m.mirror_type == MirrorType::Replica)
            .collect();

        if !replicas.is_empty() {
            println!("  Replica Mirrors:");
            for mirror in replicas {
                let status = if mirror.enabled { "✅" } else { "❌" };
                let account_type = match mirror.account_type {
                    AccountType::User => "👤",
                    AccountType::Organization => "🏢",
                };
                let protocol_icon = match mirror.protocol {
                    Protocol::SSH => "🔑",
                    Protocol::HTTPS => "🌐",
                };
                println!(
                    "    {} {} {} {} {}/{}",
                    status,
                    protocol_icon,
                    account_type,
                    mirror.platform,
                    mirror.account_name,
                    mirror.repo_name
                );
                println!("       {}", mirror.url);
            }
        }

        Ok(())
    }

    /// Sync replicas silently if any are configured — called automatically by `torii sync`
    pub fn sync_replicas_if_any(&self, force: bool) -> Result<()> {
        let results = self.sync_replicas(force)?;
        if results.is_empty() {
            return Ok(());
        }
        let ok = results.iter().filter(|r| r.error.is_none()).count();
        if ok > 0 {
            println!("🪞 Mirrors synced: {}/{}", ok, results.len());
        }
        for r in &results {
            if let Some(e) = &r.error {
                eprintln!(
                    "⚠️  Mirror sync failed: {}/{}: {}",
                    r.platform, r.account_name, e
                );
            }
        }
        Ok(())
    }

    /// Push the current branch and changed tags to every enabled replica,
    /// carrying on past failures. Empty when there are no replicas.
    pub fn sync_replicas(&self, force: bool) -> Result<Vec<MirrorSync>> {
        let replicas: Vec<_> = self
            .load_config()?
            .mirrors
            .into_iter()
            .filter(|m| m.mirror_type == MirrorType::Replica && m.enabled)
            .collect();
        if replicas.is_empty() {
            return Ok(vec![]);
        }
        let repo = GitRepo::open(&self.repo_path)?;
        Ok(replicas
            .iter()
            .map(|m| MirrorSync {
                platform: m.platform.clone(),
                account_name: m.account_name.clone(),
                repo_name: m.repo_name.clone(),
                error: self
                    .sync_to_mirror(&repo, m, force)
                    .err()
                    .map(|e| e.to_string()),
            })
            .collect())
    }

    /// Sync to all replica mirrors (push from master)
    pub fn sync_all(&self, force: bool) -> Result<()> {
        let config = self.load_config()?;
        let repo = GitRepo::open(&self.repo_path)?;

        // Find primary mirror
        let primary = config
            .mirrors
            .iter()
            .find(|m| m.mirror_type == MirrorType::Primary);

        if primary.is_none() {
            println!("⚠️  No primary mirror configured. Add one with:");
            println!("   torii mirror add-primary <platform> <user|org> <account> <repo>");
            return Ok(());
        }

        // Get replica mirrors
        let replicas: Vec<_> = config
            .mirrors
            .iter()
            .filter(|m| m.mirror_type == MirrorType::Replica && m.enabled)
            .collect();

        if replicas.is_empty() {
            println!("ℹ️  No replica mirrors configured. Add one with:");
            println!("   torii mirror add-replica <platform> <user|org> <account> <repo>");
            return Ok(());
        }

        println!(
            "📤 Syncing from primary to {} replica mirror(s)...\n",
            replicas.len()
        );

        let mut success_count = 0;
        let mut fail_count = 0;

        for mirror in replicas {
            println!(
                "🔄 Syncing to {} {}/{} ...",
                mirror.platform, mirror.account_name, mirror.repo_name
            );

            match self.sync_to_mirror(&repo, mirror, force) {
                Ok(_) => {
                    println!("  ✅ Synced successfully\n");
                    success_count += 1;
                }
                Err(e) => {
                    eprintln!("  ❌ Failed: {}\n", e);
                    fail_count += 1;
                    if !force {
                        return Err(e);
                    }
                }
            }
        }

        println!(
            "📊 Summary: {} succeeded, {} failed",
            success_count, fail_count
        );
        Ok(())
    }

    /// Sync to a specific mirror
    fn sync_to_mirror(&self, repo: &GitRepo, mirror: &Mirror, force: bool) -> Result<()> {
        let mut remote = repo.repository().find_remote(&mirror.name)?;
        let branch = repo.get_current_branch()?;

        let refspec = if force {
            format!("+refs/heads/{}:refs/heads/{}", branch, branch)
        } else {
            format!("refs/heads/{}:refs/heads/{}", branch, branch)
        };

        // Setup SSH callbacks — ed25519, then rsa, then agent
        let mut callbacks = git2::RemoteCallbacks::new();
        callbacks.credentials(|_url, username_from_url, _allowed_types| {
            let username = username_from_url.unwrap_or("git");
            let home = dirs::home_dir().unwrap_or_default();
            let ed25519 = home.join(".ssh").join("id_ed25519");
            let rsa = home.join(".ssh").join("id_rsa");
            if ed25519.exists() {
                git2::Cred::ssh_key(username, None, &ed25519, None)
            } else if rsa.exists() {
                git2::Cred::ssh_key(username, None, &rsa, None)
            } else {
                git2::Cred::ssh_key_from_agent(username)
            }
        });

        push_checked(&mut remote, &[&refspec], callbacks)?;

        // Push tags via git2 — but only the ones whose OID differs from
        // what the mirror already has. Pre-0.7.8 this re-pushed every
        // local tag on every replica sync, which made GitLab retrigger
        // its workflow:rules for every historical tag (see the matching
        // comment in `core.rs::push_all_tags`). One extra
        // ls-remote round-trip per replica saves N stale pipelines.
        let tags = repo.repository().tag_names(None)?;
        if !tags.is_empty() {
            let local: std::collections::HashMap<String, git2::Oid> = tags
                .iter()
                .flatten()
                .filter_map(|t| {
                    let refname = format!("refs/tags/{}", t);
                    repo.repository()
                        .refname_to_id(&refname)
                        .ok()
                        .map(|oid| (t.to_string(), oid))
                })
                .collect();

            let mut tag_remote = repo.repository().find_remote(&mirror.name)?;

            let make_ssh_callbacks = || {
                let mut cb = git2::RemoteCallbacks::new();
                cb.credentials(|_url, username_from_url, _allowed_types| {
                    let username = username_from_url.unwrap_or("git");
                    let home = dirs::home_dir().unwrap_or_default();
                    let ed25519 = home.join(".ssh").join("id_ed25519");
                    let rsa = home.join(".ssh").join("id_rsa");
                    if ed25519.exists() {
                        git2::Cred::ssh_key(username, None, &ed25519, None)
                    } else if rsa.exists() {
                        git2::Cred::ssh_key(username, None, &rsa, None)
                    } else {
                        git2::Cred::ssh_key_from_agent(username)
                    }
                });
                cb
            };

            // ls-remote on the mirror to learn what tags are already there.
            let remote_tags: std::collections::HashMap<String, git2::Oid> = {
                let cb = make_ssh_callbacks();
                tag_remote.connect_auth(git2::Direction::Fetch, Some(cb), None)?;
                let list = tag_remote.list()?;
                let map = list
                    .iter()
                    .filter_map(|h| {
                        h.name()
                            .strip_prefix("refs/tags/")
                            .filter(|n| !n.ends_with("^{}"))
                            .map(|n| (n.to_string(), h.oid()))
                    })
                    .collect::<std::collections::HashMap<_, _>>();
                let _ = tag_remote.disconnect();
                map
            };

            let refspecs: Vec<String> = local
                .iter()
                .filter(|(name, oid)| remote_tags.get(*name) != Some(oid))
                .map(|(t, _)| {
                    let r = format!("refs/tags/{}:refs/tags/{}", t, t);
                    if force {
                        format!("+{}", r)
                    } else {
                        r
                    }
                })
                .collect();

            if !refspecs.is_empty() {
                let refspec_refs: Vec<&str> = refspecs.iter().map(|s| s.as_str()).collect();
                push_checked(&mut tag_remote, &refspec_refs, make_ssh_callbacks())?;
            }
        }

        Ok(())
    }

    /// Remove a mirror by platform and account
    pub fn remove_mirror_by_account(&self, platform: &str, account: &str) -> Result<()> {
        let mut config = self.load_config()?;

        let mirror = config
            .mirrors
            .iter()
            .find(|m| m.platform == platform && m.account_name == account)
            .ok_or_else(|| ToriiError::Mirror("Mirror not found".to_string()))?;

        let remote_name = mirror.name.clone();

        config
            .mirrors
            .retain(|m| !(m.platform == platform && m.account_name == account));
        self.save_config(&config)?;

        let repo = GitRepo::open(&self.repo_path)?;
        repo.repository().remote_delete(&remote_name)?;

        Ok(())
    }

    /// Remove a mirror by name (legacy)
    #[allow(dead_code)]
    pub fn remove_mirror(&self, name: &str) -> Result<()> {
        let mut config = self.load_config()?;

        config.mirrors.retain(|m| m.name != name);
        self.save_config(&config)?;

        let repo = GitRepo::open(&self.repo_path)?;
        repo.repository().remote_delete(name)?;

        Ok(())
    }

    /// Configure autofetch settings
    pub fn configure_autofetch(&self, enable: bool, interval: Option<u32>) -> Result<()> {
        let mut config = self.load_config()?;

        config.autofetch_enabled = enable;
        if let Some(interval_minutes) = interval {
            config.autofetch_interval_minutes = interval_minutes;
        }

        self.save_config(&config)?;

        if enable {
            let duration_str = format_duration(config.autofetch_interval_minutes);
            println!("✅ Autofetch enabled: every {}", duration_str);
            println!("💡 Torii will automatically fetch updates from all mirrors");
        } else {
            println!("❌ Autofetch disabled");
        }

        Ok(())
    }

    /// Show autofetch status
    pub fn show_autofetch_status(&self) -> Result<()> {
        let config = self.load_config()?;

        println!("🔄 Autofetch Configuration:");
        println!();

        if config.autofetch_enabled {
            let duration_str = format_duration(config.autofetch_interval_minutes);
            println!("  Status: ✅ Enabled");
            println!("  Interval: {}", duration_str);
            println!();
            println!(
                "💡 Torii will automatically fetch from all mirrors every {}",
                duration_str
            );
        } else {
            println!("  Status: ❌ Disabled");
            println!();
            println!("💡 Enable with:");
            println!("   torii mirror autofetch --enable --interval <duration>");
            println!("   Examples: 10m, 30s, 2h, 1d");
        }

        Ok(())
    }
}

/// The URL of remote `name`, or `None` when there is no such remote.
fn existing_remote_url(repo: &GitRepo, name: &str) -> Result<Option<String>> {
    match repo.repository().find_remote(name) {
        Ok(remote) => Ok(Some(remote.url().unwrap_or_default().to_string())),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Same repository, ignoring a trailing `/` or `.git`.
fn same_remote_url(a: &str, b: &str) -> bool {
    fn norm(u: &str) -> &str {
        let u = u.trim_end_matches('/');
        u.strip_suffix(".git").unwrap_or(u)
    }
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with_origin(url: Option<&str>) -> (tempfile::TempDir, MirrorManager) {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        if let Some(url) = url {
            repo.remote("origin", url).unwrap();
        }
        let mgr = MirrorManager::new(dir.path()).unwrap();
        (dir, mgr)
    }

    fn add_primary(mgr: &MirrorManager) -> Result<()> {
        mgr.add_mirror(
            "gitlab",
            AccountType::User,
            "me",
            "proj",
            Protocol::SSH,
            true,
        )
    }

    fn origin_url(dir: &tempfile::TempDir) -> String {
        let repo = git2::Repository::open(dir.path()).unwrap();
        let remote = repo.find_remote("origin").unwrap();
        remote.url().unwrap().to_string()
    }

    #[test]
    fn primary_adopts_origin_with_the_same_url() {
        let (dir, mgr) = repo_with_origin(Some("git@gitlab.com:me/proj"));
        add_primary(&mgr).unwrap();
        let cfg = mgr.load_config().unwrap();
        assert_eq!(cfg.mirrors.len(), 1);
        assert_eq!(cfg.mirrors[0].mirror_type, MirrorType::Primary);
        assert_eq!(cfg.mirrors[0].name, "origin");
        // The remote is left exactly as it was.
        assert_eq!(origin_url(&dir), "git@gitlab.com:me/proj");
    }

    #[test]
    fn primary_refuses_origin_pointing_elsewhere() {
        let (dir, mgr) = repo_with_origin(Some("git@github.com:other/proj.git"));
        let err = add_primary(&mgr).unwrap_err().to_string();
        assert!(err.contains("already exists"), "{err}");
        assert!(mgr.load_config().unwrap().mirrors.is_empty());
        assert_eq!(origin_url(&dir), "git@github.com:other/proj.git");
    }

    #[test]
    fn primary_creates_origin_when_missing() {
        let (dir, mgr) = repo_with_origin(None);
        add_primary(&mgr).unwrap();
        assert_eq!(origin_url(&dir), "git@gitlab.com:me/proj.git");
    }

    fn replica(name: &str, url: &str) -> Mirror {
        Mirror {
            name: name.to_string(),
            platform: "local".to_string(),
            account_type: AccountType::User,
            account_name: name.to_string(),
            repo_name: "proj".to_string(),
            url: url.to_string(),
            protocol: Protocol::HTTPS,
            mirror_type: MirrorType::Replica,
            enabled: true,
        }
    }

    #[test]
    fn sync_replicas_reports_each_replica_and_carries_on() {
        let (dir, mgr) = repo_with_origin(None);
        let repo = git2::Repository::open(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        let head = repo
            .commit(Some("HEAD"), &sig, &sig, "first", &tree, &[])
            .unwrap();

        let bare = tempfile::tempdir().unwrap();
        git2::Repository::init_bare(bare.path()).unwrap();
        let url = bare.path().to_str().unwrap();
        repo.remote("good", url).unwrap();
        // `gone` is in mirrors.json but has no git remote.
        mgr.save_config(&MirrorConfig {
            mirrors: vec![replica("gone", url), replica("good", url)],
            autofetch_enabled: false,
            autofetch_interval_minutes: 30,
        })
        .unwrap();

        let results = mgr.sync_replicas(false).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results[0].error.is_some());
        assert_eq!(results[1].error, None);
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        let pushed = git2::Repository::open_bare(bare.path()).unwrap();
        let tip = pushed
            .refname_to_id(&format!("refs/heads/{branch}"))
            .unwrap();
        assert_eq!(tip, head);
    }

    /// A replica that refuses one ref: `blocker` sits where the pushed ref
    /// needs a directory or a file, so the remote cannot create it.
    fn sync_to_refusing_replica(tag: Option<&str>, blocker: &str) -> MirrorSync {
        let (dir, mgr) = repo_with_origin(None);
        let repo = git2::Repository::open(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        repo.commit(Some("refs/heads/main"), &sig, &sig, "first", &tree, &[])
            .unwrap();
        repo.set_head("refs/heads/main").unwrap();
        if let Some(tag) = tag {
            let head = repo.head().unwrap().peel(git2::ObjectType::Commit).unwrap();
            repo.tag_lightweight(tag, &head, false).unwrap();
        }

        let bare_dir = tempfile::tempdir().unwrap();
        let bare = git2::Repository::init_bare(bare_dir.path()).unwrap();
        let tree = bare
            .find_tree(bare.treebuilder(None).unwrap().write().unwrap())
            .unwrap();
        bare.commit(Some(blocker), &sig, &sig, "other", &tree, &[])
            .unwrap();
        let url = bare_dir.path().to_str().unwrap();
        repo.remote("refusing", url).unwrap();
        mgr.save_config(&MirrorConfig {
            mirrors: vec![replica("refusing", url)],
            autofetch_enabled: false,
            autofetch_interval_minutes: 30,
        })
        .unwrap();
        mgr.sync_replicas(true).unwrap().remove(0)
    }

    #[test]
    fn sync_replicas_reports_a_rejected_branch() {
        let r = sync_to_refusing_replica(None, "refs/heads/main/blocker");
        let err = r.error.expect("a rejected branch is not a synced mirror");
        assert!(err.contains("refs/heads/main"), "{err}");
    }

    #[test]
    fn sync_replicas_reports_a_rejected_tag() {
        let r = sync_to_refusing_replica(Some("v1"), "refs/tags/v1/blocker");
        let err = r.error.expect("a rejected tag is not a synced mirror");
        assert!(err.contains("refs/tags/v1"), "{err}");
    }

    #[test]
    fn sync_replicas_is_empty_without_replicas() {
        let (_dir, mgr) = repo_with_origin(None);
        assert!(mgr.sync_replicas(false).unwrap().is_empty());
        assert!(mgr.mirrors().unwrap().is_empty());
    }

    #[test]
    fn remote_urls_compare_without_trailing_git_or_slash() {
        assert!(same_remote_url("https://h/o/r.git", "https://h/o/r/"));
        assert!(!same_remote_url("https://h/o/r.git", "https://h/o/s.git"));
    }
}
