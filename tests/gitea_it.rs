//! Opt-in integration test against a disposable local Gitea instance.
//!
//! AI-generated: 2026-12-31, DeepSeek (deepseek-flash), agent-assisted.
//!
//! This test is ignored on purpose: the default `cargo test` / `just test`
//! lanes never start a container (comment-gate-ok: default lane is 1 ignored in review_257_seam_default.log and review_257_adv_default_lane.log; no mutation row). Run it explicitly with
//! `just test-gitea-it` (or `python3 scripts/gitea_it.py`). The runner
//! preflights Docker/git, pulls the pinned image when missing, and sets
//! `NOA_GITEA_IMAGE`, `NOA_GITEA_IT_RUN_ID` and `NOA_GITEA_IT_TMPDIR` for
//! this test. Running `cargo test --test gitea_it -- --ignored` directly is
//! also supported once the pinned image is already present.
//!
//! # Isolation boundary
//!
//! * One ephemeral Gitea container, pinned by tag and digest in
//!   `DEFAULT_GITEA_IMAGE` (see `scripts/gitea_it.py` for the same pin).
//! * The container is unprivileged: the image's default non-root user,
//!   read-only root filesystem, `--cap-drop=ALL`, `--security-opt=no-new-privileges`,
//!   and memory-backed tmpfs mounts for `/etc/gitea`, `/var/lib/gitea` and `/tmp`.
//!   Gitea's config/database/repositories never touch host disk (comment-gate-ok: container flags have no host bind mounts and only tmpfs mounts, reviewed in review_257_seam.md and review_257_adv.md; no mutation row).
//!   The data tmpfs is intentionally `exec` because Gitea executes its own
//!   generated hooks from it; `/etc/gitea` and `/tmp` remain `noexec`.
//! * Each run gets its own Docker bridge network with IP masquerade disabled,
//!   so the container has no NAT path to external networks. Only
//!   `127.0.0.1:<random port>` is published; SSH, LFS, registration, OpenID
//!   and mail are disabled and Gitea runs in offline mode.
//! * The one-off admin user and its random access token live only in the
//!   container's tmpfs and this process's memory. The admin CLI's stdout is
//!   never printed (comment-gate-ok: admin CLI stdout is withheld, token and secret_key are redacted, per review_257_adv.md and review_257_seam.md; no mutation row); the token is only used in request headers and git's
//!   `http.extraHeader` environment, and is redacted from failures.
//! * Local git work happens in a `tempfile::TempDir` (or under the runner's
//!   temp directory and removed at exit), with the host's global/system git
//!   config and hooks disabled. No production credentials are read.
//!
//! # What is covered (the git contract auto-PR depends on)
//!
//! Create repo with API (auto-init `main`), clone, feature branch, commit,
//! push, read back refs/log/content from a fresh clone, reject a
//! non-fast-forward push without moving the remote ref, delete and recreate a
//! branch, exercise Gitea's PR create/list/get/squash-merge API, and verify
//! branch protection rejects a direct push to `main` even for the owner.
//! It also pins the current `noa pr create --for gitea` boundary: today
//! `ForgeKind::Gitea` has no backend and returns `unsupported forge: gitea`.
//! This is deliberately not a Gitea adapter; see the PR description for the
//! verified Gitea API blueprint and the follow-up boundary (comment-gate-ok: design record evidence/loop_fix/gitea_it_design.md section 5 and review_257_adv.md / review_257_seam.md; no mutation row).

use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};

const DEFAULT_GITEA_IMAGE: &str = "gitea/gitea:29.0.0-rootless@sha256:a9ed3accc5aa651e795321b36a1f615785e32aee89fb33293412b765b14e6e64";
const ADMIN_USER: &str = "noa_it_admin";
const ADMIN_EMAIL: &str = "noa-it@example.invalid";
const REPO_NAME: &str = "gitea-it-repo";
const TOKEN_NAME: &str = "noa-gitea-it";

/// Removes the disposable container and its per-run network even if an
/// assertion panics.
struct ContainerGuard {
    name: String,
    network: String,
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new("docker")
            .args(["network", "rm", &self.network])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "<redacted>");
        }
    }
    out
}

/// Returns at most `max_bytes` of `text` without splitting a UTF-8 character.
fn utf8_prefix(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn gitea_image() -> String {
    env::var("NOA_GITEA_IMAGE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_GITEA_IMAGE.to_string())
}

fn preflight(image: &str) -> Result<()> {
    let docker_version = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
        .map_err(|error| {
            anyhow!(
                "Docker is not available ({error}); run `just test-gitea-it` once Docker is installed"
            )
        })?;
    if !docker_version.status.success() {
        let detail = redact(&String::from_utf8_lossy(&docker_version.stderr), &[]);
        bail!(
            "Docker daemon is not reachable: {}",
            detail.lines().next().unwrap_or("docker version failed")
        );
    }
    let inspect = Command::new("docker")
        .args(["image", "inspect", image])
        .output()
        .context("run docker image inspect")?;
    if !inspect.status.success() {
        bail!(
            "Gitea image {image} is not present locally; run `just test-gitea-it` (pulls the pinned image) or `docker pull {image}`"
        );
    }
    let git_version = Command::new("git")
        .arg("--version")
        .output()
        .map_err(|error| anyhow!("git is not available ({error})"))?;
    if !git_version.status.success() {
        bail!("git --version failed; git is required for this scaffold");
    }
    Ok(())
}

fn free_loopback_port() -> Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).context("reserve a loopback port")?;
    let port = listener
        .local_addr()
        .context("read reserved loopback address")?
        .port();
    drop(listener);
    Ok(port)
}

fn run_id() -> Result<String> {
    let generated = || {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("local-{}-{nanos}", std::process::id())
    };
    let value = env::var("NOA_GITEA_IT_RUN_ID").unwrap_or_else(|_| generated());
    if value.is_empty()
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        bail!("NOA_GITEA_IT_RUN_ID must contain only ASCII letters, digits, '-', '_' or '.'");
    }
    Ok(value)
}

fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|error| anyhow!("entropy unavailable: {error}"))?;
    let mut out = String::with_capacity(bytes * 2);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn container_name(run_id: &str) -> String {
    format!("noa-gitea-it-{run_id}")
}

fn network_name(run_id: &str) -> String {
    format!("noa-gitea-it-net-{run_id}")
}

fn start_gitea(image: &str, run_id: &str, port: u16, secret_key: &str) -> Result<String> {
    let container = container_name(run_id);
    let network = network_name(run_id);
    let label = format!("noa.gitea-it={run_id}");
    let network_output = Command::new("docker")
        .args([
            "network",
            "create",
            "--driver",
            "bridge",
            "--label",
            &label,
            "--opt",
            "com.docker.network.bridge.enable_ip_masquerade=false",
            &network,
        ])
        .stdin(Stdio::null())
        .output()
        .context("run docker network create")?;
    if !network_output.status.success() {
        let detail = redact(
            &String::from_utf8_lossy(&network_output.stderr),
            &[secret_key.to_string()],
        );
        bail!(
            "docker network create failed ({}): {detail}",
            network_output.status
        );
    }
    let root_url = format!("http://127.0.0.1:{port}/");
    let mut cmd = Command::new("docker");
    cmd.args([
        "run",
        "-d",
        "--rm",
        "--pull=never",
        "--name",
        &container,
        "--network",
        &network,
    ])
    .arg("--label")
    .arg(&label)
    .args([
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt",
        "no-new-privileges:true",
        "--publish",
    ])
    .arg(format!("127.0.0.1:{port}:3000"))
    .args([
        "--tmpfs",
        "/etc/gitea:rw,nosuid,nodev,noexec,uid=1000,gid=1000,mode=0700,size=8m",
        "--tmpfs",
        "/var/lib/gitea:rw,exec,nosuid,nodev,uid=1000,gid=1000,mode=0700,size=128m",
        "--tmpfs",
        "/tmp:rw,nosuid,nodev,noexec,size=64m",
    ]);
    let envs = [
        ("GITEA__database__DB_TYPE", "sqlite3".to_string()),
        (
            "GITEA__database__PATH",
            "/var/lib/gitea/gitea.db".to_string(),
        ),
        ("GITEA__security__INSTALL_LOCK", "true".to_string()),
        ("GITEA__security__SECRET_KEY", secret_key.to_string()),
        ("GITEA__server__ROOT_URL", root_url),
        ("GITEA__server__HTTP_ADDR", "0.0.0.0".to_string()),
        ("GITEA__server__HTTP_PORT", "3000".to_string()),
        ("GITEA__server__DISABLE_SSH", "true".to_string()),
        ("GITEA__server__LFS_START_SERVER", "false".to_string()),
        ("GITEA__server__OFFLINE_MODE", "true".to_string()),
        ("GITEA__service__DISABLE_REGISTRATION", "true".to_string()),
        ("GITEA__mailer__ENABLED", "false".to_string()),
        ("GITEA__openid__ENABLE_OPENID_SIGNIN", "false".to_string()),
        ("GITEA__log__MODE", "console".to_string()),
    ];
    for (key, value) in envs {
        cmd.arg("--env").arg(format!("{key}={value}"));
    }
    cmd.arg(image).stdin(Stdio::null());
    let output = cmd.output().context("run docker run")?;
    if !output.status.success() {
        let detail = redact(
            &String::from_utf8_lossy(&output.stderr),
            &[secret_key.to_string()],
        );
        bail!("docker run failed ({}): {detail}", output.status);
    }
    Ok(container)
}

fn docker_logs(container: &str, secrets: &[String]) -> String {
    match Command::new("docker")
        .args(["logs", "--tail", "80", container])
        .output()
    {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            redact(&text, secrets)
        }
        Err(error) => format!("<docker logs failed: {error}>"),
    }
}

async fn wait_ready(
    client: &Client,
    base: &str,
    container: &str,
    secrets: &[String],
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last = String::from("no response yet");
    while Instant::now() < deadline {
        match client.get(format!("{base}/api/v1/version")).send().await {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) => last = format!("HTTP {}", response.status()),
            Err(error) => last = redact(&error.to_string(), secrets),
        }
        let inspect = Command::new("docker")
            .args(["inspect", "-f", "{{.State.Running}}", container])
            .output();
        if let Ok(output) = inspect {
            let state = String::from_utf8_lossy(&output.stdout);
            if output.status.success() && state.trim() == "false" {
                let logs = docker_logs(container, secrets);
                bail!("Gitea container exited during startup ({last}): {logs}");
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let logs = docker_logs(container, secrets);
    bail!("Gitea did not become ready within 60s ({last}); container logs: {logs}");
}

fn create_admin_token(container: &str, secret_key: &str) -> Result<String> {
    let output = Command::new("docker")
        .args([
            "exec",
            container,
            "gitea",
            "admin",
            "user",
            "create",
            "--username",
            ADMIN_USER,
            "--admin",
            "--email",
            ADMIN_EMAIL,
            "--random-password",
            "--must-change-password=false",
            "--access-token",
            "--access-token-name",
            TOKEN_NAME,
            "--access-token-scopes",
            "all",
        ])
        .stdin(Stdio::null())
        .output()
        .context("run docker exec gitea admin user create")?;
    if !output.status.success() {
        let detail = redact(
            &String::from_utf8_lossy(&output.stderr),
            &[secret_key.to_string()],
        );
        bail!("Gitea admin creation failed ({}): {detail}", output.status);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if let Some(token) = line.strip_prefix("Access token was successfully created... ") {
            let token = token.trim();
            if token.is_empty() || token.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
                bail!("Gitea admin CLI returned a malformed access token (value withheld)");
            }
            return Ok(token.to_string());
        }
    }
    bail!("Gitea admin CLI succeeded but its access-token line was not found (output withheld)")
}

struct GitEnv {
    empty_global_config: PathBuf,
    basic_auth: String,
    secrets: Vec<String>,
}

impl GitEnv {
    fn new(empty_global_config: PathBuf, token: &str, secret_key: &str) -> Self {
        let basic_auth =
            base64::engine::general_purpose::STANDARD.encode(format!("{ADMIN_USER}:{token}"));
        let mut secrets = vec![
            token.to_string(),
            basic_auth.clone(),
            secret_key.to_string(),
        ];
        secrets.sort();
        secrets.dedup();
        Self {
            empty_global_config,
            basic_auth,
            secrets,
        }
    }

    fn redact(&self, text: &str) -> String {
        redact(text, &self.secrets)
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", &self.empty_global_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "noa-it")
            .env("GIT_AUTHOR_EMAIL", ADMIN_EMAIL)
            .env("GIT_COMMITTER_NAME", "noa-it")
            .env("GIT_COMMITTER_EMAIL", ADMIN_EMAIL)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {}", self.basic_auth),
            )
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .stdin(Stdio::null());
        cmd
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Result<Output> {
        self.command(cwd)
            .args(args)
            .output()
            .with_context(|| format!("run git {}", args.join(" ")))
    }

    fn run_ok(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        let output = self.run(cwd, args)?;
        if !output.status.success() {
            let detail = self.redact(&format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
            bail!(
                "git {} failed ({}): {detail}",
                args.join(" "),
                output.status
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

struct Api<'a> {
    client: &'a Client,
    base: &'a str,
    token: &'a str,
    secrets: &'a [String],
}

impl<'a> Api<'a> {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, String)> {
        let label = format!("{} {}", method.as_str(), path);
        let mut request = self
            .client
            .request(method, format!("{}{}", self.base, path))
            .header("Authorization", format!("token {}", self.token));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|error| {
            anyhow!(
                "Gitea {label} request failed: {}",
                redact(&error.to_string(), self.secrets)
            )
        })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            anyhow!(
                "Gitea {label} response failed: {}",
                redact(&error.to_string(), self.secrets)
            )
        })?;
        Ok((status, text))
    }

    async fn expect_json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Result<Value> {
        let (status, text) = self.request(method.clone(), path, body).await?;
        if status != expected {
            bail!(
                "Gitea {} {} -> {status} (expected {expected}): {}",
                method.as_str(),
                path,
                redact(utf8_prefix(&text, 500), self.secrets)
            );
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).with_context(|| {
            format!(
                "Gitea {} {} returned non-JSON body (status {status})",
                method.as_str(),
                path
            )
        })
    }
}

fn remote_branch_sha(git: &GitEnv, cwd: &Path, branch: &str) -> Result<String> {
    let output = git.run_ok(
        cwd,
        &["ls-remote", "origin", &format!("refs/heads/{branch}")],
    )?;
    let sha = output
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    if sha.is_empty() {
        bail!("ls-remote returned no ref for {branch}");
    }
    Ok(sha)
}

/// Gitea's branch API expects `/` in branch names percent-encoded inside the
/// path segment, e.g. `feature%2Fauto-pr`.
fn branch_api_path(branch: &str) -> String {
    format!(
        "/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/branches/{}",
        branch.replace('/', "%2F")
    )
}

/// Gitea updates its API database from the post-receive hook through an
/// asynchronous push-update queue. The git remote is immediately authoritative;
/// the API can briefly lag, so poll before asserting API branch state.
async fn wait_branch_absent(api: &Api<'_>, branch: &str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (status, body) = api
            .request(Method::GET, &branch_api_path(branch), None)
            .await?;
        if status == StatusCode::NOT_FOUND {
            return Ok(());
        }
        let current = format!(
            "HTTP {status}: {}",
            redact(utf8_prefix(&body, 200), &api.secrets)
        );
        if Instant::now() >= deadline {
            bail!("branch {branch} was not reported absent within 15s ({current})");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_branch_sha(api: &Api<'_>, branch: &str, expected_sha: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (status, body) = api
            .request(Method::GET, &branch_api_path(branch), None)
            .await?;
        let current = if status == StatusCode::OK {
            let value: Value = serde_json::from_str(&body)
                .with_context(|| format!("Gitea branch {branch} returned non-JSON body"))?;
            let actual = value["commit"]["id"].as_str().map(str::to_string);
            if actual.as_deref() == Some(expected_sha) {
                return Ok(value);
            }
            format!("branch present at {actual:?}")
        } else {
            format!(
                "HTTP {status}: {}",
                redact(utf8_prefix(&body, 200), &api.secrets)
            )
        };
        if Instant::now() >= deadline {
            bail!("branch {branch} did not reach {expected_sha} within 15s ({current})");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn run_noa(args: &[&str], cwd: &Path) -> Result<Output> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_noa"));
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    for key in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "NOA_TOKEN",
        "NOA_API_TOKEN",
        "NOA_GIT_USER",
        "NOA_GIT_PASS",
    ] {
        cmd.env_remove(key);
    }
    cmd.output()
        .with_context(|| format!("run noa {}", args.join(" ")))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in: requires Docker and the pinned Gitea image; run `just test-gitea-it`"]
async fn gitea_local_contract_for_auto_pr_flow() -> Result<()> {
    let image = gitea_image();
    preflight(&image)?;

    let root = match env::var_os("NOA_GITEA_IT_TMPDIR") {
        Some(base) if !base.is_empty() => {
            let base = PathBuf::from(base);
            fs::create_dir_all(&base).context("create NOA_GITEA_IT_TMPDIR")?;
            tempfile::Builder::new()
                .prefix("noa-gitea-it.")
                .tempdir_in(&base)
                .context("create temporary work directory")?
        }
        _ => tempfile::Builder::new()
            .prefix("noa-gitea-it.")
            .tempdir()
            .context("create temporary work directory")?,
    };
    let empty_global_config = root.path().join("empty.gitconfig");
    fs::write(&empty_global_config, "").context("write empty git config")?;

    let run_id = run_id()?;
    let port = free_loopback_port()?;
    let secret_key = random_hex(24)?;
    let container = container_name(&run_id);
    let network = network_name(&run_id);
    let _container_guard = ContainerGuard {
        name: container.clone(),
        network: network.clone(),
    };
    let started = start_gitea(&image, &run_id, port, &secret_key)?;
    if started != container {
        bail!("docker run returned an unexpected container identifier");
    }
    let network_inspect = Command::new("docker")
        .args([
            "network",
            "inspect",
            "-f",
            "{{index .Options \"com.docker.network.bridge.enable_ip_masquerade\"}}",
            &network,
        ])
        .output()
        .context("run docker network inspect")?;
    if !network_inspect.status.success() {
        bail!(
            "docker network inspect failed for the isolated run network: {}",
            redact(
                &String::from_utf8_lossy(&network_inspect.stderr),
                &[secret_key.clone()]
            )
        );
    }
    assert_eq!(
        String::from_utf8_lossy(&network_inspect.stdout).trim(),
        "false",
        "the per-run network must disable IP masquerade"
    );

    let base = format!("http://127.0.0.1:{port}");
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .context("build loopback HTTP client")?;
    wait_ready(&client, &base, &container, &[secret_key.clone()]).await?;

    let token = create_admin_token(&container, &secret_key)?;
    let git = GitEnv::new(empty_global_config, &token, &secret_key);
    let api = Api {
        client: &client,
        base: &base,
        token: &token,
        secrets: &git.secrets,
    };
    let repo_url = format!("{base}/{ADMIN_USER}/{REPO_NAME}.git");

    let created = api
        .expect_json(
            Method::POST,
            "/api/v1/user/repos",
            Some(json!({
                "name": REPO_NAME,
                "auto_init": true,
                "default_branch": "main",
                "private": true,
            })),
            StatusCode::CREATED,
        )
        .await?;
    assert_eq!(created["full_name"], format!("{ADMIN_USER}/{REPO_NAME}"));
    assert_eq!(created["default_branch"], "main");

    let work = root.path().join("work");
    let work_s = work.to_str().context("temporary path is not UTF-8")?;
    git.run_ok(root.path(), &["clone", "--quiet", &repo_url, work_s])?;
    assert!(
        work.join("README.md").is_file(),
        "auto_init should clone a README.md"
    );
    git.run_ok(&work, &["checkout", "-q", "-b", "feature/auto-pr"])?;
    fs::write(work.join("it.txt"), "noa gitea it payload\n")?;
    git.run_ok(&work, &["add", "it.txt"])?;
    git.run_ok(
        &work,
        &["commit", "--no-verify", "-q", "-m", "test: feature push"],
    )?;
    git.run_ok(
        &work,
        &["push", "--no-verify", "-q", "origin", "feature/auto-pr"],
    )?;
    let feature_sha = git
        .run_ok(&work, &["rev-parse", "HEAD"])?
        .trim()
        .to_string();
    assert!(!feature_sha.is_empty());
    assert!(remote_branch_sha(&git, &work, "feature/auto-pr")? == feature_sha);

    let branch = wait_branch_sha(&api, "feature/auto-pr", &feature_sha).await?;
    assert_eq!(branch["name"], "feature/auto-pr");

    let readback = root.path().join("readback");
    let readback_s = readback.to_str().context("temporary path is not UTF-8")?;
    git.run_ok(
        root.path(),
        &[
            "clone",
            "--quiet",
            "--branch",
            "feature/auto-pr",
            "--single-branch",
            &repo_url,
            readback_s,
        ],
    )?;
    assert_eq!(
        git.run_ok(&readback, &["rev-parse", "HEAD"])?.trim(),
        feature_sha
    );
    assert_eq!(
        git.run_ok(&readback, &["log", "-1", "--format=%s"])?.trim(),
        "test: feature push"
    );
    assert_eq!(
        git.run_ok(&readback, &["show", "HEAD:it.txt"])?,
        "noa gitea it payload\n"
    );

    git.run_ok(&work, &["checkout", "-q", "-b", "feature/nonff", "main"])?;
    fs::write(work.join("n.txt"), "one\n")?;
    git.run_ok(&work, &["add", "n.txt"])?;
    git.run_ok(
        &work,
        &["commit", "--no-verify", "-q", "-m", "test: nonff one"],
    )?;
    git.run_ok(
        &work,
        &["push", "--no-verify", "-q", "origin", "feature/nonff"],
    )?;
    let nonff_first = remote_branch_sha(&git, &work, "feature/nonff")?;
    git.run_ok(&work, &["reset", "--hard", "HEAD~1"])?;
    fs::write(work.join("n.txt"), "two\n")?;
    git.run_ok(&work, &["add", "n.txt"])?;
    git.run_ok(
        &work,
        &["commit", "--no-verify", "-q", "-m", "test: nonff two"],
    )?;
    let rejected = git.run(
        &work,
        &["push", "--no-verify", "-q", "origin", "feature/nonff"],
    )?;
    assert!(
        !rejected.status.success(),
        "non-fast-forward push unexpectedly succeeded"
    );
    let stderr = git.redact(&String::from_utf8_lossy(&rejected.stderr));
    assert!(
        stderr.contains("non-fast-forward") || stderr.contains("rejected"),
        "unexpected non-fast-forward rejection: {stderr}"
    );
    assert_eq!(
        remote_branch_sha(&git, &work, "feature/nonff")?,
        nonff_first,
        "rejected push must not move the remote ref"
    );
    wait_branch_sha(&api, "feature/nonff", &nonff_first).await?;

    git.run_ok(&work, &["checkout", "-q", "-b", "feature/recreate", "main"])?;
    fs::write(work.join("r.txt"), "r\n")?;
    git.run_ok(&work, &["add", "r.txt"])?;
    git.run_ok(
        &work,
        &["commit", "--no-verify", "-q", "-m", "test: recreate one"],
    )?;
    git.run_ok(
        &work,
        &["push", "--no-verify", "-q", "origin", "feature/recreate"],
    )?;
    let recreate_sha = remote_branch_sha(&git, &work, "feature/recreate")?;
    git.run_ok(
        &work,
        &[
            "push",
            "--no-verify",
            "-q",
            "origin",
            "--delete",
            "feature/recreate",
        ],
    )?;
    wait_branch_absent(&api, "feature/recreate").await?;
    let empty = git.run_ok(
        &work,
        &["ls-remote", "origin", "refs/heads/feature/recreate"],
    )?;
    assert!(
        empty.trim().is_empty(),
        "deleted branch should not be listed"
    );
    let refspec = format!("{recreate_sha}:refs/heads/feature/recreate");
    git.run_ok(&work, &["push", "--no-verify", "-q", "origin", &refspec])?;
    assert_eq!(
        remote_branch_sha(&git, &work, "feature/recreate")?,
        recreate_sha
    );
    wait_branch_sha(&api, "feature/recreate", &recreate_sha).await?;

    let pr_title = "Gitea IT PR";
    let pr = api
        .expect_json(
            Method::POST,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/pulls"),
            Some(json!({
                "base": "main",
                "head": "feature/auto-pr",
                "title": pr_title,
                "body": "local gitea integration test",
            })),
            StatusCode::CREATED,
        )
        .await?;
    let number = pr["number"]
        .as_u64()
        .ok_or_else(|| anyhow!("PR create response has no number"))?;
    assert_eq!(pr["state"], "open");
    assert_eq!(pr["title"], pr_title);
    let open_prs = api
        .expect_json(
            Method::GET,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/pulls?state=open"),
            None,
            StatusCode::OK,
        )
        .await?;
    assert!(
        open_prs
            .as_array()
            .map(|prs| prs
                .iter()
                .any(|entry| entry["number"].as_u64() == Some(number)))
            .unwrap_or(false),
        "PR list should include the new PR"
    );
    let fetched = api
        .expect_json(
            Method::GET,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/pulls/{number}"),
            None,
            StatusCode::OK,
        )
        .await?;
    assert_eq!(fetched["state"], "open");

    let (merge_status, merge_body) = api
        .request(
            Method::POST,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/pulls/{number}/merge"),
            Some(json!({"Do": "squash", "delete_branch_after_merge": true})),
        )
        .await?;
    assert!(
        merge_status.is_success(),
        "PR merge failed ({merge_status}): {}",
        redact(utf8_prefix(&merge_body, 400), &git.secrets)
    );
    let merged = api
        .expect_json(
            Method::GET,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/pulls/{number}"),
            None,
            StatusCode::OK,
        )
        .await?;
    assert_eq!(merged["merged"].as_bool(), Some(true));
    wait_branch_absent(&api, "feature/auto-pr").await?;
    git.run_ok(&work, &["fetch", "-q", "origin", "main"])?;
    assert_eq!(
        git.run_ok(&work, &["show", "FETCH_HEAD:it.txt"])?,
        "noa gitea it payload\n"
    );

    let main_before = remote_branch_sha(&git, &work, "main")?;
    let protection = api
        .expect_json(
            Method::POST,
            &format!("/api/v1/repos/{ADMIN_USER}/{REPO_NAME}/branch_protections"),
            Some(json!({"rule_name": "main", "enable_push": false})),
            StatusCode::CREATED,
        )
        .await?;
    assert_eq!(protection["rule_name"], "main");
    git.run_ok(&work, &["checkout", "-q", "main"])?;
    git.run_ok(&work, &["reset", "--hard", "FETCH_HEAD"])?;
    fs::write(work.join("it.txt"), "noa gitea it payload\nmain attempt\n")?;
    git.run_ok(&work, &["add", "it.txt"])?;
    git.run_ok(
        &work,
        &["commit", "--no-verify", "-q", "-m", "test: protected push"],
    )?;
    let protected = git.run(&work, &["push", "--no-verify", "-q", "origin", "main"])?;
    assert!(
        !protected.status.success(),
        "push to protected main unexpectedly succeeded"
    );
    let stderr = git.redact(&String::from_utf8_lossy(&protected.stderr));
    assert!(
        stderr.contains("protected branch")
            || stderr.contains("rejected")
            || stderr.contains("pre-receive hook declined"),
        "unexpected protected-branch error: {stderr}"
    );
    assert_eq!(
        remote_branch_sha(&git, &work, "main")?,
        main_before,
        "protected branch ref must not move"
    );
    let protected_branch = wait_branch_sha(&api, "main", &main_before).await?;
    assert_eq!(protected_branch["name"], "main");

    let noa_repo = root.path().join("noa-repo");
    fs::create_dir_all(&noa_repo)?;
    let noa_repo_s = noa_repo.to_str().context("temporary path is not UTF-8")?;
    let init = run_noa(&["init", noa_repo_s, "--no-git"], root.path())?;
    assert!(
        init.status.success(),
        "noa init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let add_remote = run_noa(&["remote", "add", "origin", &repo_url], &noa_repo)?;
    assert!(
        add_remote.status.success(),
        "noa remote add failed: {}",
        String::from_utf8_lossy(&add_remote.stderr)
    );
    let pr_create = run_noa(
        &[
            "pr",
            "create",
            "--remote",
            "origin",
            "--for",
            "gitea",
            "--base",
            "main",
            "--head",
            "feature/auto-pr",
            "--title",
            "Gitea IT boundary",
        ],
        &noa_repo,
    )?;
    assert!(
        !pr_create.status.success(),
        "noa pr create --for gitea unexpectedly succeeded; update this scaffold when a Gitea adapter lands"
    );
    let stderr = redact(&String::from_utf8_lossy(&pr_create.stderr), &git.secrets);
    assert!(
        stderr.contains("unsupported forge: gitea"),
        "unexpected noa pr create error: {stderr}"
    );

    eprintln!(
        "gitea_it: PASS - disposable Gitea served repo {ADMIN_USER}/{REPO_NAME} on loopback; git clone/branch/commit/push/readback/non-ff/delete+recreate, PR create/list/get/squash-merge, branch protection and the noa pr --for gitea boundary were verified"
    );
    Ok(())
}
