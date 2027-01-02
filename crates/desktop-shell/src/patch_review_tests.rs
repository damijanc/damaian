//! Spec 120 Task 1 (`docs/specs/120_patch_review_panel/proposal.md`
//! requirement 13, §5.4, §5.6; acceptance 9): a reloaded window reads what
//! became of each file of a patch, and asks for a verification only when one
//! is due. The states themselves are tested in the engine.

use super::tests::{
    get_for_test, isolated_data_dir, percent_encode_for_test, post_fields_for_test, serve_for_test,
};
use super::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use workspace_engine::MockModelAdapter;

static COUNTER: AtomicU64 = AtomicU64::new(1);

struct Shell {
    repo: PathBuf,
    port: u16,
    token: String,
}

/// The session a patch's decisions are recorded in, its task and its id.
struct Patch {
    session_id: String,
    task_id: String,
    id: String,
}

impl Shell {
    /// A repository holding `files`, and a shell serving it.
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        isolated_data_dir();
        let repo = temp_repo(name);
        for (path, content) in files {
            fs::write(repo.join(path), content).unwrap();
        }
        let (port, token) = serve_for_test();
        Self { repo, port, token }
    }

    fn repo_arg(&self) -> String {
        self.repo.to_string_lossy().to_string()
    }

    fn propose(&self, files: &[(&str, &str)]) -> Patch {
        let mut response = "DAMAIAN_EDIT_V1\nSUMMARY: Tune the game\n".to_string();
        for (path, content) in files {
            response.push_str(&format!(
                "FILE: {path}\nSTATUS: modified\nCONTENT:\n{content}END_FILE\n"
            ));
        }
        response.push_str("END_PATCH\n");
        let proposal = engine_for_repo(&self.repo_arg())
            .unwrap()
            .edit_orchestrator
            .propose_edit(
                &self.repo,
                "Tune the game",
                &[],
                None,
                &mut MockModelAdapter::new(&response),
            )
            .expect("the edit should be proposed");
        Patch {
            session_id: proposal.session.id,
            task_id: proposal.task.id,
            id: proposal.patch.id,
        }
    }

    fn get(&self, path: &str, params: &[(&str, &str)]) -> (u16, Value) {
        let query = params
            .iter()
            .map(|(name, value)| format!("{name}={}", percent_encode_for_test(value)))
            .collect::<Vec<_>>()
            .join("&");
        parse(&get_for_test(
            self.port,
            &self.token,
            &format!("{path}?{query}"),
        ))
    }

    /// Posts about one patch and expects it to be accepted.
    fn post(&self, path: &str, patch: &Patch, fields: &[(&str, &str)]) -> Value {
        let repo = self.repo_arg();
        let mut all = vec![("repo", repo.as_str()), ("patch_id", patch.id.as_str())];
        all.extend_from_slice(fields);
        let (status, body) = parse(&post_fields_for_test(self.port, &self.token, path, &all));
        assert_eq!(status, 200, "{path}: {body}");
        body
    }

    fn session(&self, session_id: &str) -> Value {
        let (status, body) = self.get(
            "/api/session",
            &[("repo", &self.repo_arg()), ("session_id", session_id)],
        );
        assert_eq!(status, 200, "{body}");
        body
    }

    fn review(&self, repo: &str, patch_id: &str) -> (u16, Value) {
        self.get(
            "/api/patch-review",
            &[("repo", repo), ("patch_id", patch_id)],
        )
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.repo).ok();
    }
}

fn temp_repo(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let repo = std::env::temp_dir().join(format!(
        "damaian-shell-patch-review-{name}-{}-{now}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(repo.join(".damaian")).unwrap();
    repo
}

fn parse(response: &str) -> (u16, Value) {
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let body = response.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// `[[path, state], …]` of a payload's files.
fn states(files: &Value) -> Value {
    files
        .as_array()
        .unwrap_or_else(|| panic!("a file list, got {files}"))
        .iter()
        .map(|file| json!([file["path"], file["state"]]))
        .collect()
}

/// Every file under `root` with its bytes.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// The files that were added, removed or changed between two snapshots.
fn changed_files(
    before: &BTreeMap<PathBuf, Vec<u8>>,
    after: &BTreeMap<PathBuf, Vec<u8>>,
) -> Vec<PathBuf> {
    before
        .keys()
        .chain(after.keys().filter(|path| !before.contains_key(*path)))
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect()
}

#[test]
fn a_reloaded_session_lists_its_decided_patches_without_diffs() {
    let shell = Shell::new("session", &[("a.js", "a\n"), ("b.js", "b\n")]);
    let patch = shell.propose(&[("a.js", "A\nmore\n"), ("b.js", "B\n")]);
    assert_eq!(shell.session(&patch.session_id)["patches"], json!([]));
    shell.post("/api/apply-patch", &patch, &[]);
    shell.post("/api/rollback-patch", &patch, &[("paths", "b.js")]);

    assert_eq!(
        shell.session(&patch.session_id)["patches"],
        json!([{
            "patchId": patch.id,
            "taskId": patch.task_id,
            "title": "Tune the game",
            "files": [
                {
                    "path": "a.js",
                    "state": "applied",
                    "acceptedHunks": ["hunk_0"],
                    "additions": 2,
                    "deletions": 1,
                },
                {
                    "path": "b.js",
                    "state": "rolled_back",
                    "acceptedHunks": ["hunk_0"],
                    "additions": 1,
                    "deletions": 1,
                },
            ],
        }])
    );
}

#[test]
fn a_session_whose_patch_can_no_longer_be_read_still_loads() {
    let shell = Shell::new("unreadable", &[("a.js", "a\n")]);
    let patch = shell.propose(&[("a.js", "A\n")]);
    shell.post("/api/apply-patch", &patch, &[]);
    let stored = isolated_data_dir()
        .join("patches/pending")
        .join(format!("{}.dpatch", patch.id));
    fs::write(stored, "damaged").unwrap();

    let listed = shell.session(&patch.session_id)["patches"][0].clone();
    assert_eq!(states(&listed["files"]), json!([["a.js", "applied"]]));
    assert!(listed["title"].is_null(), "{listed}");
    assert!(listed["files"][0]["additions"].is_null(), "{listed}");

    let (status, body) = shell.review(&shell.repo_arg(), &patch.id);
    assert_eq!(status, 500, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("can no longer be read"),
        "View says why: {body}"
    );
}

/// Acceptance 9, second half: looking at a patch changes nothing.
#[test]
fn a_patch_review_returns_the_stored_diff_with_states_and_writes_nothing() {
    let shell = Shell::new("review", &[("a.js", "a\n"), ("b.js", "b\n")]);
    let patch = shell.propose(&[("a.js", "A\n"), ("b.js", "B\n")]);
    shell.post("/api/apply-patch", &patch, &[("paths", "a.js")]);
    let before = (snapshot(isolated_data_dir()), snapshot(&shell.repo));

    let (status, body) = shell.review(&shell.repo_arg(), &patch.id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["patchId"], patch.id.as_str());
    assert_eq!(body["summary"], "Tune the game");
    assert_eq!(
        states(&body["files"]),
        json!([["a.js", "applied"], ["b.js", "pending"]])
    );
    assert_eq!(body["files"][0]["acceptedHunks"], json!(["hunk_0"]));
    assert_eq!(body["files"][0]["status"], "modified");
    assert_eq!(body["files"][0]["hunks"][0]["id"], "hunk_0");
    assert!(
        body["files"][0]["diff"].as_str().unwrap().contains("+A"),
        "{body}"
    );
    assert_eq!(body["staleFiles"], json!([]));

    let after = (snapshot(isolated_data_dir()), snapshot(&shell.repo));
    let written = changed_files(&before.0, &after.0)
        .into_iter()
        .chain(changed_files(&before.1, &after.1))
        .collect::<Vec<_>>();
    assert!(
        written.is_empty(),
        "reading a patch must not write: {written:?}"
    );
}

/// Acceptance 9, first half: the patch store is shared by every repository.
#[test]
fn a_patch_review_refuses_a_patch_from_another_repository() {
    let shell = Shell::new("ours", &[("a.js", "a\n")]);
    let patch = shell.propose(&[("a.js", "SECRET_LOOKING_LINE\n")]);
    let other = temp_repo("theirs");

    let (status, body) = shell.review(&other.to_string_lossy(), &patch.id);
    assert_eq!(status, 500, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("belongs to another repository"),
        "{body}"
    );
    assert!(!body.to_string().contains("SECRET_LOOKING_LINE"), "{body}");
    fs::remove_dir_all(other).ok();
}

#[test]
fn a_patch_review_refuses_an_id_that_is_not_one() {
    let shell = Shell::new("bad-id", &[]);
    for id in ["../rejected/patch_1", "patch_unknown"] {
        let (status, body) = shell.review(&shell.repo_arg(), id);
        assert_eq!(status, 500, "{id}: {body}");
        assert!(body["error"].is_string(), "{id}: {body}");
    }
}

#[test]
fn a_patch_review_of_a_stale_patch_carries_the_recorded_changes() {
    let shell = Shell::new("stale", &[("a.js", "a\n"), ("b.js", "b\n")]);
    let patch = shell.propose(&[("a.js", "A\n"), ("b.js", "B\n")]);
    // Attribution counts changes strictly after the patch's millisecond.
    std::thread::sleep(Duration::from_millis(3));
    fs::write(shell.repo.join("a.js"), "mine\n").unwrap();
    let (status, _) = parse(&post_fields_for_test(
        shell.port,
        &shell.token,
        "/api/apply-patch",
        &[
            ("repo", &shell.repo_arg()),
            ("patch_id", &patch.id),
            ("paths", "a.js"),
        ],
    ));
    assert_eq!(status, 409);
    // The record describes the moment of the refusal, not the files now.
    fs::write(shell.repo.join("a.js"), "a\n").unwrap();

    let (status, body) = shell.review(&shell.repo_arg(), &patch.id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        states(&body["files"]),
        json!([["a.js", "superseded"], ["b.js", "superseded"]])
    );
    assert_eq!(body["staleFiles"][0]["path"], "a.js");
    assert!(
        body["staleFiles"][0]["changeDiff"]
            .as_str()
            .unwrap()
            .contains("+mine"),
        "{body}"
    );
}

#[test]
fn a_partly_decided_patch_does_not_offer_its_decided_files_as_pending() {
    let shell = Shell::new("pending", &[("a.js", "a\n"), ("b.js", "b\n")]);
    let patch = shell.propose(&[("a.js", "A\n"), ("b.js", "B\n")]);
    let card = || {
        let (status, body) = shell.get(
            "/api/pending-card",
            &[
                ("session_id", &patch.session_id),
                ("task_id", &patch.task_id),
            ],
        );
        assert_eq!(status, 200, "{body}");
        states(&body["card"]["payload"]["files"])
    };
    assert_eq!(card(), json!([["a.js", "pending"], ["b.js", "pending"]]));
    shell.post("/api/apply-patch", &patch, &[("paths", "a.js")]);
    assert_eq!(card(), json!([["a.js", "applied"], ["b.js", "pending"]]));
}

#[test]
fn a_verification_is_due_only_when_the_patch_was_settled_with_an_applied_file() {
    let shell = Shell::new("due", &[("a.js", "a\n"), ("b.js", "b\n")]);
    let mixed = shell.propose(&[("a.js", "A\n"), ("b.js", "B\n")]);
    let applied = shell.post("/api/apply-patch", &mixed, &[("paths", "a.js")]);
    assert_eq!(applied["verificationDue"], false, "b.js still waits");
    let rejected = shell.post("/api/reject-patch-files", &mixed, &[("paths", "b.js")]);
    assert_eq!(rejected["verificationDue"], true);

    let whole = shell.propose(&[("b.js", "B\n")]);
    let applied = shell.post("/api/apply-patch", &whole, &[]);
    assert_eq!(applied["verificationDue"], true);

    let declined = shell.propose(&[("b.js", "C\n")]);
    let rejected = shell.post("/api/reject-patch-files", &declined, &[("paths", "b.js")]);
    assert_eq!(rejected["verificationDue"], false, "nothing was applied");
}
