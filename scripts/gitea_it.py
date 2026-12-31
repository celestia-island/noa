#!/usr/bin/env python3
"""Run noa's opt-in, local-only Gitea integration test harness.

AI-generated: 2026-12-31, DeepSeek (deepseek-flash), agent-assisted.

The harness validates prerequisites (Docker daemon, git, cargo, and the pinned
Gitea image), creates a unique run id and temporary work directory, then runs
only the ignored `gitea_it` integration test with explicit opt-in. Missing
prerequisites or an unavailable pinned image exit with code 2 without running
any test, so the run can never look green by accident. The test itself starts
one read-only, capability-dropped, tmpfs-backed Gitea container on a random
127.0.0.1 port on a per-run Docker bridge network with IP masquerade disabled,
and always removes the container and network before returning. This script
additionally removes every container and network labelled with its run id on
exit and deletes the temporary work directory; it never prints credentials or
sets production configuration.
"""

from __future__ import annotations

import argparse
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

DEFAULT_GITEA_IMAGE = (
    "gitea/gitea:29.0.0-rootless@"
    "sha256:a9ed3accc5aa651e795321b36a1f615785e32aee89fb33293412b765b14e6e64"
)
SKIP_EXIT = 2
LABEL_KEY = "noa.gitea-it"


def run_quiet(cmd: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, capture_output=True, text=True, check=False)


def preflight(image: str, no_pull: bool) -> bool:
    docker = shutil.which("docker")
    if docker is None:
        print("SKIP: docker CLI is not installed; the opt-in Gitea IT requires Docker.", file=sys.stderr)
        return False
    probe = run_quiet([docker, "version", "--format", "{{.Server.Version}}"])
    if probe.returncode != 0:
        detail = (probe.stderr or probe.stdout).strip().splitlines()
        why = detail[0] if detail else "docker version failed"
        print(f"SKIP: Docker daemon is not reachable ({why}); start Docker and retry.", file=sys.stderr)
        return False

    if shutil.which("git") is None:
        print("SKIP: git is required for the opt-in Gitea IT.", file=sys.stderr)
        return False
    git_probe = run_quiet(["git", "--version"])
    if git_probe.returncode != 0:
        print("SKIP: git --version failed; git is required for the opt-in Gitea IT.", file=sys.stderr)
        return False

    cargo = shutil.which("cargo")
    if cargo is None:
        print("SKIP: cargo is required for the opt-in Gitea IT.", file=sys.stderr)
        return False

    inspect = run_quiet([docker, "image", "inspect", image])
    if inspect.returncode != 0:
        if no_pull:
            print(
                f"ERROR: pinned image {image} is not present locally and pulling is disabled "
                "(NOA_GITEA_IT_NO_PULL/--no-pull).",
                file=sys.stderr,
            )
            return False
        print(f"[gitea-it] Pulling pinned Gitea image (first run only): {image}", flush=True)
        pull = run_quiet([docker, "pull", image])
        if pull.returncode != 0:
            detail = (pull.stderr or pull.stdout).strip().splitlines()
            why = detail[-1] if detail else "docker pull failed"
            print(f"ERROR: failed to pull pinned image {image}: {why}", file=sys.stderr)
            return False
    return True


def saferm(path: Path) -> None:
    try:
        shutil.rmtree(path, ignore_errors=True)
    except Exception as error:  # pragma: no cover - best effort diagnostic only
        print(f"[gitea-it] warning: could not remove temporary directory: {error}", file=sys.stderr)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--no-pull",
        action="store_true",
        help="do not pull the pinned Gitea image when it is missing (exit 2 instead)",
    )
    args = parser.parse_args()

    env_image = os.environ.get("NOA_GITEA_IMAGE", "").strip()
    image = env_image or DEFAULT_GITEA_IMAGE
    if env_image and env_image != DEFAULT_GITEA_IMAGE:
        print(
            "[gitea-it] WARNING: NOA_GITEA_IMAGE overrides the pinned default; "
            "the operator accepts pinning responsibility.",
            file=sys.stderr,
        )
    no_pull = args.no_pull or os.environ.get("NOA_GITEA_IT_NO_PULL", "") == "1"
    if not preflight(image, no_pull):
        return SKIP_EXIT

    cargo = shutil.which("cargo")
    assert cargo is not None  # verified in preflight

    run_id = f"run-{os.getpid()}-{int(time.time() * 1000)}"
    run_dir = Path(tempfile.mkdtemp(prefix="noa-gitea-it."))
    cleaned = False

    def cleanup() -> None:
        nonlocal cleaned
        if cleaned:
            return
        cleaned = True
        docker = shutil.which("docker")
        if docker:
            for noun, ls_cmd, rm_cmd in (
                (
                    "container",
                    [docker, "ps", "-aq", "--filter", f"label={LABEL_KEY}={run_id}"],
                    [docker, "rm", "-f"],
                ),
                (
                    "network",
                    [docker, "network", "ls", "-q", "--filter", f"label={LABEL_KEY}={run_id}"],
                    [docker, "network", "rm"],
                ),
            ):
                try:
                    listed = run_quiet(ls_cmd)
                    ids = [line.strip() for line in listed.stdout.splitlines() if line.strip()]
                    if ids:
                        run_quiet([*rm_cmd, *ids])
                except Exception as error:  # pragma: no cover - cleanup is best effort
                    print(
                        f"[gitea-it] warning: {noun} cleanup failed: {error}",
                        file=sys.stderr,
                    )
        saferm(run_dir)

    def handle_signal(signum: int, _frame: object) -> None:
        raise SystemExit(128 + signum)

    for name in ("SIGTERM", "SIGHUP"):
        signum = getattr(signal, name, None)
        if signum is not None:
            try:
                signal.signal(signum, handle_signal)
            except (ValueError, OSError):
                pass

    repo_root = Path(__file__).resolve().parent.parent
    env = os.environ.copy()
    env["NOA_GITEA_IMAGE"] = image
    env["NOA_GITEA_IT_RUN_ID"] = run_id
    env["NOA_GITEA_IT_TMPDIR"] = str(run_dir)
    cmd = [
        cargo,
        "test",
        "--test",
        "gitea_it",
        "--all-features",
        "--locked",
        "--",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    exit_code = 1
    try:
        print(
            f"[gitea-it] run id {run_id}; disposable container/network labelled {LABEL_KEY}; "
            "loopback publish with IP masquerade disabled; pinned image",
            flush=True,
        )
        completed = subprocess.run(cmd, cwd=str(repo_root), env=env, check=False)
        exit_code = completed.returncode
        if exit_code == 0:
            print("[gitea-it] PASS (local Gitea integration test completed; no product deployment)", flush=True)
        else:
            print(
                f"[gitea-it] FAIL (cargo test exit code {exit_code}); temporary container/network/workdir cleaned up",
                file=sys.stderr,
                flush=True,
            )
        return exit_code
    finally:
        cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
