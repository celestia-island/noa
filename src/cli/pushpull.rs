use anyhow::Result;
use std::sync::Arc;

use crate::repo::Repository;

fn validate_svn_url(url: &str) -> Result<()> {
    if url.is_empty() {
        anyhow::bail!("empty SVN URL");
    }
    if url.contains('\0') || url.contains('\n') || url.contains('\r') {
        anyhow::bail!("SVN URL contains control characters");
    }
    if url.starts_with('-') {
        anyhow::bail!("SVN URL must not start with '-'");
    }
    if !url.starts_with("http://")
        && !url.starts_with("https://")
        && !url.starts_with("svn://")
        && !url.starts_with("svn+ssh://")
        && !url.starts_with("file://")
    {
        anyhow::bail!("invalid SVN URL format: {url}");
    }
    Ok(())
}

pub(crate) fn inject_git_creds(url: &str) -> String {
    let creds = std::env::var("NOA_GIT_USER")
        .ok()
        .zip(std::env::var("NOA_GIT_PASS").ok());
    inject_creds_into(url, creds.as_ref().map(|(u, p)| (u.as_str(), p.as_str())))
}

/// Pure credential injection: `http(s)://` URLs get `user:pass@` userinfo
/// (the ORIGINAL scheme is preserved — the old code forced https, breaking
/// local http servers); everything else passes through untouched.
fn inject_creds_into(url: &str, creds: Option<(&str, &str)>) -> String {
    let Some((user, pass)) = creds else {
        return url.to_string();
    };
    for scheme in ["https", "http"] {
        let prefix = format!("{scheme}://");
        if let Some(rest) = url.strip_prefix(&prefix) {
            return format!("{scheme}://{user}:{pass}@{rest}");
        }
    }
    url.to_string()
}

pub async fn run_push(remote_name: &str) -> Result<()> {
    let root = Repository::find(std::path::Path::new("."))?;
    let repo = Repository::open(&root)?;
    let remote = repo
        .config
        .get_remote(remote_name)
        .ok_or_else(|| anyhow::anyhow!("remote '{remote_name}' not found"))?
        .clone();
    if remote.protocol == crate::config::RemoteProtocol::Noa {
        anyhow::bail!(
            "remote '{remote_name}' is a noa-server remote: push over the native protocol is not implemented; use a git remote"
        );
    }
    let db = Arc::clone(&repo.db);
    let remote_url = remote.url.clone();
    let remote_name_owned = remote_name.to_string();
    drop(repo);
    crate::git::export_noa_to_git(&root, db).await?;
    crate::git::export::validate_git_url(&remote_url)?;
    let root_push = root.clone();
    let url_for_push = inject_git_creds(&remote_url);
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("git")
            .args(["push", &url_for_push])
            .current_dir(&root_push)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
    })
    .await??;
    if output.status.success() {
        println!("Pushed to {remote_name_owned} ({remote_url})");
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git push failed: {}", stderr.trim());
    }
    Ok(())
}

pub async fn run_pull(remote_name: &str) -> Result<()> {
    let root = Repository::find(std::path::Path::new("."))?;
    let repo = Repository::open(&root)?;
    let remote = repo
        .config
        .get_remote(remote_name)
        .ok_or_else(|| anyhow::anyhow!("remote '{remote_name}' not found"))?
        .clone();
    if remote.protocol == crate::config::RemoteProtocol::Noa {
        // The native lane reopens the repository (redb allows one opener),
        // so release this handle before handing over.
        drop(repo);
        return run_pull_noa(&root, &remote).await;
    }
    crate::git::export::validate_git_url(&remote.url)?;
    let root_pull = root.clone();
    let url_for_pull = inject_git_creds(&remote.url);
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("git")
            .args(["pull", &url_for_pull])
            .current_dir(&root_pull)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
    })
    .await??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("git pull failed: {}", stderr.trim());
    }
    let db = Arc::clone(&repo.db);
    let head_ws = repo.read_head()?;
    let ws_mgr_before = crate::workspace::WorkspaceManager::new(db.clone())?;
    let before_head = ws_mgr_before
        .get(&head_ws)
        .await?
        .map_or_else(crate::snapshot::empty_snapshot_id, |ws| ws.head.clone());
    drop(repo);
    // Compare against the just-imported snapshot — not the HEAD ref — so the
    // verdict reflects what this pull actually did (issue #70). The import
    // advances the HEAD ref, and with it the `default` workspace head; any
    // other workspace keeps its own head and is deliberately left alone.
    let after_head = crate::git::import::import_git_to_noa(&root, db.clone()).await?;
    match after_head {
        Some(snap_id) if snap_id != before_head => {
            println!("Pulled from {remote_name} and re-imported");
        }
        Some(_) => {
            println!("Already up to date.");
        }
        None => {
            println!("Pulled from {remote_name} (no new changes)");
        }
    }
    Ok(())
}

/// Native pull through a noa-server read API (the `remote add --noa` kind).
///
/// The remote URL carries the target: `<server base>/<repo>/<branch>`. The
/// bearer token comes from the environment only and is never persisted.
async fn run_pull_noa(root: &std::path::Path, remote: &crate::config::RemoteConfig) -> Result<()> {
    let (base, repo_name, branch) = crate::remote::split_remote_url(&remote.url)?;
    let token = server_token_from_env().ok_or_else(|| {
        anyhow::anyhow!(
            "noa remote '{}' needs a bearer token: set NOA_SERVER_TOKEN (or NOA_API_TOKEN)",
            remote.name
        )
    })?;
    let outcome = crate::remote::pull_from_server(root, &base, &token, &repo_name, &branch).await?;
    println!(
        "Pulled from {}: {} -> snapshot {} ({} files, {} bytes)",
        remote.name,
        outcome.ref_name,
        outcome.snapshot_id,
        outcome.files_written,
        outcome.bytes_written
    );
    Ok(())
}

/// Bearer token for a noa-server remote: `NOA_SERVER_TOKEN`, falling back to
/// `NOA_API_TOKEN` (the server-side name, convenient on a host that already
/// runs one). Transport-only: never written into the repo config.
pub(crate) fn server_token_from_env() -> Option<String> {
    pick_server_token(
        std::env::var("NOA_SERVER_TOKEN").ok(),
        std::env::var("NOA_API_TOKEN").ok(),
    )
}

fn pick_server_token(server: Option<String>, api: Option<String>) -> Option<String> {
    server
        .into_iter()
        .chain(api)
        .map(|v| v.trim().to_string())
        .find(|v| !v.is_empty())
}

/// Prints the ref list. Names and ids are server-controlled, so both pass
/// through the bearer redaction before reaching stdout: `noa` prints the
/// error chain verbatim and nothing outside the remote module redacts.
fn print_remote_refs(label: &str, refs: &[crate::remote::RemoteRef], token: &str) {
    if refs.is_empty() {
        println!("No remote refs found.");
        return;
    }
    let redact = |text: &str| -> String {
        if token.is_empty() {
            text.to_string()
        } else {
            text.replace(token, "<redacted>")
        }
    };
    println!("Remote refs from {label}:");
    for r in refs {
        // Abbreviate on a char boundary: the id is server-controlled, and a
        // byte slice could split a multi-byte character and panic.
        let short: String = r.commit_hash.chars().take(12).collect();
        println!("  {} -> {}", redact(&r.name), redact(&short));
    }
}

pub async fn run_fetch(target_name: &str) -> Result<()> {
    let root = Repository::find(std::path::Path::new("."))?;
    let repo = Repository::open(&root)?;

    let remote = repo
        .config
        .get_remote(target_name)
        .ok_or_else(|| anyhow::anyhow!("remote '{target_name}' not found"))?
        .clone();

    if remote.protocol == crate::config::RemoteProtocol::Noa {
        let (base, _, _) = crate::remote::split_remote_url(&remote.url)?;
        let token = server_token_from_env().ok_or_else(|| {
            anyhow::anyhow!(
                "noa remote '{target_name}' needs a bearer token: set NOA_SERVER_TOKEN (or NOA_API_TOKEN)"
            )
        })?;
        let backend = crate::remote::NoaServerBackend::new(&base, &token)?;
        let refs = crate::remote::RemoteBackend::list_refs(&backend, "").await?;
        print_remote_refs(target_name, &refs, &token);
        return Ok(());
    }

    let backend = crate::git::GitBackend::new();
    let refs = crate::remote::RemoteBackend::list_refs(&backend, &remote.url).await?;

    print_remote_refs(target_name, &refs, "");
    Ok(())
}

pub async fn run_clone(url: &str, path: &str) -> Result<()> {
    let target = std::path::PathBuf::from(path);
    let canonical = if target.exists() {
        target.canonicalize().unwrap_or(target)
    } else {
        target
    };

    println!("Cloning {} into {} ...", url, canonical.display());

    crate::git::clone_git_to_noa(url, &canonical).await?;

    println!("Cloned and imported into noa: {}", canonical.display());
    println!(".git/ and .noa/ coexist — git manages source, noa manages agent data.");
    Ok(())
}

pub async fn run_clone_svn(url: &str, path: &str) -> Result<()> {
    validate_svn_url(url)?;

    let target = std::path::PathBuf::from(path);
    std::fs::create_dir_all(&target)?;

    let svn_url = if url.ends_with("/trunk") || url.contains("/trunk") {
        url.to_string()
    } else {
        format!("{}/trunk", url.trim_end_matches('/'))
    };

    println!(
        "Exporting from SVN {} into {} ...",
        svn_url,
        target.display()
    );

    let export_output = std::process::Command::new("svn")
        .args(["export", "--force", &svn_url, &target.to_string_lossy()])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("'svn' command not found — please install Subversion")
            } else {
                anyhow::anyhow!("svn export failed: {e}")
            }
        })?;

    if !export_output.status.success() {
        let stderr = String::from_utf8_lossy(&export_output.stderr);
        anyhow::bail!("svn export failed: {}", stderr.trim());
    }

    let git_init = std::process::Command::new("git")
        .args(["init"])
        .current_dir(&target)
        .status()?;
    if !git_init.success() {
        anyhow::bail!("git init failed");
    }

    let git_add = std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(&target)
        .status()?;
    if !git_add.success() {
        anyhow::bail!("git add -A failed");
    }

    let svn_rev_output = std::process::Command::new("svn")
        .args(["info", "--show-item", "revision", &svn_url])
        .output()
        .ok();

    let rev_info = svn_rev_output
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or_else(|| "?".to_string(), |s| s.trim().to_string());

    let commit_msg = format!("imported from SVN {svn_url}@r{rev_info}");

    let git_commit = std::process::Command::new("git")
        .args(["commit", "-m", &commit_msg])
        .current_dir(&target)
        .env("GIT_AUTHOR_NAME", "noa-svn-bridge")
        .env("GIT_AUTHOR_EMAIL", "noa@noa.local")
        .env("GIT_COMMITTER_NAME", "noa-svn-bridge")
        .env("GIT_COMMITTER_EMAIL", "noa@noa.local")
        .status()?;
    if !git_commit.success() {
        anyhow::bail!("git commit failed");
    }

    let remote_config = crate::config::RemoteConfig {
        name: "svn-origin".to_string(),
        url: url.to_string(),
        protocol: crate::config::RemoteProtocol::Svn,
        pr: None,
    };
    let repo = crate::repo::Repository::init_with_remotes(&target, vec![remote_config])?;
    let db = std::sync::Arc::clone(&repo.db);
    let head_snap_id = crate::git::import::import_git_to_noa(&target, std::sync::Arc::clone(&db))
        .await?
        .unwrap_or_else(crate::snapshot::empty_snapshot_id);

    // Update the existing default workspace's head (created by init_with_remotes)
    let ws_mgr = crate::workspace::WorkspaceManager::new(db)?;
    if let Err(e) = ws_mgr.update_head("default", &head_snap_id).await {
        eprintln!("warning: failed to update default workspace head: {e}");
    }

    println!(
        "SVN repository exported and imported into noa: {}",
        target.display()
    );
    println!("Note: This is a one-time import. Use 'svn export' + 'noa snapshot create' for incremental sync.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_svn_url_valid_https() {
        assert!(validate_svn_url("https://svn.example.com/repo").is_ok());
    }

    #[test]
    fn test_validate_svn_url_valid_http() {
        assert!(validate_svn_url("http://svn.example.com/repo").is_ok());
    }

    #[test]
    fn test_validate_svn_url_valid_svn() {
        assert!(validate_svn_url("svn://example.com/repo").is_ok());
    }

    #[test]
    fn test_validate_svn_url_valid_svn_ssh() {
        assert!(validate_svn_url("svn+ssh://example.com/repo").is_ok());
    }

    #[test]
    fn test_validate_svn_url_valid_file() {
        assert!(validate_svn_url("file:///path/to/repo").is_ok());
    }

    #[test]
    fn test_validate_svn_url_empty() {
        assert!(validate_svn_url("").is_err());
    }

    #[test]
    fn test_validate_svn_url_control_chars() {
        assert!(validate_svn_url("http://example.com/repo\n").is_err());
        assert!(validate_svn_url("http://example.com/repo\0").is_err());
    }

    #[test]
    fn test_validate_svn_url_dash_prefix() {
        assert!(validate_svn_url("-http://example.com").is_err());
    }

    #[test]
    fn test_validate_svn_url_invalid_scheme() {
        assert!(validate_svn_url("ftp://example.com/repo").is_err());
        assert!(validate_svn_url("git://example.com/repo").is_err());
    }

    #[test]
    fn server_token_prefers_the_dedicated_variable() {
        assert_eq!(
            pick_server_token(Some(" dedicated ".into()), Some("api".into())),
            Some("dedicated".to_string())
        );
    }

    #[test]
    fn server_token_falls_back_to_the_api_variable() {
        assert_eq!(
            pick_server_token(None, Some(" api ".into())),
            Some("api".to_string())
        );
        assert_eq!(
            pick_server_token(Some("  ".into()), Some("api".into())),
            Some("api".to_string())
        );
    }

    #[test]
    fn server_token_absent_is_none() {
        assert_eq!(pick_server_token(None, None), None);
        assert_eq!(
            pick_server_token(Some(String::new()), Some(String::new())),
            None
        );
    }
}

#[cfg(test)]
mod creds_tests {
    use super::inject_creds_into;

    #[test]
    fn non_http_urls_pass_through_untouched() {
        assert_eq!(
            inject_creds_into("/local/path", Some(("a", "b"))),
            "/local/path"
        );
        assert_eq!(
            inject_creds_into("file:///tmp/x.git", Some(("a", "b"))),
            "file:///tmp/x.git"
        );
        assert_eq!(
            inject_creds_into("ssh://git@h/x.git", Some(("a", "b"))),
            "ssh://git@h/x.git"
        );
    }

    #[test]
    fn no_credentials_passes_through() {
        assert_eq!(
            inject_creds_into("http://127.0.0.1:3490/git/hello", None),
            "http://127.0.0.1:3490/git/hello"
        );
    }

    #[test]
    fn credentials_inject_preserving_the_scheme() {
        assert_eq!(
            inject_creds_into("http://127.0.0.1:3490/git/hello", Some(("agent", "tok"))),
            "http://agent:tok@127.0.0.1:3490/git/hello"
        );
        assert_eq!(
            inject_creds_into("https://example.com/x.git", Some(("agent", "tok"))),
            "https://agent:tok@example.com/x.git"
        );
    }
}
