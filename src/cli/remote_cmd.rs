use anyhow::Result;

use crate::{
    config::{RemoteConfig, RemoteProtocol},
    repo::Repository,
};

/// Adds a git remote (the default; URL validated like every git URL).
pub fn run_add(repo: &mut Repository, name: &str, url: &str) -> Result<()> {
    crate::git::export::validate_git_url(url)?;
    add_remote(repo, name, url, RemoteProtocol::Git)
}

/// Adds a noa-server remote spoken to through the native read API. The URL
/// is `<server base>/<repo>/<branch>` (see [`crate::remote::split_remote_url`]).
pub fn run_add_noa(repo: &mut Repository, name: &str, url: &str) -> Result<()> {
    crate::remote::split_remote_url(url)?;
    add_remote(repo, name, url, RemoteProtocol::Noa)
}

fn add_remote(
    repo: &mut Repository,
    name: &str,
    url: &str,
    protocol: RemoteProtocol,
) -> Result<()> {
    repo.config.add_remote(RemoteConfig {
        name: name.to_string(),
        url: url.to_string(),
        protocol,
        pr: None,
    });
    repo.save_config()?;
    match protocol {
        RemoteProtocol::Git => println!("Added remote '{name}' -> {url}"),
        _ => println!("Added remote '{name}' -> {url} ({protocol})"),
    }
    Ok(())
}

pub fn run_remove(repo: &mut Repository, name: &str) -> Result<()> {
    repo.config.remove_remote(name);
    repo.save_config()?;
    println!("Removed remote '{name}'");
    Ok(())
}

pub fn run_list(repo: &Repository) -> Result<()> {
    if repo.config.remotes.is_empty() {
        println!("No remotes configured.");
        return Ok(());
    }
    for remote in &repo.config.remotes {
        println!("{}\t{} ({})", remote.name, remote.url, remote.protocol);
    }
    Ok(())
}
