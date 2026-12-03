//! A temporary repository with a local bare `origin` that Git treats as a
//! github.com remote (spec 37 Task 2; reused by Tasks 4 and 5).
//!
//! `remote.origin.url` is a github.com URL, so `parse_github_remote` accepts
//! it, and a repository-local `url.<bare>.insteadOf` rewrites it to the bare
//! repository for every network command. Nothing reaches github.com.
//!
//! Only `std` is used, so another crate's tests can include this file with
//! `#[path = "…/workspace-engine/tests/support/bare_remote.rs"] mod bare_remote;`.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// The github.com URL the fixture's `origin` claims to be.
pub const GITHUB_URL: &str = "https://github.com/acme/widget.git";

pub struct BareRemote {
    /// Holds `repo`, `origin.git` and anything else the test puts beside them.
    pub base: PathBuf,
    /// The working repository, on `main` with one commit pushed to `origin`.
    pub repo: PathBuf,
    /// The bare repository behind `origin`.
    pub origin: PathBuf,
}

impl BareRemote {
    /// A repository on `main` with one commit, pushed to the bare `origin`.
    /// `origin_head` sets `refs/remotes/origin/HEAD` to `origin/main`; without
    /// it the remote's default branch is unknown locally.
    pub fn new(name: &str, origin_head: bool) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should work")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "damaian-bare-remote-{name}-{now}-{}",
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let repo = base.join("repo");
        let origin = base.join("origin.git");
        fs::create_dir_all(&repo).unwrap();
        let fixture = Self { base, repo, origin };
        fixture
            .git_in(
                &fixture.base,
                &[
                    "init",
                    "--bare",
                    "-q",
                    "--initial-branch=main",
                    fixture.origin.to_str().unwrap(),
                ],
            )
            .expect_ok("init --bare");
        fixture.git(&["init", "-q", "--initial-branch=main"]);
        fixture.git(&["config", "user.name", "Damaian Test"]);
        fixture.git(&["config", "user.email", "test@example.invalid"]);
        fixture.git(&["config", "commit.gpgsign", "false"]);
        fixture.git(&["config", "gc.auto", "0"]);
        fixture.git(&["remote", "add", "origin", GITHUB_URL]);
        let rewrite = format!("url.{}.insteadOf", fixture.origin.display());
        fixture.git(&["config", &rewrite, GITHUB_URL]);
        fixture.commit("README.md", "readme\n", "initial");
        fixture.git(&["push", "-q", "-u", "origin", "main"]);
        if origin_head {
            fixture.git(&[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ]);
        }
        fixture
    }

    fn git_in(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git should run")
    }

    /// Run Git in the working repository and return trimmed stdout.
    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
            .expect_ok(&format!("{args:?}"))
    }

    /// Run Git in the bare `origin` and return trimmed stdout.
    pub fn origin_git(&self, args: &[&str]) -> String {
        self.git_in(&self.origin, args)
            .expect_ok(&format!("origin {args:?}"))
    }

    pub fn write(&self, path: &str, content: &str) {
        let path = self.repo.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    pub fn commit(&self, path: &str, content: &str, message: &str) -> String {
        self.write(path, content);
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", message]);
        self.head()
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    /// The bare origin's `refs/heads/<branch>`, or `None` when absent.
    pub fn origin_branch(&self, branch: &str) -> Option<String> {
        let output = self.git_in(
            &self.origin,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        );
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Put a commit on `origin`'s `branch` that the working repository does
    /// not have, through a second clone, as another person pushing would.
    pub fn push_from_elsewhere(&self, branch: &str, path: &str, message: &str) -> String {
        let other = self
            .base
            .join(format!("other-{}", COUNTER.fetch_add(1, Ordering::Relaxed)));
        self.git_in(
            &self.base,
            &[
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        )
        .expect_ok("clone");
        let run = |args: &[&str]| {
            self.git_in(&other, args)
                .expect_ok(&format!("other {args:?}"))
        };
        run(&["config", "user.name", "Someone Else"]);
        run(&["config", "user.email", "else@example.invalid"]);
        run(&["config", "commit.gpgsign", "false"]);
        run(&["checkout", "-q", branch]);
        fs::write(other.join(path), format!("{message}\n")).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", message]);
        run(&["push", "-q", "origin", branch]);
        run(&["rev-parse", "HEAD"])
    }

    pub fn cleanup(&self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

trait ExpectOk {
    fn expect_ok(self, what: &str) -> String;
}

impl ExpectOk for Output {
    fn expect_ok(self, what: &str) -> String {
        assert!(
            self.status.success(),
            "git {what} failed: {}",
            String::from_utf8_lossy(&self.stderr)
        );
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }
}
