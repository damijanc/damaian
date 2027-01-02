use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use workspace_engine::{
    ApprovalCause, AuditLog, CancelToken, ChatTurnOptions, ChatTurnResult, ClientError,
    CommandPolicy, CommandRisk, Config, ConfigOverlay, ConfigScope, DEFAULT_CONTEXT_TOKEN_BUDGET,
    IndexCache, MAX_STORED_THINKING_CHARS, McpClient, McpServerConfig, McpTransport,
    MessageThinking, MockModelAdapter, MockModelTransport, ModelAdapter, ModelMessage,
    ModelProviderConfig, ModelRequest, ModelTransport, OpenAICompatibleAdapter, PatchEngine,
    PatchStore, PathPolicy, PhaseKind, ProjectIndexer, ProposedChange, Result,
    ResumeDecisionOptions, SecretScanner, SessionStore, TaskStatus, TokenUsage, ToolCall,
    TurnProgress, TurnSink, UsageSource, WebDiagnosticCall, WebDiagnosticReport,
    WebDiagnosticsRunner, WebDiagnosticsRunnerHandle, WorkspaceEngine, builtin_token_defaults,
    extract_model_tokens, model_request_json, parse_generated_edit,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);
const AWS_ACCESS_KEY: &str = "AKIAIOSFODNN7EXAMPLE";

fn temp_dir(name: &str) -> PathBuf {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock should work")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "damaian-rust-{name}-{now}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

fn write_fixture(root: &Path, relative_path: &str, content: &str) {
    let path = root.join(relative_path);
    fs::create_dir_all(path.parent().expect("fixture should have parent")).unwrap();
    fs::write(path, content).unwrap();
}

fn run_git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()
        .expect("git should run");
    assert!(status.success(), "git {:?} failed", args);
}

/// Every test here builds a throwaway repository, and registering an FSEvents
/// watcher for each one costs seconds of waiting on `fseventsd` for freshness
/// no test in this file needs. `index_cache_picks_up_file_changes_via_watcher`
/// is the exception and turns it back on.
fn test_config(repo: &Path) -> Config {
    Config {
        data_dir: repo.join(".damaian"),
        enable_index_watcher: false,
        require_approval_for_file_edits: true,
        ..Config::default()
    }
}

fn test_audit(repo: &Path, scanner: SecretScanner) -> AuditLog {
    AuditLog::new(repo.join(".damaian"), true, scanner)
}

#[test]
fn redacts_credential_assignments() {
    let scanner = SecretScanner::default();
    let result = scanner.redact("api_key = \"sk_test_12345678901234567890\"");

    assert!(result.text.contains("api_key = \""));
    assert!(result.text.contains("[REDACTED_"));
    assert_eq!(result.findings.len(), 1);
}

#[test]
fn ignores_documentation_placeholder_credentials() {
    let scanner = SecretScanner::default();
    // Every setup README carries lines like these. They are instructions, not
    // credentials, and blocking them is what made `apply selected` unusable.
    for line in [
        "export DEEPSEEK_API_KEY=\"your-deepseek-api-key\"",
        "OPENAI_API_KEY=<your-api-key-here>",
        "password: ${DB_PASSWORD}",
        "api_key = $OPENAI_API_KEY",
        "client_secret: changeme-please",
        "token: xxxxxxxxxxxxxxxx",
        "password = {{ vault_password }}",
        "model_api_key_env=keychain:model-api-key",
        "access_token: REPLACE_WITH_YOUR_TOKEN",
    ] {
        assert!(
            scanner.scan(line).is_empty(),
            "documentation placeholder should not be flagged: {line}"
        );
    }
}

#[test]
fn ignores_runtime_credential_assignments_in_source_code() {
    let scanner = SecretScanner::default();
    for line in [
        "const password = passwordInput.value;",
        "const token = window.localStorage.token;",
        "password = getPassword();",
        "client_secret = config.oauth.clientSecret;",
        // Spec 84: a closure and a borrow are code, not credentials.
        "    let mut on_token = |_token: &str| {};",
        "let token = &token_slot;",
    ] {
        assert!(
            scanner.scan(line).is_empty(),
            "runtime expression should not be flagged: {line}"
        );
    }
}

#[test]
fn still_detects_real_credential_assignments_next_to_placeholders() {
    let scanner = SecretScanner::default();
    let findings = scanner.scan(concat!(
        "# Set your key:\n",
        "export API_KEY=\"your-api-key-here\"\n",
        "password = \"hunter2-correct-horse\"\n",
        "token = unquoted-real-secret\n",
    ));

    assert_eq!(findings.len(), 2, "only real credentials should be found");
    assert_eq!(findings[0].category, "credential_assignment");
    assert_eq!(findings[1].category, "credential_assignment");
}

#[test]
fn detects_private_keys() {
    let scanner = SecretScanner::default();
    let secret = "-----BEGIN PRIVATE KEY-----\nabc123\n-----END PRIVATE KEY-----";
    let findings = scanner.scan(secret);

    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].category, "private_key");
}

#[test]
fn redacts_jwts() {
    let scanner = SecretScanner::default();
    let jwt = concat!(
        "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.",
        "eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkRhbWFpYW4iLCJpYXQiOjE1MTYyMzkwMjJ9.",
        "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
    );
    let result = scanner.redact(&format!("jwt={jwt}"));

    assert!(result.text.contains("[REDACTED_JWT_"));
    assert!(!result.text.contains(jwt));
    assert_eq!(result.findings[0].category, "jwt");
}

#[test]
fn redacts_gcp_api_keys() {
    let scanner = SecretScanner::default();
    let key = "AIza12345678901234567890123456789012345";
    let result = scanner.redact(&format!("gcp={key}"));

    assert!(result.text.contains("[REDACTED_GCP_API_KEY_"));
    assert!(!result.text.contains(key));
    assert_eq!(result.findings[0].category, "gcp_api_key");
}

#[test]
fn redacts_azure_account_keys() {
    let scanner = SecretScanner::default();
    let key = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+/abcd==";
    let result = scanner.redact(&format!(
        "DefaultEndpointsProtocol=https;AccountName=test;AccountKey={key};EndpointSuffix=core.windows.net"
    ));

    assert!(result.text.contains("[REDACTED_AZURE_ACCOUNT_KEY_"));
    assert!(!result.text.contains(key));
    assert_eq!(result.findings[0].category, "azure_account_key");
}

#[test]
fn redacts_slack_xoxa_tokens() {
    let scanner = SecretScanner::default();
    let token = "xoxa-2-123456789012-123456789012-abcdefghijklmnopqrstuvwx";
    let result = scanner.redact(&format!("slack={token}"));

    assert!(result.text.contains("[REDACTED_GENERIC_API_KEY_"));
    assert!(!result.text.contains(token));
}

#[test]
fn redacts_slack_xoxr_tokens() {
    let scanner = SecretScanner::default();
    let token = "xoxr-2-123456789012-123456789012-abcdefghijklmnopqrstuvwx";
    let result = scanner.redact(&format!("slack={token}"));

    assert!(result.text.contains("[REDACTED_GENERIC_API_KEY_"));
    assert!(!result.text.contains(token));
}

#[test]
fn redacts_slack_xoxs_tokens() {
    let scanner = SecretScanner::default();
    let token = "xoxs-2-123456789012-123456789012-abcdefghijklmnopqrstuvwx";
    let result = scanner.redact(&format!("slack={token}"));

    assert!(result.text.contains("[REDACTED_GENERIC_API_KEY_"));
    assert!(!result.text.contains(token));
}

#[test]
fn redacts_github_tokens_in_url_paths() {
    let scanner = SecretScanner::default();
    for token in [
        "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz",
    ] {
        let result = scanner.redact(&format!("http://localhost:5001/{token}.js:12"));

        assert!(!result.text.contains(token), "{}", result.text);
        assert!(
            result
                .text
                .starts_with("http://localhost:5001/[REDACTED_GENERIC_API_KEY_"),
            "{}",
            result.text
        );
        assert!(result.text.ends_with("]:12"), "{}", result.text);
    }
}

#[test]
fn redacts_tokens_at_the_start_of_a_file_path_segment() {
    let scanner = SecretScanner::default();
    // Split so GitHub push protection does not flag this fake token as a real Slack secret.
    let token = concat!(
        "xox",
        "b-123456789012-123456789012-abcdefghijklmnopqrstuvwx"
    );
    let result = scanner.redact(&format!("cat /tmp/{token}"));

    assert!(!result.text.contains(token), "{}", result.text);
    assert!(
        result
            .text
            .starts_with("cat /tmp/[REDACTED_GENERIC_API_KEY_"),
        "{}",
        result.text
    );
}

#[test]
fn does_not_redact_short_prefixes_at_the_start_of_path_segments() {
    let scanner = SecretScanner::default();
    for text in [
        "src/risk_management_module_name.rs",
        "/usr/lib/pkg-config-something-long",
        "docs/specs/skills_and_workflows_long.md",
        "http://host/desk/pkg_manager_settings_x",
    ] {
        let result = scanner.redact(text);

        assert_eq!(result.text, text);
        assert!(result.findings.is_empty(), "{text}: {:?}", result.findings);
    }
}

#[test]
fn scans_non_ascii_text_without_panicking() {
    let scanner = SecretScanner::default();
    let result = scanner.redact("AI Coding Assistant Client — Must-Have Features");

    assert_eq!(result.findings.len(), 0);
}

#[test]
fn denies_symlink_traversal_outside_selected_repository() {
    let root = temp_dir("path-policy");
    let repo = root.join("repo");
    let outside = root.join("outside");
    write_fixture(&repo, "src/app.js", "console.log(\"ok\");");
    write_fixture(&outside, "secret.txt", "password=supersecret");
    std::os::unix::fs::symlink(outside.join("secret.txt"), repo.join("linked-secret.txt")).unwrap();

    let config = Config {
        allowed_roots: vec![repo.clone()],
        data_dir: repo.join(".damaian"),
        ..Config::default()
    };
    let policy = PathPolicy::new(&config);
    let error = policy
        .resolve_existing(&repo, "linked-secret.txt", false)
        .expect_err("symlink should be denied");
    assert!(matches!(error, ClientError::AccessDenied(_)));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn allows_path_outside_repository_when_explicitly_permitted() {
    let root = temp_dir("path-policy-permitted");
    let repo = root.join("repo");
    let outside = root.join("outside");
    write_fixture(&repo, "src/app.js", "console.log(\"ok\");");
    write_fixture(&outside, "notes.txt", "pinned by the user");

    let config = Config {
        allowed_roots: vec![repo.clone()],
        data_dir: repo.join(".damaian"),
        ..Config::default()
    };
    let policy = PathPolicy::new(&config);
    let resolved = policy
        .resolve_existing(&repo, outside.join("notes.txt"), true)
        .expect("explicitly permitted path outside the repo should resolve");
    assert_eq!(
        resolved.relative_path,
        fs::canonicalize(outside.join("notes.txt"))
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_patch_creation_for_symlink_write_target_outside_repository() {
    let root = temp_dir("patch-symlink");
    let repo = root.join("repo");
    let outside = root.join("outside");
    write_fixture(&repo, "src/app.js", "console.log(\"ok\");");
    write_fixture(&outside, "secret.txt", "password=supersecret");
    std::os::unix::fs::symlink(outside.join("secret.txt"), repo.join("linked-secret.txt")).unwrap();

    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let path_policy = PathPolicy::new(&config);
    let error = path_policy
        .resolve_for_write(&repo, "linked-secret.txt")
        .expect_err("symlink write target should be denied");
    assert!(matches!(error, ClientError::AccessDenied(_)));

    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        path_policy,
    );
    let error = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "linked-secret.txt".to_string(),
                new_content: "safe replacement\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "replace linked file",
        )
        .expect_err("patch creation should not read through symlink");
    assert!(matches!(error, ClientError::AccessDenied(_)));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn marks_restricted_dotenv_files() {
    let policy = PathPolicy::unrestricted();
    assert!(policy.is_restricted(".env", false));
    assert!(!policy.is_restricted("src/app.js", false));
}

/// A keyword hit's range is sent to the model whole, so it must stay small in
/// a file of long lines, where a window of lines that suits code (60 lines)
/// once ran to about 40 KB and alone overflowed a 10k-token request window.
#[test]
fn a_keyword_hit_in_a_file_of_long_lines_stays_small() {
    let repo = temp_dir("long-lines");
    let line = "line of text that makes a read large ".repeat(15);
    write_fixture(&repo, "big.txt", &format!("{line}\n").repeat(400));

    let scanner = SecretScanner::default();
    let indexer = ProjectIndexer::new(
        test_config(&repo),
        scanner.clone(),
        test_audit(&repo, scanner),
    );
    let index = indexer.index_repository(&repo).unwrap();
    let hit = index
        .keyword_search("read large", 1)
        .into_iter()
        .next()
        .expect("the file matches");
    let lines = hit.lines.expect("a keyword hit reports its lines");
    let covered = lines.end - lines.start + 1;
    assert!(
        covered * (line.len() + 1) <= 6 * 1024,
        "the hit covers {covered} lines of {} bytes: {lines:?}",
        line.len() + 1
    );
    assert!(covered >= 1, "the first match stays");

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn indexes_source_files_while_respecting_gitignore_and_redacting_secrets() {
    let repo = temp_dir("indexer");
    write_fixture(&repo, ".gitignore", "dist/\nignored.js\n");
    write_fixture(
        &repo,
        "src/auth.js",
        "export function login() { return true; }\n",
    );
    write_fixture(&repo, "dist/bundle.js", "generated");
    write_fixture(&repo, "ignored.js", "ignored");
    write_fixture(
        &repo,
        "src/secret.js",
        "const api_key = \"sk_test_12345678901234567890\";\n",
    );

    let scanner = SecretScanner::default();
    let indexer = ProjectIndexer::new(
        test_config(&repo),
        scanner.clone(),
        test_audit(&repo, scanner),
    );
    let index = indexer.index_repository(&repo).unwrap();
    let files = index
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();

    assert_eq!(files, vec!["src/auth.js", "src/secret.js"]);
    assert!(
        index
            .skipped
            .iter()
            .any(|file| file.path == "dist" || file.path == "dist/bundle.js")
    );
    let secret_file = index
        .files
        .iter()
        .find(|file| file.path == "src/secret.js")
        .expect("secret-bearing file should be indexed with redaction");
    assert!(
        secret_file
            .chunks
            .iter()
            .all(|chunk| !chunk.text.contains("sk_test_12345678901234567890"))
    );
    assert!(
        secret_file
            .chunks
            .iter()
            .any(|chunk| chunk.text.contains("[REDACTED_"))
    );
    assert_eq!(index.keyword_search("login", 1)[0].path, "src/auth.js");

    fs::remove_dir_all(repo).unwrap();
}

/// Polls the cached index until `present` is indexed and `absent` is gone, or
/// `attempts` 100ms rounds have passed. Returns whether it happened.
fn poll_for(
    indexer: &ProjectIndexer,
    repo: &Path,
    present: &str,
    absent: &str,
    attempts: u32,
) -> bool {
    for _ in 0..attempts {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let refreshed = IndexCache::get_or_build(indexer, repo).unwrap();
        if refreshed.keyword_search(present, 1).len() == 1
            && refreshed.keyword_search(absent, 1).is_empty()
        {
            return true;
        }
    }
    false
}

#[test]
fn index_cache_picks_up_file_changes_via_watcher_without_full_rescan() {
    let repo = temp_dir("index-cache-watcher");
    write_fixture(&repo, "src/app.js", "export const value = \"original\";\n");

    let scanner = SecretScanner::default();
    let indexer = ProjectIndexer::new(
        Config {
            enable_index_watcher: true,
            ..test_config(&repo)
        },
        scanner.clone(),
        test_audit(&repo, scanner),
    );

    let first = IndexCache::get_or_build(&indexer, &repo).unwrap();
    assert_eq!(first.keyword_search("original", 1).len(), 1);

    // Registering the watcher is asynchronous — `get_or_build` returns without
    // waiting for `fseventsd`, which can take ten seconds or more — so this
    // first change may land inside the registration window and be reported by
    // nobody. The watcher covers that by marking the index stale once it is
    // live, so the change surfaces either way. Bound generously: a tighter one
    // would measure how busy `fseventsd` is, not whether watching works.
    fs::write(
        repo.join("src/app.js"),
        "export const value = \"updated\";\n",
    )
    .unwrap();
    assert!(
        poll_for(&indexer, &repo, "updated", "original", 600),
        "expected the change made during watcher startup to surface within 60 seconds"
    );

    // The watcher is demonstrably live now, and the rescan it forced on
    // startup has already happened — the next periodic one is five minutes
    // out. So this second change can only reach the index through a watch
    // event, which is what this test exists to prove.
    fs::write(
        repo.join("src/app.js"),
        "export const value = \"watched\";\n",
    )
    .unwrap();
    assert!(
        poll_for(&indexer, &repo, "watched", "updated", 100),
        "expected the watcher to reindex the changed file without a full rescan"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn classifies_command_risk() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        ..Config::default()
    });

    let root = Path::new("/tmp/damaian-test");
    assert_eq!(
        policy.classify("git status --short", root).risk,
        CommandRisk::Low
    );
    // Requirement 5 of spec 64: `git show` asks now; `git log --stat`
    // stays read-only.
    assert_eq!(
        policy.classify("git log --stat", root).risk,
        CommandRisk::Low
    );
    assert_eq!(policy.classify("npm test", root).risk, CommandRisk::Medium);
    assert_eq!(policy.classify("rm -rf .", root).risk, CommandRisk::Blocked);
    // Spec 70 requirement 7 admits a bare `| head`; a filter that is not
    // admitted still asks.
    assert_eq!(policy.classify("ls | head", root).risk, CommandRisk::Low);
    assert_eq!(
        policy.classify("ls | xargs cat", root).risk,
        CommandRisk::High
    );
}

#[test]
fn classifies_docker_commands_as_approval_gated_high_risk() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        require_approval_for_risky_commands: false,
        ..Config::default()
    });
    let root = Path::new("/tmp/damaian-test");

    for command in ["docker ps", "docker compose up -d", "docker-compose ps"] {
        let classification = policy.classify(command, root);
        assert_eq!(classification.risk, CommandRisk::High);
        assert!(classification.requires_approval);
        assert!(classification.may_use_network);
        assert!(classification.causes.contains(&ApprovalCause::Docker));
        assert!(classification.expected_effects.contains("Docker daemon"));
    }
}

#[test]
fn docker_blocklist_takes_precedence() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        command_blocklist: vec!["docker".to_string()],
        ..Config::default()
    });
    let root = Path::new("/tmp/damaian-test");

    let classification = policy.classify("docker ps", root);

    assert_eq!(classification.risk, CommandRisk::Blocked);
    assert!(classification.blocked);
    assert!(classification.requires_approval);
}

#[test]
fn docker_allowlist_is_exact_command_only() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        command_allowlist: vec!["docker ps".to_string()],
        ..Config::default()
    });
    let root = Path::new("/tmp/damaian-test");

    let allowed = policy.classify("docker ps", root);
    assert_eq!(allowed.risk, CommandRisk::Low);
    assert!(!allowed.requires_approval);

    for command in ["docker ps -a", "docker compose ps"] {
        let classification = policy.classify(command, root);
        assert_eq!(classification.risk, CommandRisk::High);
        assert!(classification.requires_approval);
    }
}

#[test]
fn allowlist_does_not_bypass_shell_control_detection() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        command_allowlist: vec!["npm test".to_string()],
        ..Config::default()
    });

    let root = Path::new("/tmp/damaian-test");
    assert_eq!(policy.classify("npm test", root).risk, CommandRisk::Low);
    let chained = policy.classify("npm test\ncat /etc/passwd", root);
    assert_eq!(chained.risk, CommandRisk::High);
    assert!(chained.requires_approval);
    // Every part of a chain is decided (spec 111 D3): the allowed `npm test`
    // does not carry the chain, and its `rm -rf ~` is Damaian's built-in block.
    let destructive = policy.classify("npm test; rm -rf ~", root);
    assert!(destructive.blocked, "{destructive:?}");
}

#[test]
fn escalates_approval_for_commands_referencing_paths_outside_repo() {
    let policy = CommandPolicy::new(Config {
        data_dir: PathBuf::from("/tmp/damaian-test"),
        ..Config::default()
    });
    let root = Path::new("/Users/example/project");

    let classification = policy.classify("ls ../outside", root);
    assert_eq!(classification.risk, CommandRisk::Medium);
    assert!(classification.requires_approval);
    assert!(
        classification
            .causes
            .iter()
            .any(|cause| matches!(cause, ApprovalCause::OutsideRepository { .. }))
    );

    let inside = policy.classify("ls src", root);
    assert_eq!(inside.risk, CommandRisk::Low);
    assert!(!inside.requires_approval);
    assert!(
        !inside
            .causes
            .iter()
            .any(|cause| matches!(cause, ApprovalCause::OutsideRepository { .. }))
    );
}

#[test]
fn creates_diff_and_applies_approved_changes_safely() {
    let repo = temp_dir("patch");
    write_fixture(&repo, "src/app.js", "export const value = 1;\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content: "export const value = 2;\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            Some("task_1"),
            "Update value",
        )
        .unwrap();

    assert!(patch.files[0].diff.contains("-export const value = 1;"));
    assert!(patch.files[0].diff.contains("+export const value = 2;"));

    let result = engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();
    assert_eq!(result.applied_files, vec!["src/app.js"]);
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        "export const value = 2;\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn supports_adding_files_in_new_directories() {
    let repo = temp_dir("patch-new-file");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/features/new-file.js".to_string(),
                new_content: "export const ready = true;\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            Some("task_2"),
            "Add feature file",
        )
        .unwrap();

    let result = engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();
    assert_eq!(result.applied_files, vec!["src/features/new-file.js"]);
    assert_eq!(
        fs::read_to_string(repo.join("src/features/new-file.js")).unwrap(),
        "export const ready = true;\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn applies_only_selected_hunk_and_allows_rollback_afterward() {
    let repo = temp_dir("patch-partial-hunk");
    let old_content: String = (1..=30).map(|n| format!("line{n}\n")).collect();
    write_fixture(&repo, "src/app.js", &old_content);
    let mut new_lines: Vec<String> = (1..=30).map(|n| format!("line{n}\n")).collect();
    new_lines[1] = "CHANGED_2\n".to_string();
    new_lines[27] = "CHANGED_28\n".to_string();
    let new_content = new_lines.concat();

    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content: new_content.clone(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "two separate changes",
        )
        .unwrap();
    assert_eq!(patch.files[0].hunks.len(), 2);

    // Accept only the second hunk.
    let accepted_hunk_id = patch.files[0].hunks[1].id.clone();
    let mut hunk_selection = std::collections::HashMap::new();
    hunk_selection.insert("src/app.js".to_string(), vec![accepted_hunk_id]);

    let result = engine
        .apply_patch(&repo, &patch, None, Some(&hunk_selection), "tester", false)
        .unwrap();
    assert_eq!(result.applied_files, vec!["src/app.js"]);

    // The hash of what *landed*, which for a partial accept is not the patch's
    // own `new_hash`. Spec 21's `Evidence::PatchApplied` records this, and
    // recording `new_hash` instead would claim the repository is in a state it
    // is not — the evidence would assert a file Damaian never wrote.
    assert_eq!(result.applied.len(), 1);
    assert_eq!(result.applied[0].path, "src/app.js");
    assert_eq!(
        result.applied[0].applied_hash,
        workspace_engine::hash::file_hash(repo.join("src/app.js")).unwrap()
    );
    assert_ne!(
        result.applied[0].applied_hash, patch.files[0].new_hash,
        "a partial accept must not report the whole patch's hash"
    );

    let mut expected_lines: Vec<String> = (1..=30).map(|n| format!("line{n}\n")).collect();
    expected_lines[27] = "CHANGED_28\n".to_string();
    let expected_content = expected_lines.concat();
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        expected_content
    );
    assert_ne!(expected_content, new_content);

    // Rollback should still work: the conflict check must compare against
    // what was actually written (the partial-accept content), not the
    // patch's full `new_hash`.
    let rollback = engine
        .rollback_patch(&repo, &patch, None, "tester")
        .unwrap();
    assert_eq!(rollback.restored_files, vec!["src/app.js"]);
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        old_content
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn partial_hunk_apply_records_excluded_hunks_in_audit_log() {
    let repo = temp_dir("patch-hunk-audit");
    let old_content: String = (1..=30).map(|n| format!("line{n}\n")).collect();
    write_fixture(&repo, "src/app.js", &old_content);
    let mut new_lines: Vec<String> = (1..=30).map(|n| format!("line{n}\n")).collect();
    new_lines[1] = "CHANGED_2\n".to_string();
    new_lines[27] = "CHANGED_28\n".to_string();
    let new_content = new_lines.concat();

    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content,
                status: None,
                allow_restricted: false,
            }],
            None,
            "two separate changes",
        )
        .unwrap();
    assert_eq!(patch.files[0].hunks.len(), 2);

    let excluded_hunk_id = patch.files[0].hunks[0].id.clone();
    let accepted_hunk_id = patch.files[0].hunks[1].id.clone();
    let mut hunk_selection = std::collections::HashMap::new();
    hunk_selection.insert("src/app.js".to_string(), vec![accepted_hunk_id]);

    engine
        .apply_patch(&repo, &patch, None, Some(&hunk_selection), "tester", false)
        .unwrap();

    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    let rejection_line = audit_log
        .lines()
        .find(|line| line.contains("patch_hunks_rejected"))
        .expect("expected a patch_hunks_rejected audit event");
    assert!(rejection_line.contains(&excluded_hunk_id));
    assert!(rejection_line.contains("src/app.js"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn full_hunk_apply_records_no_excluded_hunks_audit_event() {
    let repo = temp_dir("patch-hunk-audit-full");
    let old_content: String = (1..=30).map(|n| format!("line{n}\n")).collect();
    write_fixture(&repo, "src/app.js", &old_content);
    let mut new_lines: Vec<String> = (1..=30).map(|n| format!("line{n}\n")).collect();
    new_lines[1] = "CHANGED_2\n".to_string();
    new_lines[27] = "CHANGED_28\n".to_string();
    let new_content = new_lines.concat();

    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content,
                status: None,
                allow_restricted: false,
            }],
            None,
            "two separate changes",
        )
        .unwrap();

    // Accept every hunk: no exclusions, so no rejection event should fire.
    let all_hunk_ids: Vec<String> = patch.files[0].hunks.iter().map(|h| h.id.clone()).collect();
    let mut hunk_selection = std::collections::HashMap::new();
    hunk_selection.insert("src/app.js".to_string(), all_hunk_ids);

    engine
        .apply_patch(&repo, &patch, None, Some(&hunk_selection), "tester", false)
        .unwrap();

    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    assert!(!audit_log.contains("patch_hunks_rejected"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn parses_shared_hunk_selection_json() {
    let selection =
        workspace_engine::parse_hunk_selection("{\"src/app.js\":[\"hunk_0\",\"hunk_1\"]}").unwrap();
    assert_eq!(
        selection.get("src/app.js"),
        Some(&vec!["hunk_0".to_string(), "hunk_1".to_string()])
    );

    assert!(workspace_engine::parse_hunk_selection("not json").is_err());
}

#[test]
fn blocks_apply_when_target_changes_after_patch_creation() {
    let repo = temp_dir("patch-conflict");
    write_fixture(&repo, "src/app.js", "one\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content: "two\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "change",
        )
        .unwrap();
    fs::write(repo.join("src/app.js"), "user edit\n").unwrap();

    let error = engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .expect_err("conflict should block apply");
    match error {
        ClientError::PatchStale(report) => {
            assert_eq!(report.files.len(), 1);
            assert_eq!(report.files[0].path, "src/app.js");
        }
        other => panic!("expected a stale-patch refusal, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        "user edit\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn blocks_generated_hardcoded_secrets_by_default() {
    let repo = temp_dir("patch-secret");
    write_fixture(&repo, "src/config.js", "export const token = \"\";\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: "export const api_key = \"sk_test_12345678901234567890\";\n"
                    .to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "secret",
        )
        .unwrap();

    let error = engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .expect_err("secret should block apply");
    assert!(matches!(error, ClientError::PolicyBlocked(_)));

    fs::remove_dir_all(repo).unwrap();
}

/// The block is a warning the user can overrule, not a dead end: a patch the
/// scanner flags must still be applicable once the user has seen what was
/// found and said yes.
#[test]
fn applies_generated_secret_when_user_explicitly_overrides() {
    let repo = temp_dir("patch-secret-override");
    write_fixture(&repo, "src/config.js", "export const token = \"\";\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let secret_content = "export const api_key = \"sk_test_12345678901234567890\";\n";
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: secret_content.to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "secret",
        )
        .unwrap();

    let result = engine
        .apply_patch(&repo, &patch, None, None, "tester", true)
        .expect("explicit override should apply the patch");

    assert_eq!(result.applied_files, vec!["src/config.js"]);
    // The override suppresses the block, never the warning.
    assert!(
        result
            .warnings
            .iter()
            .any(|warning| warning.contains("src/config.js")),
        "override must still surface the warning: {:?}",
        result.warnings
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/config.js")).unwrap(),
        secret_content
    );

    fs::remove_dir_all(repo).unwrap();
}

/// The UI needs to know *what* tripped the check before it asks the user to
/// accept it, and asking must not write anything to disk.
/// Spec 88: a secret-shaped value the file already holds is not generated by
/// the patch. Editing another line of such a file applies without a warning;
/// a value the patch adds is still flagged.
#[test]
fn only_secrets_a_patch_adds_are_flagged() {
    let repo = temp_dir("patch-secret-existing");
    let original = format!("const KEY: &str = \"{AWS_ACCESS_KEY}\";\nlet a = 1;\n");
    write_fixture(&repo, "src/fixtures.rs", &original);
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let propose = |new_content: String| {
        engine
            .create_patch(
                &repo,
                &[ProposedChange {
                    path: "src/fixtures.rs".to_string(),
                    new_content,
                    status: None,
                    allow_restricted: false,
                }],
                None,
                "edit",
            )
            .unwrap()
    };

    let unrelated = propose(original.replace("a = 1", "a = 2"));
    assert!(
        engine
            .preview_generated_secrets(&repo, &unrelated, None, None)
            .unwrap()
            .is_empty(),
        "the existing key is not the patch's"
    );
    let added_key = "AKIAABCDEFGHIJKLMNOP";
    let adding = propose(format!("{original}const OTHER: &str = \"{added_key}\";\n"));
    let warnings = engine
        .preview_generated_secrets(&repo, &adding, None, None)
        .unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].count, 1, "only the added key: {warnings:?}");

    engine
        .apply_patch(&repo, &unrelated, None, None, "tester", false)
        .expect("a patch that adds no secret applies without the override");
    assert!(
        fs::read_to_string(repo.join("src/fixtures.rs"))
            .unwrap()
            .contains("a = 2")
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn previews_generated_secret_warnings_without_touching_disk() {
    let repo = temp_dir("patch-secret-preview");
    write_fixture(&repo, "src/config.js", "export const token = \"\";\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: "export const api_key = \"sk_test_12345678901234567890\";\n"
                    .to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "secret",
        )
        .unwrap();

    let warnings = engine
        .preview_generated_secrets(&repo, &patch, None, None)
        .unwrap();

    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].path, "src/config.js");
    assert_eq!(warnings[0].count, 1);
    assert_eq!(warnings[0].categories, vec!["credential_assignment"]);
    // Preview is read-only.
    assert_eq!(
        fs::read_to_string(repo.join("src/config.js")).unwrap(),
        "export const token = \"\";\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// A generated README full of setup instructions is the case that started
/// this: it must apply with no warning and no override needed.
#[test]
fn applies_generated_setup_readme_without_warning() {
    let repo = temp_dir("patch-readme");
    write_fixture(&repo, "src/app.js", "export const a = 1;\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let readme = concat!(
        "# Setup\n\n",
        "1. Get an API key from the provider dashboard.\n",
        "2. Export it before launching:\n\n",
        "```sh\n",
        "export DEEPSEEK_API_KEY=\"your-deepseek-api-key\"\n",
        "export DATABASE_URL=\"postgres://user:${DB_PASSWORD}@localhost:5432/app\"\n",
        "```\n\n",
        "Never commit the real key. Use `client_secret: <your-client-secret>` only\n",
        "as a template in `config.example.yml`.\n",
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "README.md".to_string(),
                new_content: readme.to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "add setup readme",
        )
        .unwrap();

    let result = engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .expect("a setup README must not be blocked as a hardcoded secret");

    assert_eq!(result.applied_files, vec!["README.md"]);
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    // The stored diff must keep the instructions readable, not redact them.
    assert!(patch.files[0].diff.contains("your-deepseek-api-key"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn redacts_secrets_from_patch_diffs_before_storage() {
    let repo = temp_dir("patch-diff-redaction");
    write_fixture(
        &repo,
        "src/config.js",
        &format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\n"),
    );
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );

    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: "export const awsKey = \"\";\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "remove secret",
        )
        .unwrap();

    assert!(patch.files[0].diff.contains("[REDACTED_AWS_ACCESS_KEY_"));
    assert!(!patch.files[0].diff.contains(AWS_ACCESS_KEY));

    let store = PatchStore::new(&config.data_dir);
    let patch_path = store.save(&patch).unwrap();
    let stored_patch = fs::read_to_string(patch_path).unwrap();
    assert!(stored_patch.contains("[REDACTED_AWS_ACCESS_KEY_"));
    assert!(!stored_patch.contains(AWS_ACCESS_KEY));

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 84: the model reads through the scanner, so a placeholder in content it
/// writes is the marker it was shown, not the file's text. Writing it would
/// replace the hidden text, here a real key, with the marker.
#[test]
fn refuses_a_patch_that_copies_a_redaction_placeholder_into_a_file() {
    let repo = temp_dir("patch-copied-placeholder");
    let original = format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\nexport const a = 1;\n");
    write_fixture(&repo, "src/config.js", &original);
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner.clone(),
        PathPolicy::new(&config),
    );
    // What the model saw, with one unrelated line changed.
    let seen = scanner.redact(&original).text;
    let rewritten = seen.replace("a = 1", "a = 2");

    let error = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: rewritten,
                status: None,
                allow_restricted: false,
            }],
            None,
            "bump a",
        )
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("src/config.js line 1 would contain [REDACTED_AWS_ACCESS_KEY_")
            && error.contains("redaction marker"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/config.js")).unwrap(),
        original
    );

    fs::remove_dir_all(repo).unwrap();
}

/// A placeholder the file already holds is its own text, so a patch may keep
/// it, once per occurrence; a second copy is still refused.
#[test]
fn keeps_a_redaction_placeholder_the_file_already_holds() {
    let repo = temp_dir("patch-existing-placeholder");
    let marker = "[REDACTED_AWS_ACCESS_KEY_0123456789]";
    write_fixture(&repo, "notes.md", &format!("Example: {marker}\n"));
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let change = |new_content: String| ProposedChange {
        path: "notes.md".to_string(),
        new_content,
        status: None,
        allow_restricted: false,
    };

    engine
        .create_patch(
            &repo,
            &[change(format!("Example: {marker}\nMore.\n"))],
            None,
            "keep",
        )
        .unwrap();
    let error = engine
        .create_patch(
            &repo,
            &[change(format!("Example: {marker}\nAgain: {marker}\n"))],
            None,
            "copy",
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("notes.md line 2 would contain"), "{error}");

    fs::remove_dir_all(repo).unwrap();
}

/// A model that sends whole files once sent the word `PLACEHOLDER` for two of
/// them. Applying that deletes the file's text.
#[test]
fn refuses_one_word_as_the_content_of_a_real_file() {
    let repo = temp_dir("patch-stand-in");
    let code: String = (0..12)
        .map(|line| format!("const value{line} = {line};\n"))
        .collect();
    write_fixture(&repo, "lib.js", &code);
    write_fixture(&repo, "VERSION", "1.0.0\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let propose = |path: &str, new_content: &str, status: Option<&str>| {
        let change = ProposedChange {
            path: path.to_string(),
            new_content: new_content.to_string(),
            status: status.map(str::to_string),
            allow_restricted: false,
        };
        engine.create_patch(&repo, &[change], None, "stand-in")
    };

    for stand_in in ["PLACEHOLDER", "\n...\n", "// rest of the file unchanged\n"] {
        let error = propose("lib.js", stand_in, None).unwrap_err().to_string();
        assert!(error.contains("lib.js has 12 lines of text"), "{error}");
        assert!(error.contains("edit_file"), "{error}");
    }
    propose("lib.js", "module.exports = require('./new');\n", None).unwrap();
    propose("lib.js", "", Some("deleted")).unwrap();
    propose("VERSION", "1.1.0\n", None).unwrap();
    propose("new.txt", "PLACEHOLDER", None).unwrap();

    fs::remove_dir_all(repo).unwrap();
}

/// Observation 99: `unchanged_paths` names the changes whose file already
/// holds the proposed content. A new file, even an empty one, is a change.
#[test]
fn unchanged_paths_names_files_that_already_hold_the_proposed_content() {
    let repo = temp_dir("patch-unchanged-paths");
    write_fixture(&repo, "src/a.rs", "pub fn a() {}\n");
    write_fixture(&repo, "src/b.rs", "pub fn b() {}\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let change = |path: &str, new_content: &str| ProposedChange {
        path: path.to_string(),
        new_content: new_content.to_string(),
        status: None,
        allow_restricted: false,
    };

    let unchanged = engine.unchanged_paths(
        &repo,
        &[
            change("src/a.rs", "pub fn a() {}\n"),
            change("src/b.rs", "pub fn b() -> u8 { 1 }\n"),
            change("src/empty.rs", ""),
        ],
    );
    assert_eq!(unchanged, ["src/a.rs"]);

    fs::remove_dir_all(repo).unwrap();
}

/// A deletion arrives with empty content, so deleting an existing empty file
/// must not be taken for "unchanged": it is kept and becomes a `deleted` file.
#[test]
fn deleting_an_empty_file_is_a_change_not_unchanged() {
    let repo = temp_dir("patch-delete-empty-file");
    write_fixture(&repo, "pkg/__init__.py", "");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let deletion = [ProposedChange {
        path: "pkg/__init__.py".to_string(),
        new_content: String::new(),
        status: Some("deleted".to_string()),
        allow_restricted: false,
    }];

    assert!(engine.unchanged_paths(&repo, &deletion).is_empty());
    let patch = engine
        .create_patch(&repo, &deletion, None, "remove init")
        .unwrap();
    assert_eq!(patch.files.len(), 1);
    assert_eq!(patch.files[0].path, "pkg/__init__.py");
    assert_eq!(patch.files[0].status, "deleted");

    fs::remove_dir_all(repo).unwrap();
}

// Rollback capture is faithful, per
// `docs/specs/16_session_checkpoints_and_rewind.md` §5.2: redaction covers what
// leaves the user's control, and a rollback snapshot is a local copy made so
// the file can be put back. Redacting it would not protect the credential — it
// would destroy the user's file on rollback.
#[test]
fn keeps_rollback_snapshots_faithful_to_the_users_file() {
    let repo = temp_dir("rollback-faithful");
    write_fixture(
        &repo,
        "src/config.js",
        &format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\n"),
    );
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: "export const awsKey = \"\";\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "remove secret",
        )
        .unwrap();

    engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();

    let rollback_path = config
        .data_dir
        .join("rollback")
        .join(&patch.id)
        .join("src__config.js");
    let rollback_snapshot = fs::read_to_string(rollback_path).unwrap();
    assert!(rollback_snapshot.contains(AWS_ACCESS_KEY));
    assert!(!rollback_snapshot.contains("[REDACTED_AWS_ACCESS_KEY_"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rollback_restores_a_modified_file_byte_identically() {
    let repo = temp_dir("rollback-restore-modified");
    write_fixture(
        &repo,
        "src/config.js",
        &format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\n"),
    );
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/config.js".to_string(),
                new_content: "export const awsKey = \"\";\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "remove secret",
        )
        .unwrap();
    engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();
    assert_eq!(
        fs::read_to_string(repo.join("src/config.js")).unwrap(),
        "export const awsKey = \"\";\n"
    );

    let result = engine
        .rollback_patch(&repo, &patch, None, "tester")
        .unwrap();

    assert_eq!(result.restored_files, vec!["src/config.js"]);
    assert!(result.deleted_files.is_empty());
    // Nothing to warn about any more: the file comes back exactly as it was,
    // credential included.
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    assert_eq!(
        fs::read_to_string(repo.join("src/config.js")).unwrap(),
        format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\n")
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rollback_deletes_file_that_patch_added() {
    let repo = temp_dir("rollback-delete-added");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/new-file.js".to_string(),
                new_content: "export const ready = true;\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "add file",
        )
        .unwrap();
    engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();
    assert!(repo.join("src/new-file.js").exists());

    let result = engine
        .rollback_patch(&repo, &patch, None, "tester")
        .unwrap();

    assert_eq!(result.deleted_files, vec!["src/new-file.js"]);
    assert!(result.restored_files.is_empty());
    assert!(result.warnings.is_empty());
    assert!(!repo.join("src/new-file.js").exists());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rollback_refuses_when_file_changed_after_apply() {
    let repo = temp_dir("rollback-conflict");
    write_fixture(&repo, "src/app.js", "one\n");
    let scanner = SecretScanner::default();
    let config = test_config(&repo);
    let engine = PatchEngine::new(
        config.clone(),
        test_audit(&repo, scanner.clone()),
        scanner,
        PathPolicy::new(&config),
    );
    let patch = engine
        .create_patch(
            &repo,
            &[ProposedChange {
                path: "src/app.js".to_string(),
                new_content: "two\n".to_string(),
                status: None,
                allow_restricted: false,
            }],
            None,
            "change",
        )
        .unwrap();
    engine
        .apply_patch(&repo, &patch, None, None, "tester", false)
        .unwrap();
    fs::write(repo.join("src/app.js"), "independent edit\n").unwrap();

    let error = engine
        .rollback_patch(&repo, &patch, None, "tester")
        .expect_err("conflict should block rollback");
    assert!(matches!(error, ClientError::PatchConflict(_)));
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        "independent edit\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn redacts_secrets_from_git_diff_output() {
    let repo = temp_dir("git-diff-redaction");
    write_fixture(
        &repo,
        "src/config.js",
        &format!("export const awsKey = \"{AWS_ACCESS_KEY}\";\n"),
    );
    run_git(&repo, &["init", "-q"]);
    run_git(&repo, &["add", "src/config.js"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Damaian Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "baseline",
        ],
    );
    fs::write(repo.join("src/config.js"), "export const awsKey = \"\";\n").unwrap();
    let engine = WorkspaceEngine::new(test_config(&repo));

    let diff = engine.git.diff(&repo, false).unwrap();

    assert!(diff.contains("[REDACTED_AWS_ACCESS_KEY_"));
    assert!(!diff.contains(AWS_ACCESS_KEY));

    fs::remove_dir_all(repo).unwrap();
}

/// Runs one turn with a caller-owned cancel token, so a test can stop the turn
/// from inside `on_token` the way a user pressing Stop mid-stream does.
fn ask_with_cancel(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    adapter: &mut dyn ModelAdapter,
    cancel: &CancelToken,
    on_token: &mut dyn FnMut(&str),
) -> ChatTurnResult {
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token,
        on_progress: &mut on_progress,
        cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .ask_with_session(repo, prompt, &[], None, adapter, &mut sink)
        .unwrap()
}

// ---------------------------------------------------------------------------
// Token accounting through a real turn, per
// `docs/specs/19_token_and_cost_accounting/`. These live here rather than in
// `token_accounting.rs` because driving a turn needs this file's engine
// fixture, and a second copy of it would be the thing that drifts.
// ---------------------------------------------------------------------------

/// Streams a little and then reports a stop the way the real transport does:
/// `pump_stream` discards its buffer on cancellation and raises `Cancelled`,
/// so the adapter returns no run at all and the tokens already streamed to the
/// UI are the only evidence the call happened.
struct StopsMidStream;

impl ModelTransport for StopsMidStream {
    fn send(&mut self, _request_body: &str) -> Result<String> {
        Err(ClientError::Cancelled)
    }

    fn send_stream(
        &mut self,
        _request_body: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String> {
        on_chunk("data: {\"choices\":[{\"delta\":{\"content\":\"partial answer\"}}]}\n");
        cancel.cancel();
        Err(ClientError::Cancelled)
    }
}

#[test]
fn a_completed_turn_records_one_usage_event_per_model_call() {
    let repo = temp_dir("usage-per-round");
    write_fixture(&repo, "README.md", "# Usage\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("A complete answer.");

    let result = ask_with_cancel(
        &engine,
        &repo,
        "Explain this",
        &mut adapter,
        &CancelToken::new(),
        &mut |_token| {},
    );

    let usage = engine
        .session_store
        .read_task_usage(&result.session.id)
        .unwrap();
    let total = usage
        .get(&result.task.id)
        .expect("a completed turn must account for its model call");

    assert_eq!(total.run_count, 1);
    assert!(total.input_tokens > 0, "the request was sent and billed");
    assert!(total.output_tokens > 0);
    // The mock is not a provider and reports nothing, so this is an estimate.
    assert_eq!(total.source, UsageSource::Estimated);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn every_attempt_that_reached_the_provider_is_counted() {
    // `retry_count` means the provider was called more than once and the input
    // was transmitted each time. Counting only the successful attempt would
    // make Damaian look cheaper than it is (spec 19 §5.5).
    let repo = temp_dir("usage-retries");
    write_fixture(&repo, "README.md", "# Usage\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let transport =
        MockModelTransport::failing("{\"choices\":[{\"delta\":{\"content\":\"done\"}}]}", 2);
    let mut adapter = OpenAICompatibleAdapter::new("test-model", transport);

    let result = ask_with_cancel(
        &engine,
        &repo,
        "Explain this",
        &mut adapter,
        &CancelToken::new(),
        &mut |_token| {},
    );

    let usage = engine
        .session_store
        .read_task_usage(&result.session.id)
        .unwrap();
    let total = &usage[&result.task.id];

    assert_eq!(
        total.run_count, 3,
        "one successful attempt plus the two that reached the provider first"
    );
    assert_eq!(total.source, UsageSource::Estimated);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_turn_stopped_mid_stream_records_what_it_streamed() {
    let repo = temp_dir("usage-stopped-mid");
    write_fixture(&repo, "README.md", "# Usage\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = OpenAICompatibleAdapter::new("test-model", StopsMidStream);

    let result = ask_with_cancel(
        &engine,
        &repo,
        "Explain this",
        &mut adapter,
        &CancelToken::new(),
        &mut |_token| {},
    );

    assert!(result.cancelled);
    let usage = engine
        .session_store
        .read_task_usage(&result.session.id)
        .unwrap();
    let total = usage
        .get(&result.task.id)
        .expect("a stopped call still sent its request and was billed");

    assert_eq!(total.source, UsageSource::Estimated);
    assert!(
        total.input_tokens > 0,
        "the request reached the provider and was billed"
    );
    assert!(
        total.output_tokens > 0,
        "the tokens streamed before the stop were generated and billed"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_turn_stopped_before_the_call_records_a_measured_zero() {
    let repo = temp_dir("usage-stopped-before");
    write_fixture(&repo, "README.md", "# Usage\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Should never be sent.");
    let cancel = CancelToken::new();
    cancel.cancel();

    let result = ask_with_cancel(
        &engine,
        &repo,
        "Explain this",
        &mut adapter,
        &cancel,
        &mut |_token| panic!("must not stream for a stopped turn"),
    );

    let usage = engine
        .session_store
        .read_task_usage(&result.session.id)
        .unwrap();
    let total = usage
        .get(&result.task.id)
        .expect("a turn that spent nothing still says so");

    // The one genuinely free case, and the only measured zero in the system.
    assert_eq!(total.source, UsageSource::Measured);
    assert_eq!(total.input_tokens, 0);
    assert_eq!(total.output_tokens, 0);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_turn_cancelled_before_it_starts_never_calls_the_model() {
    let repo = temp_dir("chat-cancel-early");
    write_fixture(&repo, "README.md", "# Cancel test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Should never be sent.");
    let cancel = CancelToken::new();
    cancel.cancel();

    let result = ask_with_cancel(
        &engine,
        &repo,
        "Explain this",
        &mut adapter,
        &cancel,
        &mut |_token| panic!("must not stream for a stopped turn"),
    );

    assert!(result.cancelled);
    assert_eq!(result.task.status, TaskStatus::Cancelled);
    assert!(
        adapter.requests.is_empty(),
        "a stopped turn must not reach the provider"
    );
    // The prompt is persisted before the model call, so it stays; there is no
    // assistant reply because nothing was ever generated.
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == "assistant")
            .count(),
        0
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn a_turn_stopped_mid_stream_keeps_the_partial_answer() {
    let repo = temp_dir("chat-cancel-midstream");
    write_fixture(&repo, "README.md", "# Cancel test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let full =
        "The first part of the answer, followed by a great deal more text that must never arrive.";
    let mut adapter = MockModelAdapter::new(full);
    let cancel = CancelToken::new();

    let mut streamed = String::new();
    let result = {
        let mut on_token = |token: &str| {
            streamed.push_str(token);
            cancel.cancel();
        };
        ask_with_cancel(
            &engine,
            &repo,
            "Explain this",
            &mut adapter,
            &cancel,
            &mut on_token,
        )
    };

    assert!(result.cancelled);
    assert!(
        !streamed.is_empty(),
        "some of the answer should have arrived"
    );
    assert!(
        streamed.len() < full.len(),
        "the stream should have been cut short, got {streamed:?}"
    );
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let assistant: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == "assistant")
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(assistant, vec![streamed.as_str()]);

    fs::remove_dir_all(repo).unwrap();
}

// The redaction guarantee is not suspended by stopping: the cancelled path
// persists through the same scanner as a completed turn.
#[test]
fn a_stopped_turn_redacts_secrets_from_the_partial_answer() {
    let repo = temp_dir("chat-cancel-redaction");
    write_fixture(&repo, "README.md", "# Cancel test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new(format!(
        "The access key is {AWS_ACCESS_KEY} and here is a long tail of further explanation."
    ));
    let cancel = CancelToken::new();

    let result = {
        let mut chunks = 0;
        // Late enough that the whole key has streamed, early enough that the
        // answer is still cut off.
        let mut on_token = |_token: &str| {
            chunks += 1;
            if chunks >= 3 {
                cancel.cancel();
            }
        };
        ask_with_cancel(
            &engine,
            &repo,
            "What is the key?",
            &mut adapter,
            &cancel,
            &mut on_token,
        )
    };

    assert!(result.cancelled);
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let partial = messages
        .iter()
        .find(|message| message.role == "assistant")
        .expect("a partial assistant message");
    assert!(
        !partial.content.contains(AWS_ACCESS_KEY),
        "persisted {:?}",
        partial.content
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Resumes a paused turn with a sink that discards progress and never cancels,
/// for tests that only care about the resulting turn.
fn resume_command_decision(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    approved: bool,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .resume_after_command_decision(proposal_id, approved, "tester", adapter, &mut sink)
        .unwrap()
}

fn resume_command_decision_with_options(
    engine: &WorkspaceEngine,
    proposal_id: &str,
    approved: bool,
    options: ResumeDecisionOptions,
    adapter: &mut dyn ModelAdapter,
) -> ChatTurnResult {
    let cancel = CancelToken::new();
    let mut on_token = |_token: &str| {};
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    engine
        .chat_orchestrator
        .resume_after_command_decision_with_options(
            proposal_id,
            approved,
            "tester",
            adapter,
            &mut sink,
            options,
        )
        .unwrap()
}

/// Runs one turn and returns everything the orchestrator reported through the
/// progress channel, in order.
fn collect_turn_progress(
    engine: &WorkspaceEngine,
    repo: &Path,
    prompt: &str,
    adapter: &mut dyn ModelAdapter,
) -> (Vec<TurnProgress>, String) {
    let cancel = CancelToken::new();
    let mut progress = Vec::new();
    let session_id = {
        let mut on_token = |_token: &str| {};
        let mut on_progress = |event: TurnProgress| progress.push(event);
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session(repo, prompt, &[], None, adapter, &mut sink)
            .unwrap()
            .session
            .id
    };
    (progress, session_id)
}

// A client that is never told the session id cannot name, list, or reload the
// session — so stopping the first turn of a new one would orphan it.
#[test]
fn chat_reports_the_session_id_before_doing_any_work() {
    let repo = temp_dir("chat-progress-session");
    write_fixture(&repo, "README.md", "# Progress test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");

    let (progress, session_id) =
        collect_turn_progress(&engine, &repo, "What is this?", &mut adapter);

    assert_eq!(progress.first(), Some(&TurnProgress::Session(session_id)));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_reports_context_assembly_before_it_calls_the_model() {
    let repo = temp_dir("chat-progress-phases");
    write_fixture(&repo, "README.md", "# Progress test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");

    let (progress, _) = collect_turn_progress(&engine, &repo, "What is this?", &mut adapter);

    let kinds: Vec<PhaseKind> = progress
        .iter()
        .filter_map(|event| match event {
            TurnProgress::Phase(phase) => Some(phase.kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds.first(),
        Some(&PhaseKind::Context),
        "got {kinds:?}; context assembly runs before the model call"
    );
    assert!(kinds.contains(&PhaseKind::Model), "got {kinds:?}");

    fs::remove_dir_all(repo).unwrap();
}

// The label comes from the engine so the frontend never has to know tool names,
// and it names the actual target — "Reading docs/notes.md", not "running a tool".
#[test]
fn chat_reports_a_tool_phase_labelled_with_what_it_is_doing() {
    let repo = temp_dir("chat-progress-tool");
    write_fixture(&repo, "docs/notes.md", "The answer is 42.\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "The notes say the answer is 42.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments_json: "{\"path\":\"docs/notes.md\"}".to_string(),
            }],
            Vec::new(),
        ],
    );

    let (progress, _) =
        collect_turn_progress(&engine, &repo, "What do the notes say?", &mut adapter);

    let tool_phase = progress
        .iter()
        .find_map(|event| match event {
            TurnProgress::Phase(phase) if phase.kind == PhaseKind::Tool => Some(phase),
            _ => None,
        })
        .expect("a tool phase");
    assert!(
        tool_phase.label.contains("docs/notes.md"),
        "label was {:?}",
        tool_phase.label
    );

    fs::remove_dir_all(repo).unwrap();
}

// Spec 81: a thinking-mode model's reasoning shows as a `Thinking` phase with
// its size, after the model phase and before the answer, and never its text.
#[test]
fn reasoning_is_reported_as_a_thinking_phase_with_its_size() {
    let repo = temp_dir("chat-progress-thinking");
    write_fixture(&repo, "README.md", "# Progress test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter =
        MockModelAdapter::new("Done.").with_reasoning_content(vec![Some("x".repeat(1_234))]);

    let (progress, _) = collect_turn_progress(&engine, &repo, "What is this?", &mut adapter);

    let kinds: Vec<PhaseKind> = progress
        .iter()
        .filter_map(|event| match event {
            TurnProgress::Phase(phase) => Some(phase.kind),
            _ => None,
        })
        .collect();
    let model = kinds.iter().position(|kind| *kind == PhaseKind::Model);
    let thinking = kinds.iter().position(|kind| *kind == PhaseKind::Thinking);
    assert!(model.is_some() && thinking > model, "got {kinds:?}");
    let phase = progress
        .iter()
        .find_map(|event| match event {
            TurnProgress::Phase(phase) if phase.kind == PhaseKind::Thinking => Some(phase),
            _ => None,
        })
        .expect("a thinking phase");
    assert_eq!(phase.reasoning_chars, 1_234);
    assert_eq!(phase.round, 1);
    assert!(phase.label.is_empty(), "label was {:?}", phase.label);

    fs::remove_dir_all(repo).unwrap();
}

// A model that does not think never shows the phase.
#[test]
fn no_reasoning_means_no_thinking_phase() {
    let repo = temp_dir("chat-progress-no-thinking");
    write_fixture(&repo, "README.md", "# Progress test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");

    let (progress, _) = collect_turn_progress(&engine, &repo, "What is this?", &mut adapter);

    assert!(
        !progress.iter().any(
            |event| matches!(event, TurnProgress::Phase(phase) if phase.kind == PhaseKind::Thinking)
        ),
        "got {progress:?}"
    );

    fs::remove_dir_all(repo).unwrap();
}

// The loop counts rounds from zero; the indicator says "round 1 of 6". The
// conversion happens once, here, rather than being re-derived in the frontend.
#[test]
fn the_first_model_round_is_reported_as_round_one() {
    let repo = temp_dir("chat-progress-round");
    write_fixture(&repo, "README.md", "# Progress test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");

    let (progress, _) = collect_turn_progress(&engine, &repo, "What is this?", &mut adapter);

    let first_model_phase = progress
        .iter()
        .find_map(|event| match event {
            TurnProgress::Phase(phase) if phase.kind == PhaseKind::Model => Some(phase),
            _ => None,
        })
        .expect("a model phase");
    assert_eq!(first_model_phase.round, 1);
    assert!(first_model_phase.max_rounds >= 1);

    fs::remove_dir_all(repo).unwrap();
}

// Reloading a session has to be able to tell a stopped turn from a complete
// one, or a truncated answer renders as a complete short one.
#[test]
fn reads_back_the_latest_status_of_each_task() {
    let repo = temp_dir("session-task-statuses");
    let store = SessionStore::new(repo.join(".damaian"));
    let session = store.create_session("repo_1", "Statuses").unwrap();
    let first = store.create_task(&session.id, "one", "mock", "m").unwrap();
    let second = store.create_task(&session.id, "two", "mock", "m").unwrap();
    store
        .update_task_status(&first, TaskStatus::PreparingContext, None)
        .unwrap();
    store
        .update_task_status(&first, TaskStatus::Cancelled, None)
        .unwrap();
    store
        .update_task_status(&second, TaskStatus::Complete, None)
        .unwrap();

    let statuses = store.read_task_statuses(&session.id).unwrap();

    assert_eq!(
        statuses.get(&first.id).map(String::as_str),
        Some("cancelled")
    );
    assert_eq!(
        statuses.get(&second.id).map(String::as_str),
        Some("complete")
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn cancelling_a_task_completes_it() {
    let repo = temp_dir("cancelled-task");
    let store = SessionStore::new(repo.join(".damaian"));
    let session = store.create_session("repo_1", "Explain auth flow").unwrap();
    let task = store
        .create_task(&session.id, "Explain auth", "mock", "mock-model")
        .unwrap();
    assert!(task.completed_at_ms.is_none());

    let cancelled = store
        .update_task_status(&task, TaskStatus::Cancelled, None)
        .unwrap();

    // A stopped turn must not leave behind a task that still looks in-flight —
    // that is the wedged `Running` record spec 08 §1 exists to fix.
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    assert!(cancelled.completed_at_ms.is_some());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn persists_session_tasks_and_messages() {
    let repo = temp_dir("session-store");
    let store = SessionStore::new(repo.join(".damaian"));
    let session = store.create_session("repo_1", "Explain auth flow").unwrap();
    let task = store
        .create_task(&session.id, "Explain auth", "mock", "mock-model")
        .unwrap();
    store
        .append_message(&session.id, Some(&task.id), "user", "Explain auth")
        .unwrap();
    store
        .append_message(
            &session.id,
            Some(&task.id),
            "assistant",
            "Auth uses tokens — safely.",
        )
        .unwrap();

    let messages = store.read_messages(&session.id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[1].content, "Auth uses tokens — safely.");

    let sessions = store.list_sessions(Some("repo_1")).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "Explain auth flow");

    let renamed = store.rename_session(&session.id, "Auth notes").unwrap();
    assert_eq!(renamed.title, "Auth notes");
    assert_eq!(
        store.read_session(&session.id).unwrap().unwrap().title,
        "Auth notes"
    );

    store.delete_session(&session.id).unwrap();
    assert!(store.read_session(&session.id).unwrap().is_none());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn orchestrates_chat_with_indexed_context_and_mock_model() {
    let repo = temp_dir("chat");
    write_fixture(&repo, "README.md", "# Chat test\n");
    write_fixture(
        &repo,
        "src/auth.js",
        "export function refreshToken() { return 'ok'; }\n",
    );
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("Refresh token is implemented in src/auth.js.");
    let mut streamed = String::new();
    let mut on_token = |token: &str| streamed.push_str(token);

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "How does refresh token work?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert_eq!(streamed, "Refresh token is implemented in src/auth.js.");
    assert!(result.context_files.contains(&"src/auth.js".to_string()));
    assert!(result.response.contains("src/auth.js"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert_eq!(messages.len(), 2);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_runs_sandbox_command_requested_by_model() {
    let repo = temp_dir("chat-sandbox-command");
    write_fixture(&repo, "README.md", "# Chat command test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "I need to inspect the working directory first.\n\nDAMAIAN_COMMAND_V1\nCOMMAND: pwd\nREASON: Inspect current working directory.\nEND_COMMAND\n"
            .to_string(),
        "The sandbox command completed and the repository path was inspected.".to_string(),
    ]);
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What directory is this project using?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.command_proposal.is_none());
    assert!(result.response.contains("sandbox command completed"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    // The tool call and its sandboxed result are now persisted alongside the
    // user prompt and final answer, so a follow-up turn in this session can
    // still see that a command ran.
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0].role, "user");
    assert_eq!(messages[1].role, "assistant");
    assert!(messages[1].content.contains("pwd"));
    assert_eq!(messages[2].role, "tool");
    assert!(messages[2].content.contains("Command: pwd"));
    assert_eq!(messages[3].role, "assistant");
    assert!(messages[3].content.contains("sandbox command completed"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_dispatches_native_tool_call_when_provider_supports_it() {
    let repo = temp_dir("chat-native-tool-call");
    write_fixture(&repo, "README.md", "# Chat native tool call test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(ModelProviderConfig {
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    });
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            "The sandbox command completed via a native tool call.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "run_command".to_string(),
                arguments_json: "{\"command\":\"pwd\",\"reason\":\"Inspect working directory\"}"
                    .to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What directory is this project using?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.command_proposal.is_none());
    assert!(result.response.contains("native tool call"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn native_run_command_tool_describes_approval_gated_commands() {
    let repo = temp_dir("chat-native-command-tool-description");
    write_fixture(&repo, "README.md", "# Chat native tool description test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("No local command is needed.");
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "Explain this repository.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let tools = adapter.requests[0]
        .tools
        .as_ref()
        .expect("native tools should be offered");
    let command_tool = tools
        .iter()
        .find(|tool| tool.name == "run_command")
        .expect("run_command tool should be present");
    assert!(command_tool.description.contains("user approval"));
    assert!(command_tool.description.contains("Docker access"));
    assert!(
        !command_tool
            .description
            .contains("read-only local shell command")
    );
    assert!(
        adapter.requests[0].messages[0]
            .content
            .contains("Docker access")
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Regression: a reasoning model in thinking mode returns `reasoning_content`
/// alongside its tool call, and DeepSeek then *requires* that reasoning back on
/// the assistant message in every later request of the turn — otherwise the
/// follow-up round fails with `Model provider error: The `reasoning_content` in
/// the thinking mode must be passed back to the API.` and the whole task dies.
/// Dropping it here is what broke scaffolding: the model called
/// `read_git_status`, and the very next round was rejected.
#[test]
fn chat_replays_reasoning_content_on_native_tool_call_rounds() {
    let repo = temp_dir("chat-reasoning-replay");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "The working tree is clean.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_git_status".to_string(),
                arguments_json: "{}".to_string(),
            }],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("I should check git status before scaffolding.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "create the project scaffolding",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let follow_up = &adapter.requests[1];
    let echoed = follow_up
        .messages
        .iter()
        .find(|message| !message.tool_calls.is_empty())
        .expect("the follow-up round must echo the assistant's tool-call message");
    assert_eq!(
        echoed.reasoning_content.as_deref(),
        Some("I should check git status before scaffolding."),
        "reasoning_content must be replayed on the tool-call turn"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 116 requirement 1: a DeepSeek turn with three tool rounds and an
/// answer stores four thinking records, each on the first message its round
/// wrote, and the answer's record rides out in the turn result.
#[test]
fn chat_stores_thinking_on_each_rounds_first_message() {
    let repo = temp_dir("chat-thinking-rounds");
    write_fixture(&repo, "README.md", "# Thinking rounds\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let status_call = || ToolCall {
        id: "call_status".to_string(),
        name: "read_git_status".to_string(),
        arguments_json: "{}".to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "Checking once.".to_string(),
            "Checking twice.".to_string(),
            "Checking three times.".to_string(),
            "The working tree is clean.".to_string(),
        ],
        vec![
            vec![status_call()],
            vec![status_call()],
            vec![status_call()],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("First round reasoning.".to_string()),
        Some("Second round reasoning.".to_string()),
        Some("Third round reasoning.".to_string()),
        Some("Answer reasoning.".to_string()),
    ]);
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Check the working tree.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let thinkers: Vec<&workspace_engine::ChatMessage> = messages
        .iter()
        .filter(|message| message.thinking.is_some())
        .collect();
    assert_eq!(thinkers.len(), 4, "one record per model round");
    assert!(thinkers.iter().all(|message| message.role == "assistant"));
    let texts: Vec<&str> = thinkers
        .iter()
        .map(|message| message.thinking.as_ref().unwrap().text.as_str())
        .collect();
    assert_eq!(
        texts,
        vec![
            "First round reasoning.",
            "Second round reasoning.",
            "Third round reasoning.",
            "Answer reasoning.",
        ]
    );
    let answer = messages.last().expect("the answer");
    assert_eq!(answer.content, "The working tree is clean.");
    assert_eq!(
        result
            .thinking
            .as_ref()
            .map(|thinking| thinking.text.as_str()),
        Some("Answer reasoning."),
        "the turn result carries the final answer's thinking"
    );

    let log = fs::read_to_string(
        repo.join(".damaian")
            .join("sessions")
            .join(format!("{}.jsonl", result.session.id)),
    )
    .unwrap();
    assert_eq!(
        log.matches("model_thinking_recorded").count(),
        4,
        "four events, not one per call or per turn"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 116 requirement 2 and D7: the scanner runs before the cap, so the
/// stored text is redacted, and a long reasoning is cut with the original count.
#[test]
fn chat_stores_thinking_redacted_and_capped() {
    let repo = temp_dir("chat-thinking-redaction");
    write_fixture(&repo, "README.md", "# Thinking redaction\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let secret = "the live key is sk_test_12345678901234567890 and it must not persist".to_string();
    let long = "x".repeat(MAX_STORED_THINKING_CHARS + 8_000);
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "Done with the redacted round.".to_string(),
        "Done with the long round.".to_string(),
    ])
    .with_reasoning_content(vec![Some(secret), Some(long)]);
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(&repo, "Check the key.", &[], &mut adapter, &mut on_token)
        .unwrap();
    let second = engine
        .chat_orchestrator
        .ask(&repo, "Keep thinking.", &[], &mut adapter, &mut on_token)
        .unwrap();

    let first_messages = engine
        .session_store
        .read_messages(&first.session.id)
        .unwrap();
    let stored = first_messages
        .last()
        .and_then(|message| message.thinking.as_ref())
        .expect("the answer's thinking");
    assert!(
        stored.text.contains("[REDACTED_"),
        "the secret was redacted before storage: {stored:?}"
    );
    assert!(!stored.text.contains("sk_test_12345678901234567890"));
    let log = fs::read_to_string(
        repo.join(".damaian")
            .join("sessions")
            .join(format!("{}.jsonl", first.session.id)),
    )
    .unwrap();
    assert!(
        !log.contains("sk_test_12345678901234567890"),
        "the raw log never holds the secret"
    );

    let second_messages = engine
        .session_store
        .read_messages(&second.session.id)
        .unwrap();
    let capped = second_messages
        .last()
        .and_then(|message| message.thinking.as_ref())
        .expect("the answer's thinking");
    assert!(capped.truncated, "the cap cut it");
    assert_eq!(capped.chars, MAX_STORED_THINKING_CHARS + 8_000);
    assert_eq!(
        capped.text.chars().count(),
        MAX_STORED_THINKING_CHARS,
        "the stored text is exactly the cap"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 116 requirement 3: stored thinking is display data. A later turn's
/// request is byte-identical whether or not the log carries a record.
#[test]
fn chat_thinking_records_do_not_change_the_next_request() {
    let repo = temp_dir("chat-thinking-request");
    write_fixture(&repo, "README.md", "# Thinking request\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let repository_id = engine
        .indexer
        .repository_id_for_path(&repo)
        .expect("repository id");

    let mut requests = Vec::new();
    for with_thinking in [false, true] {
        let session = engine
            .session_store
            .create_session(&repository_id, "Thinking request")
            .unwrap();
        engine
            .session_store
            .append_message(&session.id, None, "user", "first question")
            .unwrap();
        let answer = engine
            .session_store
            .append_message(&session.id, None, "assistant", "first answer")
            .unwrap();
        if with_thinking {
            engine
                .session_store
                .append_model_thinking(
                    &session.id,
                    None,
                    &answer.id,
                    1,
                    &MessageThinking {
                        text: "a thought the next request must not read".to_string(),
                        chars: 39,
                        truncated: false,
                    },
                )
                .unwrap();
        }

        let mut adapter = MockModelAdapter::new("second answer");
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |_event: TurnProgress| {};
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session_with_options(
                &repo,
                "second question",
                &[],
                Some(&session.id),
                &mut adapter,
                &mut sink,
                ChatTurnOptions::interactive(),
            )
            .unwrap();
        requests.push(model_request_json(&adapter.requests[0]));
    }

    assert_eq!(
        requests[0], requests[1],
        "a thinking record must not change the model's view"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 116 requirement 15: the status-line kinds are presentation only. A
/// later turn's request is byte-identical whether the engine's lines carry
/// their kinds or not.
#[test]
fn status_line_kinds_do_not_change_the_next_request() {
    let repo = temp_dir("chat-status-kinds-request");
    write_fixture(&repo, "README.md", "# Status kinds request\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let repository_id = engine
        .indexer
        .repository_id_for_path(&repo)
        .expect("repository id");
    let lines = [
        ("user", "Add retry handling", None),
        (
            "assistant",
            "Before going further, here is the plan:\n1. Add a backoff\n",
            Some("plan_proposal"),
        ),
        (
            "user",
            "The user reviewed the plan and approved it. Continue with the current step.",
            Some("plan_decision"),
        ),
        (
            "assistant",
            "Asks first: Damaian does not know what `frob` does\n`frob`",
            Some("approval_request"),
        ),
        (
            "assistant",
            "I've prepared a patch (`patch_1`) for 1 file. Review the diff and apply or reject it when ready.",
            Some("patch_prepared"),
        ),
        (
            "assistant",
            "These checks need your approval before verification can continue.",
            Some("checks_need_approval"),
        ),
        (
            "assistant",
            "A check failed. Run it on the files as they were before this task's changes to tell whether the failure is new?",
            Some("baseline_offer"),
        ),
        (
            "assistant",
            "Verification failed.\n\n## Checks\n- cargo test: failed",
            Some("verification_report"),
        ),
        (
            "assistant",
            "I need an answer from you before continuing.",
            Some("question_paused"),
        ),
    ];

    let mut requests = Vec::new();
    for tagged in [false, true] {
        let session = engine
            .session_store
            .create_session(&repository_id, "Status kinds")
            .unwrap();
        for (role, content, kind) in lines {
            engine
                .session_store
                .append_message_with_kind(&session.id, None, role, content, kind.filter(|_| tagged))
                .unwrap();
        }
        if tagged {
            let stored = engine.session_store.read_messages(&session.id).unwrap();
            assert_eq!(
                stored
                    .iter()
                    .filter(|message| message.kind.is_some())
                    .count(),
                8,
                "every kind is stored"
            );
        }

        let mut adapter = MockModelAdapter::new("second answer");
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |_event: TurnProgress| {};
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session_with_options(
                &repo,
                "second question",
                &[],
                Some(&session.id),
                &mut adapter,
                &mut sink,
                ChatTurnOptions::interactive(),
            )
            .unwrap();
        requests.push(model_request_json(&adapter.requests[0]));
    }

    assert_eq!(
        requests[0], requests[1],
        "a status-line kind must not change the model's view"
    );
    for (_, content, _) in lines {
        let first_line = content.lines().next().unwrap();
        assert!(
            requests[1].contains(first_line),
            "the tagged line still reaches the model: {first_line}"
        );
    }

    fs::remove_dir_all(repo).unwrap();
}

/// The same DeepSeek rule, on the path that actually broke a session: the model
/// asked for the command through the `DAMAIAN_COMMAND_V1` text envelope rather
/// than a native tool call, so the assistant turn is replayed as plain text.
/// It still has to carry its reasoning — thinking mode rejects the follow-up
/// over *any* assistant message that lost it, tool calls or not.
#[test]
fn chat_replays_reasoning_content_on_text_envelope_command_rounds() {
    let repo = temp_dir("chat-reasoning-replay-envelope");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "DAMAIAN_COMMAND_V1\nCOMMAND: pwd\nREASON: Inspect current working directory.\nEND_COMMAND\n"
            .to_string(),
        "The working directory is the repository root.".to_string(),
    ])
    .with_reasoning_content(vec![
        Some("I should look at the working directory first.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "What directory is this project using?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let follow_up = &adapter.requests[1];
    let echoed = follow_up
        .messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .expect("the follow-up round must echo the assistant's command request");
    assert_eq!(
        echoed.reasoning_content.as_deref(),
        Some("I should look at the working directory first."),
        "reasoning_content must be replayed on the text-envelope command turn"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// And across the approval pause, where the assistant turn is rebuilt from the
/// persisted `PendingChatTurn` rather than from the live `ModelRun`. This is
/// the exact shape that failed: a command needing approval, requested through
/// the text envelope, and a resumed round the provider rejected with
/// `The `reasoning_content` in the thinking mode must be passed back to the
/// API.`
#[test]
fn chat_replays_reasoning_content_after_command_approval() {
    let repo = temp_dir("chat-reasoning-replay-approval");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "DAMAIAN_COMMAND_V1\nCOMMAND: printf checking-repo\nREASON: Inspect before answering.\nEND_COMMAND\n"
            .to_string(),
        "The repository looks as expected.".to_string(),
    ])
    .with_reasoning_content(vec![
        Some("I need to see the repository before answering.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Check the repository.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();
    let proposal = first
        .command_proposal
        .expect("unclassified command should require approval");

    resume_command_decision(&engine, &proposal.id, true, &mut adapter);

    let follow_up = &adapter.requests[1];
    let echoed = follow_up
        .messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .expect("the resumed round must echo the assistant's command request");
    assert_eq!(
        echoed.reasoning_content.as_deref(),
        Some("I need to see the repository before answering."),
        "reasoning_content must survive the approval pause"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Checks the feed-back of one batched round in `messages`: a single assistant
/// message lists every call in `call_ids`, in order, carrying `reasoning`; it
/// is followed by exactly one `tool` result per call, in the same order; and
/// no assistant message anywhere lists one of those calls a second time.
/// DeepSeek's thinking mode rejects a request with an assistant `tool_calls`
/// message that lost its reasoning, and every provider rejects a call listed
/// with no result, or twice.
fn assert_round_fed_back_once(messages: &[ModelMessage], call_ids: &[&str], reasoning: &str) {
    for message in messages.iter().filter(|m| !m.tool_calls.is_empty()) {
        assert_eq!(
            message.reasoning_content.as_deref(),
            Some(reasoning),
            "every assistant tool-call message must carry the round's reasoning: {messages:#?}"
        );
    }
    for id in call_ids {
        let listed = messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .filter(|call| call.id == *id)
            .count();
        assert_eq!(
            listed, 1,
            "`{id}` must be listed exactly once: {messages:#?}"
        );
        let results = messages
            .iter()
            .filter(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some(*id))
            .count();
        assert_eq!(
            results, 1,
            "`{id}` must have exactly one result: {messages:#?}"
        );
    }
    let index = messages
        .iter()
        .position(|m| m.tool_calls.iter().any(|call| call.id == call_ids[0]))
        .expect("the round's assistant message");
    let listed: Vec<&str> = messages[index]
        .tool_calls
        .iter()
        .map(|call| call.id.as_str())
        .collect();
    assert_eq!(
        listed, call_ids,
        "one assistant message carries the whole round"
    );
    let results: Vec<Option<&str>> = messages[index + 1..=index + call_ids.len()]
        .iter()
        .map(|m| m.tool_call_id.as_deref())
        .collect();
    let expected: Vec<Option<&str>> = call_ids.iter().map(|id| Some(*id)).collect();
    assert_eq!(results, expected, "results follow the round, in call order");
}

/// Regression, spec 47 §7: a batched round used to go back as one assistant
/// message per call, and only the first carried the reasoning. A thinking-mode
/// DeepSeek model then rejected the next request with HTTP 400 — every
/// multi-call round failed.
#[test]
fn chat_replays_reasoning_content_on_every_call_of_a_batched_round() {
    let repo = temp_dir("chat-reasoning-replay-batched");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "Let me look around.".to_string(),
            "The README is short and the tree is clean.".to_string(),
        ],
        vec![
            vec![
                ToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments_json: "{\"path\":\"README.md\"}".to_string(),
                },
                ToolCall {
                    id: "call_2".to_string(),
                    name: "read_git_status".to_string(),
                    arguments_json: "{}".to_string(),
                },
            ],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("I should read the README and check git status.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "Describe this repository.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert_eq!(adapter.requests.len(), 2, "both calls ran in one round");
    assert_round_fed_back_once(
        &adapter.requests[1].messages,
        &["call_1", "call_2"],
        "I should read the README and check git status.",
    );

    fs::remove_dir_all(repo).unwrap();
}

/// The same round shape across an approval pause: the first call ran, the
/// second needs approval, and the resumed request is rebuilt from the
/// persisted `PendingChatTurn`. The terminal call must join the round's one
/// assistant message — not be listed twice, and not arrive without reasoning.
#[test]
fn chat_replays_reasoning_content_when_a_batched_round_resumes_after_approval() {
    let repo = temp_dir("chat-reasoning-replay-batched-approval");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "Let me read and then check.".to_string(),
            "The repository looks as expected.".to_string(),
        ],
        vec![
            vec![
                ToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments_json: "{\"path\":\"README.md\"}".to_string(),
                },
                ToolCall {
                    id: "call_2".to_string(),
                    name: "run_command".to_string(),
                    arguments_json:
                        "{\"command\":\"printf checking-repo\",\"reason\":\"Inspect before answering\"}"
                            .to_string(),
                },
            ],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("I need the README, then a command.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Check the repository.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();
    let proposal = first
        .command_proposal
        .expect("unclassified command should require approval");

    resume_command_decision(&engine, &proposal.id, true, &mut adapter);

    assert_eq!(adapter.requests.len(), 2);
    assert_round_fed_back_once(
        &adapter.requests[1].messages,
        &["call_1", "call_2"],
        "I need the README, then a command.",
    );

    fs::remove_dir_all(repo).unwrap();
}

/// A batched round with one call that ran and one that did not decode: the
/// undecodable one is reported as plain assistant text after the round, and
/// that message is still part of the response, so it must carry the reasoning
/// too. The call that never parsed must not appear in `tool_calls`.
#[test]
fn chat_replays_reasoning_content_on_an_undecodable_call_in_a_batched_round() {
    let repo = temp_dir("chat-reasoning-replay-batched-undecodable");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Answered without the patch.".to_string()],
        vec![
            vec![
                ToolCall {
                    id: "call_1".to_string(),
                    name: "read_git_status".to_string(),
                    arguments_json: "{}".to_string(),
                },
                ToolCall {
                    id: "call_2".to_string(),
                    name: "propose_patch".to_string(),
                    arguments_json: "{\"summary\":\"Scaffold entry po".to_string(),
                },
            ],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("Status first, then the patch.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "Scaffold the project.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let messages = &adapter.requests[1].messages;
    assert_round_fed_back_once(messages, &["call_1"], "Status first, then the patch.");
    assert!(
        messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .all(|call| call.id != "call_2"),
        "a call that never parsed has no result, so it must not be listed"
    );
    let first_assistant = messages
        .iter()
        .position(|m| m.role == "assistant")
        .expect("the round's assistant message");
    for message in messages[first_assistant..]
        .iter()
        .filter(|m| m.role == "assistant")
    {
        assert_eq!(
            message.reasoning_content.as_deref(),
            Some("Status first, then the patch."),
            "every assistant message of the response must carry its reasoning"
        );
    }

    fs::remove_dir_all(repo).unwrap();
}

/// The undecodable-tool-call recovery also replays the assistant turn as plain
/// text, deliberately, so it has the same obligation: the correction round must
/// carry the reasoning or thinking mode rejects it and the retry never happens.
#[test]
fn chat_replays_reasoning_content_on_undecodable_tool_call_rounds() {
    let repo = temp_dir("chat-reasoning-replay-undecodable");
    write_fixture(&repo, "README.md", "# Reasoning replay test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "Let me create the necessary files:".to_string(),
            "I've answered without the tool.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                // Cut off mid-string, as a provider does at its output ceiling.
                arguments_json: "{\"summary\":\"Scaffold entry po".to_string(),
            }],
            Vec::new(),
        ],
    )
    .with_reasoning_content(vec![
        Some("The scaffold needs an entry point.".to_string()),
        None,
    ]);
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(
            &repo,
            "Scaffold the project.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let follow_up = &adapter.requests[1];
    let echoed = follow_up
        .messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .expect("the correction round must echo the assistant's attempt");
    assert_eq!(
        echoed.reasoning_content.as_deref(),
        Some("The scaffold needs an entry point."),
        "reasoning_content must be replayed on the correction turn"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_chains_multiple_native_tool_calls_within_one_turn() {
    let repo = temp_dir("chat-multi-tool-call");
    write_fixture(&repo, "README.md", "# Chat multi tool call test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(ModelProviderConfig {
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    });
    let engine = WorkspaceEngine::new(config);
    // The model asks to run `pwd`, then—after seeing that result—asks to
    // run `ls`, before finally answering. This only works if the client
    // keeps tools available across rounds instead of stopping after one.
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            String::new(),
            "Both commands ran; the repo root contains a README.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "run_command".to_string(),
                arguments_json: "{\"command\":\"pwd\",\"reason\":\"Inspect working directory\"}"
                    .to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "run_command".to_string(),
                arguments_json: "{\"command\":\"ls\",\"reason\":\"List repository contents\"}"
                    .to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What does this project contain?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.command_proposal.is_none());
    assert!(result.response.contains("Both commands ran"));

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    // user, (assistant summary + tool result) for `pwd`, (assistant summary
    // + tool result) for `ls`, final assistant answer.
    assert_eq!(messages.len(), 6);
    assert_eq!(messages[0].role, "user");
    assert!(messages[1].content.contains("pwd"));
    assert_eq!(messages[2].role, "tool");
    assert!(messages[2].content.contains("Command: pwd"));
    assert!(messages[3].content.contains("ls"));
    assert_eq!(messages[4].role, "tool");
    assert!(messages[4].content.contains("Command: ls"));
    assert_eq!(messages[5].role, "assistant");
    assert!(messages[5].content.contains("Both commands ran"));

    fs::remove_dir_all(repo).unwrap();
}

fn native_tool_provider() -> ModelProviderConfig {
    ModelProviderConfig {
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    }
}

#[derive(Debug, Clone)]
struct StaticWebDiagnosticsRunner {
    text: String,
    is_error: bool,
}

impl StaticWebDiagnosticsRunner {
    fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

impl WebDiagnosticsRunner for StaticWebDiagnosticsRunner {
    fn inspect(&self, _call: &WebDiagnosticCall) -> workspace_engine::Result<WebDiagnosticReport> {
        Ok(WebDiagnosticReport::from_text(
            self.text.clone(),
            self.is_error,
        ))
    }

    fn run_scenario(
        &self,
        _call: &WebDiagnosticCall,
    ) -> workspace_engine::Result<WebDiagnosticReport> {
        Ok(WebDiagnosticReport::from_text(
            self.text.clone(),
            self.is_error,
        ))
    }
}

#[test]
fn chat_dispatches_first_class_web_inspection_tool() {
    let repo = temp_dir("chat-web-inspection");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(
            StaticWebDiagnosticsRunner::new(
                "Browser diagnostic failed: 1 page error.\n- pageerror: Cannot access 'game' before initialization\n- Title: Snake Game",
            ),
        ));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            "The browser error is the root cause: `game` is read before initialization."
                .to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_web".to_string(),
                name: "inspect_web_page".to_string(),
                arguments_json: "{\"url\":\"http://localhost:5001/\",\"wait_ms\":1000}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Why does the Register button on http://localhost:5001/ do nothing?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.command_proposal.is_none());
    assert!(result.response.contains("root cause"));
    assert!(
        adapter.requests[0]
            .tools
            .as_ref()
            .unwrap()
            .iter()
            .any(|tool| tool.name == "inspect_web_page")
    );
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(messages.iter().any(|message| {
        message.role == "tool"
            && message
                .content
                .contains("Cannot access 'game' before initialization")
    }));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn web_scenarios_require_approval_before_interaction() {
    let repo = temp_dir("chat-web-scenario-approval");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(
            StaticWebDiagnosticsRunner::new("unused"),
        ));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_web".to_string(),
            name: "run_web_scenario".to_string(),
            arguments_json: "{\"url\":\"http://localhost:5001/\",\"actions\":[{\"action\":\"fill\",\"selector\":\"#username\",\"value\":\"tester\"},{\"action\":\"click\",\"selector\":\"#register-btn\"}]}".to_string(),
        }]],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Try registering on the local web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let proposal = result.command_proposal.expect("scenario needs approval");
    assert_eq!(proposal.risk, "browser-medium");
    assert!(proposal.prompt.contains("run_web_scenario"));
    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);

    fs::remove_dir_all(repo).unwrap();
}

/// Counts every diagnostic it is asked to run, so a test can assert the
/// runner was never reached rather than inferring it from the transcript.
#[derive(Debug, Clone, Default)]
struct CountingWebDiagnosticsRunner {
    calls: Arc<AtomicUsize>,
}

impl WebDiagnosticsRunner for CountingWebDiagnosticsRunner {
    fn inspect(&self, _call: &WebDiagnosticCall) -> workspace_engine::Result<WebDiagnosticReport> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(WebDiagnosticReport::from_text("diagnostics", false))
    }

    fn run_scenario(
        &self,
        _call: &WebDiagnosticCall,
    ) -> workspace_engine::Result<WebDiagnosticReport> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(WebDiagnosticReport::from_text("scenario", false))
    }
}

/// Asks one turn in which the model makes a single browser diagnostic call,
/// and returns the turn with the number of diagnostics the runner ran.
fn ask_with_one_web_diagnostic(
    label: &str,
    tool: &str,
    arguments_json: &str,
) -> (ChatTurnResult, usize) {
    let repo = temp_dir(label);
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    let runner = CountingWebDiagnosticsRunner::default();
    let calls = runner.calls.clone();
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(runner));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_web".to_string(),
                name: tool.to_string(),
                arguments_json: arguments_json.to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Check the web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    fs::remove_dir_all(repo).unwrap();
    (result, calls.load(Ordering::SeqCst))
}

// Spec 12 criterion 6: a remote URL needs approval, and the prompt names
// the origin the browser will navigate to, before anything runs.
#[test]
fn a_remote_web_inspection_requires_approval_and_shows_its_origin() {
    let (result, runs) = ask_with_one_web_diagnostic(
        "chat-web-remote-inspection",
        "inspect_web_page",
        r#"{"url":"https://example.com/app"}"#,
    );

    assert_eq!(runs, 0);
    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);
    let proposal = result
        .command_proposal
        .expect("remote inspection needs approval");
    assert_eq!(proposal.risk, "browser-high");
    assert!(proposal.requires_approval);
    assert!(
        proposal
            .prompt
            .contains("Target origin: `https://example.com`"),
        "{}",
        proposal.prompt
    );
    assert!(proposal.prompt.contains("https://example.com/app"));
}

#[test]
fn a_remote_web_scenario_requires_approval_as_high_risk() {
    let (result, runs) = ask_with_one_web_diagnostic(
        "chat-web-remote-scenario",
        "run_web_scenario",
        r##"{"url":"https://example.com/app","actions":[{"action":"click","selector":"#register-btn"}]}"##,
    );

    assert_eq!(runs, 0);
    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);
    let proposal = result
        .command_proposal
        .expect("remote scenario needs approval");
    assert_eq!(proposal.risk, "browser-high");
    assert!(
        proposal
            .prompt
            .contains("Target origin: `https://example.com`"),
        "{}",
        proposal.prompt
    );
    assert!(proposal.prompt.contains("https://example.com/app"));
}

// A host that only starts with a loopback name, or hides one in userinfo,
// is remote. The prompt must name the host the browser will actually reach.
#[test]
fn loopback_look_alike_urls_require_approval_and_show_the_real_origin() {
    for (url, origin) in [
        (
            "http://localhost.example.com/",
            "http://localhost.example.com",
        ),
        (
            "http://127.0.0.1.example.com/",
            "http://127.0.0.1.example.com",
        ),
        ("http://localhost@example.com/", "http://example.com"),
    ] {
        let (result, runs) = ask_with_one_web_diagnostic(
            "chat-web-loopback-look-alike",
            "inspect_web_page",
            &format!(r#"{{"url":"{url}"}}"#),
        );

        assert_eq!(runs, 0, "{url}");
        assert_eq!(result.task.status, TaskStatus::WaitingForApproval, "{url}");
        let proposal = result.command_proposal.expect("look-alike needs approval");
        assert_eq!(proposal.risk, "browser-high", "{url}");
        assert!(
            proposal
                .prompt
                .contains(&format!("Target origin: `{origin}`")),
            "{url}: {}",
            proposal.prompt
        );
    }
}

#[test]
fn browser_diagnostic_session_approval_allows_later_scenarios() {
    let repo = temp_dir("chat-web-session-approval");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(
            StaticWebDiagnosticsRunner::new("Scenario diagnostics captured."),
        ));
    let scenario_call = ToolCall {
        id: "call_web".to_string(),
        name: "run_web_scenario".to_string(),
        arguments_json: "{\"url\":\"http://localhost:5001/\",\"actions\":[{\"action\":\"click\",\"selector\":\"#register-btn\"}]}".to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![scenario_call.clone()]],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Try registering on the local web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let proposal = result.command_proposal.expect("scenario needs approval");
    assert!(proposal.allow_browser_diagnostics_for_session);
    let mut resume_adapter =
        MockModelAdapter::new("The diagnostic shows the button handler is failing.");
    let resumed = resume_command_decision_with_options(
        &engine,
        &proposal.id,
        true,
        ResumeDecisionOptions {
            allow_browser_diagnostics_for_session: true,
        },
        &mut resume_adapter,
    );

    assert_eq!(resumed.task.status, TaskStatus::Complete);
    assert!(
        engine
            .session_store
            .browser_diagnostics_allowed_for_session(&resumed.session.id)
            .unwrap()
    );
    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    assert!(audit_log.contains("browser_diagnostic_approval_decision"));
    assert!(audit_log.contains("approved_for_session"));

    let mut second_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            "The second scenario ran under the session diagnostic approval.".to_string(),
        ],
        vec![vec![scenario_call], Vec::new()],
    );
    let cancel = CancelToken::new();
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let second = engine
        .chat_orchestrator
        .ask_with_session(
            &repo,
            "Try that scenario again.",
            &[],
            Some(&resumed.session.id),
            &mut second_adapter,
            &mut sink,
        )
        .unwrap();

    assert!(second.command_proposal.is_none());
    assert_eq!(second.task.status, TaskStatus::Complete);
    assert!(second.response.contains("session diagnostic approval"));

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 109 D5: **Approve for this session** on a command card runs it, and
/// the next turn's proposal of the same command in the same directory runs
/// without a card, its row saying why. A run that then changes a tracked file
/// loses the approval, and the turn says so.
#[test]
fn a_command_approved_for_the_session_runs_without_a_card_until_a_run_changes_a_file() {
    use std::os::unix::fs::PermissionsExt;
    let repo = temp_dir("chat-command-session-approval");
    write_fixture(&repo, "README.md", "# Project\n");
    write_fixture(&repo, ".gitignore", ".damaian/\ntarget/\n");
    write_fixture(
        &repo,
        "bin/check",
        "#!/bin/sh\nmkdir -p target && echo built > target/out\nif [ -f write-source ]; then echo changed > README.md; fi\necho checked\n",
    );
    fs::set_permissions(repo.join("bin/check"), fs::Permissions::from_mode(0o755)).unwrap();
    run_git(&repo, &["init", "-q"]);
    run_git(&repo, &["add", "."]);
    run_git(
        &repo,
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "init",
        ],
    );
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let check_call = ToolCall {
        id: "call_check".to_string(),
        name: "run_command".to_string(),
        arguments_json: "{\"command\":\"bin/check\",\"reason\":\"Run the project check\"}"
            .to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![check_call.clone()]],
    );
    let mut on_token = |_token: &str| {};
    let first = engine
        .chat_orchestrator
        .ask(&repo, "Run the check.", &[], &mut adapter, &mut on_token)
        .unwrap();
    let proposal = first.command_proposal.expect("an unknown program asks");
    assert!(proposal.session_approvable, "{proposal:?}");
    assert!(proposal.session_approval_refusal.is_empty());

    engine
        .validation_orchestrator
        .approve_for_session(&first.session.id, &proposal.id, "test_user")
        .unwrap();
    let mut resume_adapter = MockModelAdapter::new("The check passed.");
    let resumed = resume_command_decision_with_options(
        &engine,
        &proposal.id,
        true,
        ResumeDecisionOptions::default(),
        &mut resume_adapter,
    );
    assert!(resumed.command_proposal.is_none());

    let ask_again = |adapter: &mut MockModelAdapter| {
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |_event: TurnProgress| {};
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .ask_with_session(
                &repo,
                "Run the check again.",
                &[],
                Some(&first.session.id),
                adapter,
                &mut sink,
            )
            .unwrap()
    };
    let mut second_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "It passed again.".to_string()],
        vec![vec![check_call.clone()], Vec::new()],
    );
    let second = ask_again(&mut second_adapter);
    assert!(second.command_proposal.is_none(), "no card the second time");
    let messages = engine
        .session_store
        .read_messages(&first.session.id)
        .unwrap();
    assert!(
        messages.iter().any(|message| message
            .content
            .starts_with("Ran `bin/check` (approved for this session)")),
        "{messages:?}"
    );
    let audit_log = fs::read_to_string(repo.join(".damaian/audit/events.jsonl")).unwrap();
    assert!(audit_log.contains("command_approved_for_session"));
    assert!(audit_log.contains("session_approval"));

    // This run changes a tracked file: the approval is revoked and the turn
    // reports it; the next proposal asks again.
    fs::write(repo.join("write-source"), "").unwrap();
    let mut third_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![vec![check_call.clone()], Vec::new()],
    );
    let third = ask_again(&mut third_adapter);
    assert!(third.command_proposal.is_none());
    assert!(
        third
            .response
            .contains("`bin/check` changed the repository (`README.md`)"),
        "{}",
        third.response
    );
    let mut fourth_adapter =
        MockModelAdapter::new_sequence_with_tool_calls(vec![String::new()], vec![vec![check_call]]);
    let fourth = ask_again(&mut fourth_adapter);
    assert!(fourth.command_proposal.is_some(), "it asks again");

    fs::remove_dir_all(repo).unwrap();
}

// Spec 12 §5.4: "Allow browser diagnostics for this session" covers loopback
// only. After it is granted, a remote URL still needs its own approval, is
// not offered the grant, and cannot extend it at resume.
#[test]
fn browser_diagnostic_session_approval_does_not_cover_remote_urls() {
    let repo = temp_dir("chat-web-session-approval-remote");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    let runner = CountingWebDiagnosticsRunner::default();
    let runs = runner.calls.clone();
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(runner));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_web".to_string(),
            name: "run_web_scenario".to_string(),
            arguments_json: r##"{"url":"http://localhost:5001/","actions":[{"action":"click","selector":"#register-btn"}]}"##.to_string(),
        }]],
    );
    let mut on_token = |_token: &str| {};
    let local = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Try registering on the local web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();
    let local_proposal = local.command_proposal.expect("scenario needs approval");
    let granted = resume_command_decision_with_options(
        &engine,
        &local_proposal.id,
        true,
        ResumeDecisionOptions {
            allow_browser_diagnostics_for_session: true,
        },
        &mut MockModelAdapter::new("The local scenario ran."),
    );
    let session_id = granted.session.id.clone();
    assert!(
        engine
            .session_store
            .browser_diagnostics_allowed_for_session(&session_id)
            .unwrap()
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    let mut remote_adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_remote".to_string(),
                name: "inspect_web_page".to_string(),
                arguments_json: r#"{"url":"https://example.com/app"}"#.to_string(),
            }],
            Vec::new(),
        ],
    );
    let cancel = CancelToken::new();
    let mut on_progress = |_event: TurnProgress| {};
    let mut sink = TurnSink {
        on_token: &mut on_token,
        on_progress: &mut on_progress,
        cancel: &cancel,
        steering: None,
    };
    let remote = engine
        .chat_orchestrator
        .ask_with_session(
            &repo,
            "Now check the deployed app.",
            &[],
            Some(&session_id),
            &mut remote_adapter,
            &mut sink,
        )
        .unwrap();

    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(remote.task.status, TaskStatus::WaitingForApproval);
    let remote_proposal = remote
        .command_proposal
        .expect("the session grant does not cover a remote URL");
    assert_eq!(remote_proposal.risk, "browser-high");
    assert!(!remote_proposal.allow_browser_diagnostics_for_session);

    // A client that asks for the session grant anyway gets a one-off approval.
    let resumed = resume_command_decision_with_options(
        &engine,
        &remote_proposal.id,
        true,
        ResumeDecisionOptions {
            allow_browser_diagnostics_for_session: true,
        },
        &mut MockModelAdapter::new("The remote page loaded."),
    );
    assert_eq!(resumed.task.status, TaskStatus::Complete);
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    let remote_decision = audit_log
        .lines()
        .find(|line| {
            line.contains("browser_diagnostic_approval_decision")
                && line.contains(&remote_proposal.id)
        })
        .expect("remote decision is audited");
    assert!(
        remote_decision.contains("approved_once"),
        "{remote_decision}"
    );

    fs::remove_dir_all(repo).unwrap();
}

// Observation 21: a scenario card whose resumed turn failed once showed
// Approve again. The decision is spent on the first resume, before the model
// is called, so a second one for the same id is refused and runs nothing —
// whether it comes back through the resume or as a stored-proposal run.
#[test]
fn a_scenario_whose_resumed_turn_failed_cannot_be_approved_again() {
    let repo = temp_dir("chat-web-second-approval");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    let runner = CountingWebDiagnosticsRunner::default();
    let runs = runner.calls.clone();
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(runner));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new()],
        vec![vec![ToolCall {
            id: "call_web".to_string(),
            name: "run_web_scenario".to_string(),
            arguments_json: r##"{"url":"http://localhost:5001/","actions":[{"action":"click","selector":"#register-btn"}]}"##.to_string(),
        }]],
    );
    let mut on_token = |_token: &str| {};
    let paused = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Try registering on the local web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();
    let proposal = paused.command_proposal.expect("scenario needs approval");

    let resume = |adapter: &mut dyn ModelAdapter| {
        let cancel = CancelToken::new();
        let mut on_token = |_token: &str| {};
        let mut on_progress = |_event: TurnProgress| {};
        let mut sink = TurnSink {
            on_token: &mut on_token,
            on_progress: &mut on_progress,
            cancel: &cancel,
            steering: None,
        };
        engine
            .chat_orchestrator
            .resume_after_command_decision_with_options(
                &proposal.id,
                true,
                "tester",
                adapter,
                &mut sink,
                ResumeDecisionOptions::default(),
            )
    };
    // The scenario runs, then the provider refuses the call that follows it,
    // as in the live run the observation came from.
    struct RefusingModel;
    impl ModelAdapter for RefusingModel {
        fn stream_response(
            &mut self,
            _request: &ModelRequest,
            _cancel: &CancelToken,
            _on_token: &mut dyn FnMut(&str),
            _on_wait: &mut dyn FnMut(u64),
        ) -> Result<workspace_engine::ModelRun> {
            Err(ClientError::Provider(
                workspace_engine::ProviderRefusal::BadRequest,
                "refused".to_string(),
            ))
        }
    }
    let _first = resume(&mut RefusingModel);
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    let second = resume(&mut MockModelAdapter::new("Ran it again."));
    let error = second.expect_err("a spent decision is refused").to_string();
    assert!(error.contains("No pending chat turn"), "{error}");
    let stored = engine.validation_orchestrator.run_proposal(
        &proposal.id,
        true,
        "tester",
        None,
        &CancelToken::new(),
        &mut |_line: &str| {},
    );
    assert!(
        stored.is_err(),
        "a browser diagnostic is not a stored command"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the scenario ran once");

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn invalid_web_scenario_actions_are_rejected_before_execution() {
    let repo = temp_dir("chat-web-invalid-action");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(
            StaticWebDiagnosticsRunner::new("unused"),
        ));
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            "I'll use the supported wait action instead.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_web".to_string(),
                name: "run_web_scenario".to_string(),
                arguments_json:
                    "{\"url\":\"http://localhost:5001/\",\"actions\":[{\"action\":\"wait_for_timeout\",\"ms\":1000}]}"
                        .to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Debug the local web app.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.response.contains("supported wait"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(messages.iter().any(|message| {
        message.role == "tool"
            && message
                .content
                .contains("Unsupported web scenario action `wait_for_timeout`")
    }));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn repeated_failed_browser_diagnostics_are_stopped() {
    let repo = temp_dir("chat-web-retry-limit");
    write_fixture(&repo, "README.md", "# Web app\n");
    let mut config = test_config(&repo);
    config.agent_tool_retry_limit = 2;
    config.model_providers.push(native_tool_provider());
    let mut engine = WorkspaceEngine::new(config);
    engine
        .chat_orchestrator
        .set_web_diagnostics_runner(WebDiagnosticsRunnerHandle::new(
            StaticWebDiagnosticsRunner::error("browser unavailable"),
        ));
    let call = ToolCall {
        id: "call_web".to_string(),
        name: "inspect_web_page".to_string(),
        arguments_json: "{\"url\":\"http://localhost:5001/\"}".to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            String::new(),
            String::new(),
            "I changed approach after the repeated browser diagnostic failed.".to_string(),
        ],
        vec![
            vec![call.clone()],
            vec![call.clone()],
            vec![call],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Inspect http://localhost:5001/ in the browser.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.response.contains("changed approach"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("Change approach"))
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn tool_round_exhaustion_pauses_when_model_still_requests_tools() {
    // Spec 61: at the round cap with no token ceiling, the turn pauses as a
    // `round_budget` approval before the forced final call, instead of ending
    // `ToolBudgetExhausted`. The forced call is made only on *Answer now*.
    let repo = temp_dir("chat-tool-budget-paused");
    write_fixture(&repo, "README.md", "# Tool budget\n");
    let mut config = test_config(&repo);
    config.agent_max_tool_rounds = 1;
    // This scenario reaches the action cap with a `read_git_status` round,
    // which spec 59 classifies as exploration. Pin the allowance to zero so it
    // keeps exercising the action budget it was written against, exactly as
    // before spec 59 (requirement 6 / the "same rounds, stop reason and audit
    // sequence" acceptance criterion).
    config.agent_max_exploration_rounds = 0;
    // Spec 107 D3: an ordinary Code turn continues past its round checkpoint while it makes
    // progress under the default task budget. Lowering that budget to the round limit keeps
    // this test on the round-budget pause it was written against.
    config.worker_task_budget_action_rounds = 1;
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            "DAMAIAN_COMMAND_V1\nCOMMAND: pwd\nREASON: Still need another tool.\nEND_COMMAND\n"
                .to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_status".to_string(),
                name: "read_git_status".to_string(),
                arguments_json: "{}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(&repo, "Check status.", &[], &mut adapter, &mut on_token)
        .unwrap();

    assert_eq!(result.task.status, TaskStatus::WaitingForApproval);
    assert!(result.round_budget_proposal.is_some());
    assert_eq!(
        adapter.requests.len(),
        1,
        "no forced final call before the choice"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn web_debug_prompts_use_the_web_round_limit() {
    let repo = temp_dir("chat-web-debug-limit");
    write_fixture(&repo, "README.md", "# Web debug\n");
    let mut config = test_config(&repo);
    config.agent_max_tool_rounds = 8;
    config.agent_web_debug_max_tool_rounds = 12;
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("Done.");

    let (progress, _) = collect_turn_progress(
        &engine,
        &repo,
        "Why does the button on http://localhost:5001/ do nothing?",
        &mut adapter,
    );

    let first_model_phase = progress
        .iter()
        .find_map(|event| match event {
            TurnProgress::Phase(phase) if phase.kind == PhaseKind::Model => Some(phase),
            _ => None,
        })
        .expect("a model phase");
    assert_eq!(first_model_phase.max_rounds, 12);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_dispatches_propose_patch_tool_call_and_returns_reviewable_patch() {
    let repo = temp_dir("chat-propose-patch");
    write_fixture(&repo, "README.md", "# Chat propose patch test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "I've prepared the patch for review.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                arguments_json: "{\"summary\":\"Add greeting helper\",\"files\":[{\"path\":\"src/greeting.rs\",\"content\":\"pub fn greet() -> &'static str { \\\"hi\\\" }\\n\"}]}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Add a greeting helper function",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let proposal = result.patch_proposal.expect("expected a patch proposal");
    assert_eq!(proposal.summary, "Add greeting helper");
    assert_eq!(proposal.files.len(), 1);
    assert_eq!(proposal.files[0].path, "src/greeting.rs");
    assert_eq!(result.task.status.as_str(), "waiting_for_approval");
    assert!(result.command_proposal.is_none());
    // Spec 116 requirement 12: the engine's patch line is tagged where it is
    // written, with its words unchanged.
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let last = messages.last().expect("the patch line is stored");
    assert!(
        last.content.starts_with("I've prepared a patch"),
        "{}",
        last.content
    );
    assert_eq!(last.kind.as_deref(), Some("patch_prepared"));

    // The tool-call path must produce a patch that applies exactly like one
    // from the text-envelope `propose_edit` flow.
    let apply_result = engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &proposal.patch_id, None, None, "test_user", false)
        .unwrap();
    assert_eq!(
        apply_result.applied_files,
        vec!["src/greeting.rs".to_string()]
    );
    let written = fs::read_to_string(repo.join("src/greeting.rs")).unwrap();
    assert!(written.contains("pub fn greet"));

    fs::remove_dir_all(repo).unwrap();
}

// When the provider stops at its output-token ceiling (finish_reason
// "length"), a `propose_patch` call arrives with its `arguments` JSON cut off
// mid-string and cannot be decoded. That must not end the turn silently — the
// old behavior marked the task complete with only the model's lead-in prose
// ("Let me create all the necessary files:") and no patch. The failure is fed
// back so the model can retry with a smaller call in a later round.
#[test]
fn chat_truncated_propose_patch_tool_call_is_fed_back_for_retry() {
    let repo = temp_dir("chat-propose-patch-truncated");
    write_fixture(&repo, "README.md", "# Chat propose patch truncated test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "Let me create all the necessary files:".to_string(),
            "I've prepared a smaller patch for review.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                // Cut off mid-`content`, exactly as a `length` finish produces.
                arguments_json:
                    "{\"summary\":\"Scaffold Vite app\",\"files\":[{\"path\":\"package.json\",\"content\":\"{\\n  \\\"name\\\": \\\"snake"
                        .to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "propose_patch".to_string(),
                arguments_json:
                    "{\"summary\":\"Add package.json\",\"files\":[{\"path\":\"package.json\",\"content\":\"{}\\n\"}]}"
                        .to_string(),
            }],
        ],
    )
    .with_truncated(vec![true, false]);
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Scaffold a TypeScript + Vite project",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    // The retry's patch survives instead of the turn dying on the truncation.
    let proposal = result.patch_proposal.expect("expected a patch proposal");
    assert_eq!(proposal.summary, "Add package.json");
    assert_eq!(proposal.files.len(), 1);
    assert_eq!(proposal.files[0].path, "package.json");
    assert_eq!(result.task.status.as_str(), "waiting_for_approval");

    // The dropped call is recorded rather than vanishing, and the feedback
    // names truncation as the cause so the model shrinks the retry.
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    let note = messages
        .iter()
        .find(|message| message.role == "tool" && message.content.contains("propose_patch"))
        .expect("expected the undecodable call to be recorded");
    assert!(note.content.contains("maximum output length"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_propose_patch_tool_call_with_restricted_path_feeds_error_back_for_retry() {
    let repo = temp_dir("chat-propose-patch-restricted");
    write_fixture(&repo, "README.md", "# Chat propose patch restricted test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            String::new(),
            "Wrote the change to an allowed file instead.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                arguments_json: "{\"summary\":\"Store a secret\",\"files\":[{\"path\":\".env\",\"content\":\"SECRET=1\\n\"}]}".to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "propose_patch".to_string(),
                arguments_json: "{\"summary\":\"Add config helper\",\"files\":[{\"path\":\"src/config.rs\",\"content\":\"pub const NAME: &str = \\\"demo\\\";\\n\"}]}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Add a config helper",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let proposal = result
        .patch_proposal
        .expect("expected a patch proposal from the corrected retry");
    assert_eq!(proposal.files[0].path, "src/config.rs");

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(messages.iter().any(|message| {
        message.role == "tool" && message.content.contains("Cannot propose that patch")
    }));

    fs::remove_dir_all(repo).unwrap();
}

/// Observation 99: a `propose_patch` whose every file already holds the
/// proposed content raises no card. The model is told the patch changes
/// nothing and carries on; an unchanged file beside a real change is left out
/// of the patch it does propose.
#[test]
fn chat_propose_patch_that_changes_nothing_is_fed_back_and_raises_no_card() {
    let repo = temp_dir("chat-propose-patch-noop");
    write_fixture(&repo, "README.md", "# Noop\n");
    write_fixture(&repo, "src/a.rs", "pub fn a() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let call = |id: &str, files: serde_json::Value| ToolCall {
        id: id.to_string(),
        name: "propose_patch".to_string(),
        arguments_json: serde_json::json!({"summary": "Touch a", "files": files}).to_string(),
    };
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), String::new()],
        vec![
            vec![call(
                "call_1",
                serde_json::json!([{"path": "src/a.rs", "content": "pub fn a() {}\n"}]),
            )],
            vec![call(
                "call_2",
                serde_json::json!([
                    {"path": "src/a.rs", "content": "pub fn a() {}\n"},
                    {"path": "src/b.rs", "content": "pub fn b() {}\n"},
                ]),
            )],
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(&repo, "Add b", &[], &mut adapter, &mut on_token)
        .unwrap();

    let proposal = result.patch_proposal.expect("the second call proposes b");
    let paths: Vec<&str> = proposal
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, ["src/b.rs"], "the unchanged a.rs is left out");
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(messages.iter().any(|message| {
        message.role == "tool" && message.content.contains("the patch changes nothing")
    }));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_dispatches_read_file_tool_call_and_feeds_content_back() {
    let repo = temp_dir("chat-read-file");
    write_fixture(&repo, "docs/notes.md", "The answer is 42.\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "The notes say the answer is 42.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments_json: "{\"path\":\"docs/notes.md\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What do the notes say?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.response.contains("42"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages.iter().any(|message| {
            message.role == "tool" && message.content.contains("The answer is 42")
        })
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_read_file_tool_call_on_restricted_path_feeds_error_back() {
    let repo = temp_dir("chat-read-file-restricted");
    write_fixture(&repo, ".env", "SECRET=1\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "I can't access that file.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments_json: "{\"path\":\".env\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What's in the .env file?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("Cannot read"))
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_dispatches_search_codebase_tool_call() {
    let repo = temp_dir("chat-search-codebase");
    write_fixture(&repo, "src/auth.rs", "fn login() {}\n");
    write_fixture(&repo, "src/other.rs", "fn unrelated() {}\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Login logic is in src/auth.rs.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "search_codebase".to_string(),
                arguments_json: "{\"query\":\"login\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Where is login handled?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.response.contains("src/auth.rs"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("auth.rs"))
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_dispatches_git_status_and_git_diff_tool_calls() {
    let repo = temp_dir("chat-git-tools");
    write_fixture(&repo, "README.md", "hello\n");
    run_git(&repo, &["init", "-q"]);
    run_git(&repo, &["add", "README.md"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Damaian Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            "baseline",
        ],
    );
    fs::write(repo.join("README.md"), "hello world\n").unwrap();

    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            String::new(),
            String::new(),
            "README.md has uncommitted changes.".to_string(),
        ],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "read_git_status".to_string(),
                arguments_json: "{}".to_string(),
            }],
            vec![ToolCall {
                id: "call_2".to_string(),
                name: "read_git_diff".to_string(),
                arguments_json: "{\"staged\":false}".to_string(),
            }],
            Vec::new(),
        ],
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "What changed in the working tree?",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.response.contains("README.md"));
    let messages = engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message.role == "tool" && message.content.contains("README.md"))
    );
    assert!(
        messages
            .iter()
            .any(|message| { message.role == "tool" && message.content.contains("+hello world") })
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_returns_command_approval_when_command_exits_sandbox() {
    let repo = temp_dir("chat-command-approval");
    write_fixture(&repo, "README.md", "# Chat command approval\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: npm test\nREASON: Run project tests.\nEND_COMMAND\n",
    );
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(&repo, "Run the tests.", &[], &mut adapter, &mut on_token)
        .unwrap();

    let proposal = result
        .command_proposal
        .expect("approval-required command should create proposal metadata");
    assert_eq!(proposal.command, "npm test");
    assert!(proposal.requires_approval);
    // The UI needs this to decide whether to offer "allow always".
    assert!(proposal.allow_always);
    assert!(
        result.response.starts_with("Asks first:"),
        "{}",
        result.response
    );
    // The task is paused awaiting a human decision, not finished — a prior
    // bug marked it Complete even though the model never got to answer.
    assert_eq!(result.task.status.as_str(), "waiting_for_approval");
    assert!(
        engine
            .chat_orchestrator
            .has_pending_chat_command(&proposal.id)
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 62 Task 3: the first line of an approval prompt is the policy's own
/// reason, not one sentence about a sandbox; a blocked command says what
/// blocked it and offers no approval at all.
#[test]
fn command_proposal_response_leads_with_the_deciding_cause() {
    let repo = temp_dir("chat-approval-cause");
    write_fixture(&repo, "README.md", "# Approval cause\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut on_token = |_token: &str| {};

    let mut shell_control = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: git status && git log -p | head\nREASON: Compare state.\nEND_COMMAND\n",
    );
    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Compare the working tree with the index.",
            &[],
            &mut shell_control,
            &mut on_token,
        )
        .unwrap();
    let first_line = result
        .response
        .lines()
        .next()
        .expect("an approval prompt has a first line");
    assert!(first_line.starts_with("Asks first:"), "{}", result.response);
    assert!(first_line.contains("`&&`"), "{}", result.response);
    assert!(first_line.contains("`|`"), "{}", result.response);
    assert!(
        result.response.contains("git status && git log -p | head"),
        "{}",
        result.response
    );
    assert!(
        !first_line.to_lowercase().contains("sandbox"),
        "{}",
        result.response
    );

    let mut config = test_config(&repo);
    config.command_blocklist.push("echo forbidden".to_string());
    let engine = WorkspaceEngine::new(config);
    let mut blocked = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: echo forbidden\nREASON: Try it anyway.\nEND_COMMAND\n",
    );
    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Try the blocked command.",
            &[],
            &mut blocked,
            &mut on_token,
        )
        .unwrap();
    assert!(
        result
            .response
            .starts_with("Blocked by your rule `deny echo forbidden *` (user config)"),
        "{}",
        result.response
    );
    assert!(
        result.response.contains("`echo forbidden`"),
        "{}",
        result.response
    );
    assert!(
        result.response.contains("will not run"),
        "{}",
        result.response
    );
    assert!(!result.response.contains("approval"), "{}", result.response);
    let proposal = result
        .command_proposal
        .expect("a blocked command still yields proposal metadata");
    assert!(proposal.blocked);

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 62 requirement 4: nothing shown to the user or sent to the model about
/// local commands claims a sandbox exists. The turn covers the system prompt,
/// the native tool descriptions, the approval prompt and its prompt text, an
/// auto-run command's result, and the audit status this task renames.
#[test]
fn no_local_command_string_shown_or_sent_contains_sandbox() {
    let repo = temp_dir("chat-local-command-wording");
    write_fixture(&repo, "README.md", "# Local command wording\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut on_token = |_token: &str| {};

    let mut approval = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: git status && git log -p\nREASON: Compare state.\nEND_COMMAND\n",
    );
    let result = engine
        .chat_orchestrator
        .ask(&repo, "Compare state.", &[], &mut approval, &mut on_token)
        .unwrap();
    let proposal = result
        .command_proposal
        .expect("shell control needs approval");
    assert!(!result.response.to_lowercase().contains("sandbox"));
    assert!(
        !proposal.prompt.to_lowercase().contains("sandbox"),
        "{}",
        proposal.prompt
    );
    for message in engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap()
    {
        assert!(
            !message.content.to_lowercase().contains("sandbox"),
            "{message:?}"
        );
    }
    let request = &approval.requests[0];
    assert!(
        !request.messages[0]
            .content
            .to_lowercase()
            .contains("sandbox")
    );
    let tools = request.tools.as_ref().expect("native tools are offered");
    assert!(tools.iter().any(|tool| tool.name == "run_command"));
    for tool in tools {
        assert!(
            !tool.description.to_lowercase().contains("sandbox"),
            "{}: {}",
            tool.name,
            tool.description
        );
    }

    let mut auto_run = MockModelAdapter::new_sequence(vec![
        "DAMAIAN_COMMAND_V1\nCOMMAND: pwd\nREASON: Inspect the working directory.\nEND_COMMAND\n"
            .to_string(),
        "The working directory was inspected.".to_string(),
    ]);
    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Print the working directory.",
            &[],
            &mut auto_run,
            &mut on_token,
        )
        .unwrap();
    assert!(result.command_proposal.is_none());
    for message in engine
        .session_store
        .read_messages(&result.session.id)
        .unwrap()
    {
        assert!(
            !message.content.to_lowercase().contains("sandbox"),
            "{message:?}"
        );
    }
    for request in &auto_run.requests {
        for message in &request.messages {
            assert!(
                !message.content.to_lowercase().contains("sandbox"),
                "a command turn sent sandbox to the model: {message:?}"
            );
        }
    }
    let audit =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    assert!(!audit.to_lowercase().contains("sandbox"), "{audit}");
    assert!(audit.contains("complete_with_command"), "{audit}");

    fs::remove_dir_all(repo).unwrap();
}

/// Spec 62 §5.3: the model is told what actually happens to a command it
/// requests — a short list of read-only commands runs without asking, and
/// everything else waits for the user's approval.
#[test]
fn the_auto_run_description_says_the_policy_runs_it_without_asking() {
    let repo = temp_dir("chat-auto-run-description");
    write_fixture(&repo, "README.md", "# Auto-run description\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new(
        "DAMAIAN_COMMAND_V1\nCOMMAND: git status && git log -p\nREASON: Compare state.\nEND_COMMAND\n",
    );
    let mut on_token = |_token: &str| {};

    engine
        .chat_orchestrator
        .ask(&repo, "Compare state.", &[], &mut adapter, &mut on_token)
        .unwrap();

    let request = &adapter.requests[0];
    let system_prompt = &request.messages[0].content;
    assert!(
        system_prompt.contains("runs a short list of read-only commands without asking"),
        "{system_prompt}"
    );
    assert!(!system_prompt.contains("sandbox-safe"), "{system_prompt}");
    let run_command = request
        .tools
        .as_ref()
        .expect("native tools are offered")
        .iter()
        .find(|tool| tool.name == "run_command")
        .expect("run_command is offered");
    assert!(
        run_command
            .description
            .contains("runs a short list of read-only commands without asking"),
        "{}",
        run_command.description
    );
    assert!(!run_command.description.contains("sandbox-safe"));

    fs::remove_dir_all(repo).unwrap();
}

// The exact shape that reached the UI as "the agent made a patch but I can't
// review it": the model asks for a command, the user approves, and the resumed
// turn proposes a patch. The resumed result must carry that proposal — it is
// the only way the patch reaches the review UI, and a turn that ends this way
// is otherwise indistinguishable from one that simply finished talking.
#[test]
fn chat_resume_after_command_approval_surfaces_a_patch_proposal() {
    let repo = temp_dir("chat-resume-patch-proposal");
    write_fixture(&repo, "README.md", "# Chat resume patch test\n");
    let mut config = test_config(&repo);
    config.model_providers.push(native_tool_provider());
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![
            "DAMAIAN_COMMAND_V1\nCOMMAND: printf checking-repo\nREASON: Inspect before scaffolding.\nEND_COMMAND\n"
                .to_string(),
            "I've prepared the scaffold for review.".to_string(),
        ],
        vec![
            Vec::new(),
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "propose_patch".to_string(),
                arguments_json:
                    "{\"summary\":\"Scaffold entry point\",\"files\":[{\"path\":\"index.html\",\"content\":\"<!doctype html>\\n\"}]}"
                        .to_string(),
            }],
        ],
    );
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Scaffold the project.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();
    let proposal = first
        .command_proposal
        .expect("unclassified command should require approval");

    let resumed = resume_command_decision(&engine, &proposal.id, true, &mut adapter);

    let patch = resumed
        .patch_proposal
        .expect("resumed turn must surface the patch it proposed");
    assert_eq!(patch.summary, "Scaffold entry point");
    assert_eq!(patch.files.len(), 1);
    assert_eq!(patch.files[0].path, "index.html");
    assert_eq!(resumed.task.status.as_str(), "waiting_for_approval");

    // Nothing is written until the user approves the patch itself; approving
    // the command must not be mistaken for approving the file change.
    assert!(!repo.join("index.html").exists());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_resumes_after_command_approval_and_answers_using_the_result() {
    let repo = temp_dir("chat-resume-approve");
    write_fixture(&repo, "README.md", "# Chat resume test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    // A generic, unclassified command lands in the policy's catch-all
    // bucket (`requires_approval: true` regardless of config flags) while
    // still being something every test machine can actually execute.
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "DAMAIAN_COMMAND_V1\nCOMMAND: printf hello-from-sandbox\nREASON: Verify sandbox execution.\nEND_COMMAND\n"
            .to_string(),
        "The sandbox printed the expected marker.".to_string(),
    ]);
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(&repo, "Print a marker.", &[], &mut adapter, &mut on_token)
        .unwrap();
    let proposal = first
        .command_proposal
        .expect("unclassified command should require approval");
    assert!(proposal.requires_approval);

    let resumed = resume_command_decision(&engine, &proposal.id, true, &mut adapter);

    assert!(resumed.command_proposal.is_none());
    assert!(resumed.response.contains("expected marker"));
    assert_eq!(resumed.task.status.as_str(), "complete");
    assert!(
        !engine
            .chat_orchestrator
            .has_pending_chat_command(&proposal.id)
    );

    let messages = engine
        .session_store
        .read_messages(&resumed.session.id)
        .unwrap();
    // user, "needs approval" notice (from the first turn), tool-call
    // summary, tool result, final assistant answer (from the resumed turn).
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[0].role, "user");
    assert!(
        messages[1].content.starts_with("Asks first:"),
        "{}",
        messages[1].content
    );
    // Spec 116 requirement 12: the request is tagged; the model's own summary
    // and answer are not.
    assert_eq!(messages[1].kind.as_deref(), Some("approval_request"));
    assert_eq!(messages[2].kind, None);
    assert_eq!(messages[4].kind, None);
    assert_eq!(messages[3].role, "tool");
    assert!(messages[3].content.contains("hello-from-sandbox"));
    assert_eq!(messages[4].content, resumed.response);

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_resumes_after_command_rejection_and_answers_without_it() {
    let repo = temp_dir("chat-resume-reject");
    write_fixture(&repo, "README.md", "# Chat resume reject test\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new_sequence(vec![
        "DAMAIAN_COMMAND_V1\nCOMMAND: printf hello-from-sandbox\nREASON: Verify sandbox execution.\nEND_COMMAND\n"
            .to_string(),
        "Understood, I'll answer without running that command.".to_string(),
    ]);
    let mut on_token = |_token: &str| {};

    let first = engine
        .chat_orchestrator
        .ask(&repo, "Print a marker.", &[], &mut adapter, &mut on_token)
        .unwrap();
    let proposal = first
        .command_proposal
        .expect("unclassified command should require approval");

    let resumed = resume_command_decision(&engine, &proposal.id, false, &mut adapter);

    assert!(resumed.command_proposal.is_none());
    assert!(resumed.response.contains("answer without running"));
    assert_eq!(resumed.task.status.as_str(), "complete");
    assert!(
        !engine
            .chat_orchestrator
            .has_pending_chat_command(&proposal.id)
    );

    let messages = engine
        .session_store
        .read_messages(&resumed.session.id)
        .unwrap();
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[3].role, "tool");
    assert!(messages[3].content.contains("declined"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn attaches_unique_file_mentions_to_chat_context() {
    let repo = temp_dir("chat-file-mentions");
    write_fixture(&repo, "README.md", "# Chat test\n");
    write_fixture(
        &repo,
        "docs/USER_GUIDE.md",
        "# User guide\n\nDesktop setup and runtime notes.\n",
    );
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("The guide is available in docs/USER_GUIDE.md.");
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Check USER_GUIDE.md for correctness against current implementation.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(
        result
            .context_files
            .contains(&"docs/USER_GUIDE.md".to_string())
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_includes_root_agents_md_as_agent_instructions() {
    let repo = temp_dir("chat-root-agents");
    write_fixture(
        &repo,
        "AGENTS.md",
        "# Instructions\n\nUse small focused changes.\n",
    );
    write_fixture(&repo, "src/lib.rs", "pub fn answer() -> usize { 42 }\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Explain the library.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.context_files.contains(&"AGENTS.md".to_string()));
    let request = adapter.requests.first().expect("model request");
    assert!(
        request
            .messages
            .first()
            .expect("system prompt")
            .content
            .contains("agent_instruction"),
        "system prompt should explain AGENTS.md precedence"
    );
    let prompt = &request.messages[1].content;
    assert!(prompt.contains("--- agent_instruction: AGENTS.md ---"));
    assert!(prompt.contains("Use small focused changes."));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn chat_includes_nested_agents_md_from_broad_to_specific_scope() {
    let repo = temp_dir("chat-nested-agents");
    write_fixture(&repo, "AGENTS.md", "Root rule.\n");
    write_fixture(&repo, "crates/AGENTS.md", "Crates rule.\n");
    write_fixture(
        &repo,
        "crates/workspace-engine/AGENTS.md",
        "Workspace engine rule.\n",
    );
    write_fixture(
        &repo,
        "crates/workspace-engine/src/lib.rs",
        "pub fn engine() {}\n",
    );
    write_fixture(&repo, "crates/desktop-shell/AGENTS.md", "Shell rule.\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new("Done.");
    let mut on_token = |_token: &str| {};

    let result = engine
        .chat_orchestrator
        .ask(
            &repo,
            "Review crates/workspace-engine/src/lib.rs.",
            &[],
            &mut adapter,
            &mut on_token,
        )
        .unwrap();

    assert!(result.context_files.contains(&"AGENTS.md".to_string()));
    assert!(
        result
            .context_files
            .contains(&"crates/AGENTS.md".to_string())
    );
    assert!(
        result
            .context_files
            .contains(&"crates/workspace-engine/AGENTS.md".to_string())
    );
    assert!(
        !result
            .context_files
            .contains(&"crates/desktop-shell/AGENTS.md".to_string())
    );

    let prompt = &adapter.requests.first().expect("model request").messages[1].content;
    let root = prompt.find("agent_instruction: AGENTS.md").unwrap();
    let crates = prompt.find("agent_instruction: crates/AGENTS.md").unwrap();
    let engine_scope = prompt
        .find("agent_instruction: crates/workspace-engine/AGENTS.md")
        .unwrap();
    assert!(root < crates);
    assert!(crates < engine_scope);
    assert!(!prompt.contains("Shell rule."));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn propose_edit_includes_agents_md_in_edit_prompt() {
    let repo = temp_dir("edit-agents");
    write_fixture(&repo, "AGENTS.md", "Keep Rust examples minimal.\n");
    write_fixture(&repo, "src/lib.rs", "pub fn old() {}\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Update lib\nFILE: src/lib.rs\nSTATUS: modified\nCONTENT:\npub fn new() {}\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);

    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update src/lib.rs", &[], None, &mut adapter)
        .unwrap();

    assert!(proposal.context_files.contains(&"AGENTS.md".to_string()));
    let request = adapter.requests.first().expect("model request");
    assert!(
        request
            .messages
            .first()
            .expect("system prompt")
            .content
            .contains("agent_instruction")
    );
    let prompt = &request.messages[1].content;
    assert!(prompt.contains("--- agent_instruction: AGENTS.md ---"));
    assert!(prompt.contains("Keep Rust examples minimal."));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn builds_openai_request_json_and_extracts_stream_tokens() {
    let request = ModelRequest {
        provider: "openai".to_string(),
        model: "test-model".to_string(),
        messages: vec![ModelMessage::user("hello \"repo\"")],
        temperature: Some("0".to_string()),
        reasoning_level: Some("high".to_string()),
        stream: true,
        tools: None,
        max_tokens: None,
        request_usage: false,
        emit_cache_breakpoints: false,
        image_token_rule: workspace_engine::ImageTokenRule::default(),
    };
    let body = model_request_json(&request);
    assert!(body.contains("\"model\":\"test-model\""));
    assert!(body.contains("hello \\\"repo\\\""));
    assert!(body.contains("\"reasoning_effort\":\"high\""));

    let raw = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\" repo — ok\"}}]}\n\ndata: [DONE]\n\n";
    assert_eq!(extract_model_tokens(raw), vec!["Hello", " repo — ok"]);
}

fn effort_request(provider: &str, level: &str) -> String {
    model_request_json(&ModelRequest {
        provider: provider.to_string(),
        model: "test-model".to_string(),
        messages: vec![ModelMessage::user("hello")],
        temperature: None,
        reasoning_level: Some(level.to_string()),
        stream: true,
        tools: None,
        max_tokens: None,
        request_usage: false,
        emit_cache_breakpoints: false,
        image_token_rule: workspace_engine::ImageTokenRule::default(),
    })
}

#[test]
fn deepseek_requests_carry_the_chosen_effort() {
    for level in ["none", "low", "high", "max"] {
        let body = effort_request("deepseek", level);
        assert!(
            body.contains(&format!("\"reasoning_effort\":\"{level}\"")),
            "{level}: {body}"
        );
    }
}

#[test]
fn openrouter_requests_nest_the_effort_in_a_reasoning_object() {
    let body = effort_request("openrouter", "max");
    assert!(
        body.contains("\"reasoning\":{\"effort\":\"max\"}"),
        "{body}"
    );
    assert!(!body.contains("reasoning_effort"), "{body}");
}

#[test]
fn default_and_unsupported_levels_send_no_effort() {
    for (provider, level) in [
        ("deepseek", "default"),
        ("openrouter", "default"),
        ("openai", "default"),
        // Each provider gets only the levels it takes.
        ("deepseek", "medium"),
        ("openai", "max"),
        ("openrouter", "none"),
        // A user-defined provider's API is unknown.
        ("acme", "high"),
    ] {
        let body = effort_request(provider, level);
        assert!(
            !body.contains("reasoning_effort") && !body.contains("\"reasoning\":"),
            "{provider} {level}: {body}"
        );
    }
}

#[test]
fn reports_openai_compatible_error_payloads() {
    let request = ModelRequest {
        provider: "deepseek".to_string(),
        model: "test-model".to_string(),
        messages: vec![ModelMessage::user("hello")],
        temperature: Some("0".to_string()),
        reasoning_level: Some("high".to_string()),
        stream: true,
        tools: None,
        max_tokens: None,
        request_usage: false,
        emit_cache_breakpoints: false,
        image_token_rule: workspace_engine::ImageTokenRule::default(),
    };
    let transport = MockModelTransport::new("{\"error\":{\"message\":\"Rate limit exceeded\"}}\n");
    let mut adapter = OpenAICompatibleAdapter::new("test-model", transport);
    let error = adapter
        .stream_response(&request, &CancelToken::new(), &mut |_token| {}, &mut |_| {})
        .unwrap_err();
    assert!(error.to_string().contains("Rate limit exceeded"));
}

#[test]
fn parses_generated_edit_envelope() {
    let raw = "DAMAIAN_EDIT_V1\nSUMMARY: Update greeting\nFILE: src/app.js\nSTATUS: modified\nCONTENT:\nexport const greeting = 'hi';\nEND_FILE\nEND_PATCH\n";
    let edit = parse_generated_edit(raw).unwrap();

    assert_eq!(edit.summary, "Update greeting");
    assert_eq!(edit.changes.len(), 1);
    assert_eq!(edit.changes[0].path, "src/app.js");
    assert_eq!(
        edit.changes[0].new_content,
        "export const greeting = 'hi';\n"
    );
}

/// Without `CONTENT:` the file's text would be taken as empty.
#[test]
fn a_generated_edit_without_content_is_refused() {
    let edit = |status: &str| {
        parse_generated_edit(&format!(
            "DAMAIAN_EDIT_V1\nSUMMARY: Change\nFILE: src/app.js\nSTATUS: {status}\nEND_FILE\nEND_PATCH\n"
        ))
    };
    let error = edit("modified").unwrap_err().to_string();
    assert!(error.contains("src/app.js has no `content`"), "{error}");
    assert_eq!(edit("deleted").unwrap().changes[0].new_content, "");
}

/// The one-shot edit flow refuses to empty a file, too.
#[test]
fn a_generated_edit_never_empties_a_file() {
    let repo = temp_dir("edit-emptied");
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let mut adapter = MockModelAdapter::new(
        "DAMAIAN_EDIT_V1\nSUMMARY: Change\nFILE: src/a.js\nSTATUS: modified\nCONTENT:\nEND_FILE\nEND_PATCH\n",
    );
    let error = engine
        .edit_orchestrator
        .propose_edit(&repo, "Change it", &[], None, &mut adapter)
        .unwrap_err()
        .to_string();
    assert!(error.contains("the proposed content is empty"), "{error}");
    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn proposes_edit_stores_patch_and_applies_selected_files() {
    let repo = temp_dir("edit-apply");
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    write_fixture(&repo, "src/b.js", "export const b = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Update constants\nFILE: src/a.js\nSTATUS: modified\nCONTENT:\nexport const a = 2;\nEND_FILE\nFILE: src/b.js\nSTATUS: modified\nCONTENT:\nexport const b = 2;\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);

    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update constants", &[], None, &mut adapter)
        .unwrap();

    assert_eq!(proposal.patch.files.len(), 2);
    assert!(
        proposal.patch.files[0]
            .diff
            .contains("-export const a = 1;")
    );
    assert!(
        proposal.patch.files[0]
            .diff
            .contains("+export const a = 2;")
    );

    let approved = vec!["src/a.js".to_string()];
    let result = engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&approved),
            None,
            "tester",
            false,
        )
        .unwrap();

    assert_eq!(result.applied_files, vec!["src/a.js"]);
    assert_eq!(
        fs::read_to_string(repo.join("src/a.js")).unwrap(),
        "export const a = 2;\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/b.js")).unwrap(),
        "export const b = 1;\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

const MODE_EDIT_RESPONSE: &str = "DAMAIAN_EDIT_V1\nSUMMARY: Update a\nFILE: src/a.js\nSTATUS: modified\nCONTENT:\nexport const a = 2;\nEND_FILE\nEND_PATCH\n";

/// An engine over a one-file repo plus an existing chat session in `mode`,
/// the session the desktop app passes to `/api/propose-edit`.
fn engine_with_origin_session(
    name: &str,
    mode: workspace_engine::SessionMode,
) -> (PathBuf, WorkspaceEngine, String) {
    let repo = temp_dir(name);
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let session = engine
        .session_store
        .create_session("repo_1", "Chat")
        .unwrap();
    engine
        .session_store
        .set_session_mode(&session.id, mode, "user")
        .unwrap();
    (repo, engine, session.id)
}

/// Spec 20 §7.3 / `OBSERVATIONS.md` #12: the edit flow writes into a session
/// of its own, which reads as Code, so without this an Ask-mode conversation
/// got an applicable patch. The refusal comes before any model call and leaves
/// nothing behind.
#[test]
fn propose_edit_from_an_ask_or_plan_session_is_refused_before_the_model_is_called() {
    for mode in [
        workspace_engine::SessionMode::Ask,
        workspace_engine::SessionMode::Plan,
        workspace_engine::SessionMode::Review,
    ] {
        let (repo, engine, origin) = engine_with_origin_session("edit-origin-refused", mode);
        let sessions_before = engine.session_store.list_sessions(None).unwrap().len();
        let mut adapter = MockModelAdapter::new(MODE_EDIT_RESPONSE);

        let error = engine
            .edit_orchestrator
            .propose_edit(&repo, "Update a", &[], Some(&origin), &mut adapter)
            .expect_err("a mode that forbids patches must refuse");

        assert!(
            matches!(error, ClientError::AccessDenied(ref message)
                if message.contains(&format!("{mode:?} mode")) && message.contains("Code mode")),
            "{mode:?}: expected a mode refusal, got {error:?}"
        );
        assert!(adapter.requests.is_empty(), "{mode:?} called the model");
        assert_eq!(
            engine.session_store.list_sessions(None).unwrap().len(),
            sessions_before,
            "{mode:?} created an edit session"
        );
        assert!(
            !repo.join(".damaian").join("patches").exists(),
            "{mode:?} stored a patch"
        );

        fs::remove_dir_all(repo).unwrap();
    }
}

/// The apply half: a patch proposed while the conversation was in Code is
/// refused once the conversation switches to Ask, even though the edit
/// session the patch lives in still reads as Code.
#[test]
fn an_edit_patch_is_refused_at_apply_after_its_origin_session_switches_to_ask() {
    let (repo, engine, origin) =
        engine_with_origin_session("edit-origin-apply", workspace_engine::SessionMode::Code);
    let mut adapter = MockModelAdapter::new(MODE_EDIT_RESPONSE);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update a", &[], Some(&origin), &mut adapter)
        .expect("Code allows the proposal");
    assert_eq!(proposal.patch.origin_session_id, origin);
    assert_ne!(
        proposal.patch.session_id, origin,
        "the edit flow keeps its own session"
    );
    assert_eq!(
        engine
            .session_store
            .session_mode(&proposal.patch.session_id),
        workspace_engine::SessionMode::Code,
        "the edit session reads as Code, which is why origin has to be checked"
    );

    engine
        .session_store
        .set_session_mode(&origin, workspace_engine::SessionMode::Ask, "user")
        .unwrap();
    let error = engine
        .edit_orchestrator
        .apply_stored_patch(&repo, &proposal.patch.id, None, None, "tester", false)
        .expect_err("Ask must refuse the apply");

    assert!(
        matches!(error, ClientError::AccessDenied(ref message) if message.contains("Ask mode")),
        "expected a mode refusal, got {error:?}"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/a.js")).unwrap(),
        "export const a = 1;\n",
        "nothing may be written"
    );

    fs::remove_dir_all(repo).unwrap();
}

/// An unknown session id would read as Code, the default, so it must be an
/// error rather than a silent permission.
#[test]
fn propose_edit_rejects_an_unknown_origin_session() {
    let (repo, engine, _origin) =
        engine_with_origin_session("edit-origin-unknown", workspace_engine::SessionMode::Ask);
    let mut adapter = MockModelAdapter::new(MODE_EDIT_RESPONSE);

    let error = engine
        .edit_orchestrator
        .propose_edit(
            &repo,
            "Update a",
            &[],
            Some("session_missing"),
            &mut adapter,
        )
        .expect_err("an unknown session must not pass as Code");

    assert!(
        matches!(error, ClientError::InvalidInput(_)),
        "got {error:?}"
    );
    assert!(adapter.requests.is_empty());

    fs::remove_dir_all(repo).unwrap();
}

// curl reports a `speed-time` abort as "Operation too slow", not as a timeout,
// so without this the transport's own stall guard would read as a permanent
// failure and skip the retry that a transient stall deserves.
#[test]
fn classifies_a_stalled_transfer_as_retryable() {
    assert!(workspace_engine::error::is_retryable_message(
        "Model provider transport failed: curl: (28) Operation too slow. Less than 1 bytes/sec transferred the last 90 seconds"
    ));
    assert!(!workspace_engine::error::is_retryable_message(
        "Path is restricted by policy: .env"
    ));
}

/// Concatenated session journals for a test repo, so a test can assert on the
/// task-status transitions the orchestrator recorded.
///
/// Only `*.jsonl` files are journals. The `sessions/locks/` sidecar directory
/// sits beside them, and reading every entry as a file panics on it.
fn read_session_journals(repo: &Path) -> String {
    let sessions = repo.join(".damaian").join("sessions");
    let mut combined = String::new();
    for entry in fs::read_dir(sessions).unwrap() {
        let entry = entry.unwrap();
        if !entry.file_type().unwrap().is_file() {
            continue;
        }
        if !entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            continue;
        }
        combined.push_str(&fs::read_to_string(entry.path()).unwrap());
    }
    combined
}

// A patch refused by path policy is a dead end the user has to be told about:
// before this was recorded, the task sat at `running` forever and the audit log
// held no trace of the refusal, leaving the failure invisible after the fact.
#[test]
fn propose_edit_records_failure_when_patch_touches_restricted_path() {
    let repo = temp_dir("edit-restricted-failure");
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Add credentials file\nFILE: .env\nSTATUS: added\nCONTENT:\nTOKEN=abc\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);

    let error = engine
        .edit_orchestrator
        .propose_edit(&repo, "introduce a .env file", &[], None, &mut adapter)
        .unwrap_err();

    // The message has to name the offending path, or the user cannot tell which
    // of the proposed files was refused.
    assert!(error.to_string().contains(".env"), "error: {error}");

    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    assert!(audit_log.contains("edit_failed"), "audit: {audit_log}");
    assert!(!audit_log.contains("patch_proposed"));
    assert!(read_session_journals(&repo).contains("\"status\":\"failed\""));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn propose_edit_records_failure_when_model_output_is_unparsable() {
    let repo = temp_dir("edit-unparsable-failure");
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let mut adapter = MockModelAdapter::new("Sure! Here is my analysis of the README.\n");

    let error = engine
        .edit_orchestrator
        .propose_edit(&repo, "validate the README", &[], None, &mut adapter)
        .unwrap_err();

    assert!(
        error.to_string().contains("DAMAIAN_EDIT_V1"),
        "error: {error}"
    );

    let audit_log =
        fs::read_to_string(repo.join(".damaian").join("audit").join("events.jsonl")).unwrap();
    assert!(audit_log.contains("edit_failed"), "audit: {audit_log}");
    assert!(read_session_journals(&repo).contains("\"status\":\"failed\""));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rejects_selected_patch_files_without_modifying_workspace() {
    let repo = temp_dir("edit-reject-selected");
    write_fixture(&repo, "src/a.js", "export const a = 1;\n");
    write_fixture(&repo, "src/b.js", "export const b = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Update constants\nFILE: src/a.js\nSTATUS: modified\nCONTENT:\nexport const a = 2;\nEND_FILE\nFILE: src/b.js\nSTATUS: modified\nCONTENT:\nexport const b = 2;\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update constants", &[], None, &mut adapter)
        .unwrap();

    let rejected = vec!["src/b.js".to_string()];
    let rejected_path = engine
        .edit_orchestrator
        .reject_stored_patch_files(&proposal.patch.id, &rejected, "tester")
        .unwrap();
    let rejection_record = fs::read_to_string(rejected_path).unwrap();
    assert!(rejection_record.contains("REJECTED_PATH"));
    assert!(rejection_record.contains("src/b.js"));
    assert_eq!(
        fs::read_to_string(repo.join("src/a.js")).unwrap(),
        "export const a = 1;\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/b.js")).unwrap(),
        "export const b = 1;\n"
    );

    let approved = vec!["src/a.js".to_string()];
    let result = engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&approved),
            None,
            "tester",
            false,
        )
        .unwrap();
    assert_eq!(result.applied_files, vec!["src/a.js"]);
    assert_eq!(
        fs::read_to_string(repo.join("src/a.js")).unwrap(),
        "export const a = 2;\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src/b.js")).unwrap(),
        "export const b = 1;\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rejects_unknown_selected_patch_file() {
    let repo = temp_dir("edit-unknown-selected");
    write_fixture(&repo, "src/app.js", "export const value = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Update value\nFILE: src/app.js\nSTATUS: modified\nCONTENT:\nexport const value = 2;\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update value", &[], None, &mut adapter)
        .unwrap();
    let approved = vec!["src/app.js".to_string(), "src/missing.js".to_string()];

    let error = engine
        .edit_orchestrator
        .apply_stored_patch(
            &repo,
            &proposal.patch.id,
            Some(&approved),
            None,
            "tester",
            false,
        )
        .unwrap_err();
    assert!(matches!(error, ClientError::InvalidInput(_)));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rejects_stored_patch_without_modifying_workspace() {
    let repo = temp_dir("edit-reject");
    write_fixture(&repo, "src/app.js", "export const value = 1;\n");
    let config = test_config(&repo);
    let engine = WorkspaceEngine::new(config);
    let response = "DAMAIAN_EDIT_V1\nSUMMARY: Update value\nFILE: src/app.js\nSTATUS: modified\nCONTENT:\nexport const value = 2;\nEND_FILE\nEND_PATCH\n";
    let mut adapter = MockModelAdapter::new(response);
    let proposal = engine
        .edit_orchestrator
        .propose_edit(&repo, "Update value", &[], None, &mut adapter)
        .unwrap();

    let rejected_path = engine
        .edit_orchestrator
        .reject_stored_patch(&proposal.patch.id, "tester")
        .unwrap();

    assert!(rejected_path.exists());
    assert_eq!(
        fs::read_to_string(repo.join("src/app.js")).unwrap(),
        "export const value = 1;\n"
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn proposes_command_and_requires_approval_for_risky_execution() {
    let repo = temp_dir("command-approval");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "npm test", "Run project tests")
        .unwrap();

    assert_eq!(proposal.risk, CommandRisk::Medium);
    assert!(proposal.requires_approval);

    let error = engine
        .validation_orchestrator
        .run_proposal(
            &proposal.id,
            false,
            "tester",
            None,
            &CancelToken::new(),
            &mut |_line: &str| {},
        )
        .expect_err("approval should be required");
    assert!(matches!(error, ClientError::ApprovalRequired(_)));

    fs::remove_dir_all(repo).unwrap();
}

/// One approval runs a command once: approving a proposal that already ran is
/// refused and runs nothing (spec 37 rehearsal problem 17, where a card that
/// stayed approvable ran `gh pr view` a second time).
#[test]
fn an_approved_proposal_runs_once() {
    let repo = temp_dir("command-run-once");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "echo ran >> runs.txt", "Append a line")
        .unwrap();
    let run = || {
        engine.validation_orchestrator.run_proposal(
            &proposal.id,
            true,
            "tester",
            None,
            &CancelToken::new(),
            &mut |_line: &str| {},
        )
    };

    run().unwrap();
    let error = run().expect_err("a second approval must not run the command again");
    assert!(
        matches!(&error, ClientError::InvalidInput(message) if message.contains("already run")),
        "{error:?}"
    );
    assert_eq!(fs::read_to_string(repo.join("runs.txt")).unwrap(), "ran\n");

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn executes_stored_command_and_persists_redacted_output() {
    let repo = temp_dir("command-run");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "printf token=supersecretvalue", "Capture output")
        .unwrap();

    let record = engine
        .validation_orchestrator
        .run_proposal(
            &proposal.id,
            true,
            "tester",
            None,
            &CancelToken::new(),
            &mut |_line: &str| {},
        )
        .unwrap();

    assert_eq!(record.execution.exit_code, Some(0));
    assert!(record.stdout_ref.exists());
    let stdout = fs::read_to_string(record.stdout_ref).unwrap();
    assert!(stdout.contains("[REDACTED_"));
    assert!(!stdout.contains("supersecretvalue"));
    assert!(record.summary_ref.exists());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn proposes_detected_validation_commands() {
    let repo = temp_dir("validation-plan");
    write_fixture(
        &repo,
        "package.json",
        "{\"scripts\":{\"test\":\"node --test\",\"lint\":\"eslint .\"}}\n",
    );
    let engine = WorkspaceEngine::new(test_config(&repo));
    let (map, _) = engine.repository_map(&repo).unwrap();
    let proposals = engine
        .validation_orchestrator
        .propose_detected_validations(&repo, &map)
        .unwrap();

    assert!(
        proposals
            .iter()
            .any(|proposal| proposal.command == "npm test")
    );
    assert!(
        proposals
            .iter()
            .any(|proposal| proposal.command == "npm run lint")
    );

    fs::remove_dir_all(repo).unwrap();
}

/// Rebuilds the effective config the way the app would after a repository
/// overlay was written, but without touching the developer's real user or
/// admin config, so these assertions don't depend on machine state.
/// `Allow Always` now writes `command_allowlist.<repository_id>` to *user*
/// config, so the grant and its per-repository resolution are covered by
/// `tests/repository_config_trust.rs` alongside the boundary that made the
/// move necessary. The three tests that used to live here asserted the
/// repository file was written, which is exactly the behaviour spec 34
/// removed.

#[test]
fn refuses_to_permanently_allow_blocked_command() {
    let repo = temp_dir("command-allow-always-blocked");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "git reset --hard", "Discard everything")
        .unwrap();
    assert!(proposal.blocked);

    let error = engine
        .validation_orchestrator
        .allow_command_always(&proposal.id, "tester")
        .expect_err("blocked commands cannot be permanently allowed");
    assert!(matches!(error, ClientError::PolicyBlocked(_)));
    assert!(!Config::repository_config_path(&repo).exists());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn refuses_to_permanently_allow_shell_control_command() {
    // An allowlist entry for these could never match, because the
    // shell-control gate is checked before the allowlist. Offering it would
    // promise something the policy then refuses to honor.
    let repo = temp_dir("command-allow-always-shell");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "cat notes.txt | grep todo", "Search notes")
        .unwrap();

    let error = engine
        .validation_orchestrator
        .allow_command_always(&proposal.id, "tester")
        .expect_err("shell-control commands cannot be permanently allowed");
    assert!(matches!(error, ClientError::PolicyBlocked(_)));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn refuses_to_permanently_allow_when_all_commands_need_approval() {
    let repo = temp_dir("command-allow-always-strict");
    let config = Config {
        require_approval_for_all_commands: true,
        ..test_config(&repo)
    };
    let engine = WorkspaceEngine::new(config);
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "npm test", "Run tests")
        .unwrap();

    let error = engine
        .validation_orchestrator
        .allow_command_always(&proposal.id, "tester")
        .expect_err("allowlisting cannot satisfy require_approval_for_all_commands");
    assert!(matches!(error, ClientError::PolicyBlocked(_)));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn rejects_stored_command_without_execution() {
    let repo = temp_dir("command-reject");
    let engine = WorkspaceEngine::new(test_config(&repo));
    let proposal = engine
        .validation_orchestrator
        .propose_command(&repo, "pwd", "Inspect cwd")
        .unwrap();

    let rejected_path = engine
        .validation_orchestrator
        .reject_proposal(&proposal.id, "tester")
        .unwrap();

    assert!(rejected_path.exists());

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn config_overlay_round_trips_policy_values() {
    let root = temp_dir("config-overlay");
    let path = root.join("user.conf");
    let mut overlay = ConfigOverlay::default();
    overlay
        .set("command_allowlist", "npm test|cargo test")
        .unwrap();
    overlay.set("secret_patterns", "INTERNAL_TOKEN").unwrap();
    overlay.set("audit_retention_days", "7").unwrap();
    overlay.save(&path).unwrap();

    let loaded = ConfigOverlay::load(&path).unwrap();
    assert_eq!(
        loaded.command_allowlist,
        Some(vec!["npm test".to_string(), "cargo test".to_string()])
    );
    assert_eq!(
        loaded.secret_patterns,
        Some(vec!["INTERNAL_TOKEN".to_string()])
    );
    assert_eq!(loaded.audit_retention_days, Some(7));

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn config_overlay_accepts_model_api_key_references() {
    let env_overlay = ConfigOverlay::parse("model_api_key_env=DEEPSEEK_API_KEY\n").unwrap();
    assert_eq!(
        env_overlay.model_api_key_env,
        Some("DEEPSEEK_API_KEY".to_string())
    );

    let keychain_overlay =
        ConfigOverlay::parse("model_api_key_env=keychain: model-api-key\n").unwrap();
    assert_eq!(
        keychain_overlay.model_api_key_env,
        Some("keychain:model-api-key".to_string())
    );
}

#[test]
fn config_overlay_applies_provider_defaults_and_reasoning_level() {
    let overlay =
        ConfigOverlay::parse("model_provider=deedseek\nmodel_reasoning_level=High\n").unwrap();
    assert_eq!(overlay.model_provider, Some("deepseek".to_string()));
    assert_eq!(overlay.model_reasoning_level, Some("high".to_string()));

    let mut config = Config::default();
    config.apply_overlay(overlay);

    assert_eq!(config.model_provider, "deepseek");
    assert_eq!(config.model_base_url, "https://api.deepseek.com");
    assert_eq!(config.model_api_key_env, "DEEPSEEK_API_KEY");
    // The retired `deepseek-chat` alias is no longer the default; selecting
    // the provider picks a current model, which also carries a real ceiling.
    assert_eq!(config.model_name, "deepseek-v4-flash");
    assert_eq!(config.max_output_tokens(), Some(65_536));
    assert_eq!(config.model_reasoning_level, "high");
}

#[test]
fn openrouter_builtin_provider_resolves_its_endpoint_key_and_models() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=openrouter\n\
             model_provider.openrouter.label=OpenRouter\n",
        )
        .unwrap(),
    );

    assert_eq!(config.model_provider, "openrouter");
    assert_eq!(config.model_base_url, "https://openrouter.ai/api/v1");
    assert_eq!(config.model_api_key_env, "OPENROUTER_API_KEY");
    assert_eq!(config.model_name, "anthropic/claude-sonnet-5.5");
    assert!(config.supports_native_tools());

    let provider = config
        .model_provider_config("openrouter")
        .expect("the partial overlay is seeded from the built-in entry");
    assert_eq!(
        provider.models,
        vec![
            "anthropic/claude-sonnet-5.5".to_string(),
            "anthropic/claude-opus-5.5".to_string(),
            "anthropic/claude-haiku-5.5".to_string(),
            "openai/gpt-6.1-sol".to_string(),
            "google/gemini-3.8-flash".to_string(),
            "deepseek/deepseek-v4.1-flash".to_string(),
            "x-ai/grok-4.7".to_string(),
            "moonshotai/kimi-k3.1-pro".to_string(),
            "z-ai/glm-5.3".to_string(),
            "qwen/qwen3.8-max-prime".to_string(),
        ]
    );
    assert!(provider.provider_reports_usage);
}

#[test]
fn a_user_defined_provider_defaults_to_native_tool_calling() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=acme\n\
             model_provider.acme.base_url=https://acme.example.test\n\
             model_provider.acme.api_key_env=ACME_API_KEY\n\
             model_provider.acme.models=acme-1\n",
        )
        .unwrap(),
    );

    assert!(config.supports_native_tools());
}

#[test]
fn an_explicit_native_tool_opt_out_is_kept() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=acme\n\
             model_provider.acme.base_url=https://acme.example.test\n\
             model_provider.acme.api_key_env=ACME_API_KEY\n\
             model_provider.acme.models=acme-1\n\
             model_provider.acme.supports_native_tools=false\n",
        )
        .unwrap(),
    );

    assert!(!config.supports_native_tools());
}

#[test]
fn provider_usage_reporting_defaults_on_and_can_be_turned_off() {
    // On by default so a provider that supports the standard field is measured
    // without the user configuring anything; off is the escape hatch for one
    // that rejects it, per spec 19 §5.2.
    let mut config = Config::default();
    assert!(config.provider_reports_usage());

    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\nmodel_provider.deepseek.provider_reports_usage=false\n",
        )
        .unwrap(),
    );

    assert!(!config.provider_reports_usage());
}

#[test]
fn no_configured_rates_means_no_cost_figure() {
    // §4 rules out a built-in price table, so silence is the correct answer
    // until the user supplies their own numbers.
    let config = Config::default();

    assert_eq!(
        config.estimated_cost(&TokenUsage::estimated(1_000_000, 1_000_000)),
        None
    );
}

#[test]
fn one_rate_alone_produces_no_cost_figure() {
    // Half the rates would produce a number that silently omits half the
    // bill, which is worse than showing nothing.
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(concat!(
            "model_provider=deepseek\n",
            "model_provider.deepseek.price_per_million_input_tokens=0.27\n",
        ))
        .unwrap(),
    );

    assert_eq!(
        config.estimated_cost(&TokenUsage::estimated(1_000_000, 1_000_000)),
        None
    );
}

#[test]
fn configured_rates_produce_a_cost_from_the_users_own_numbers() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(concat!(
            "model_provider=deepseek\n",
            "model_provider.deepseek.price_per_million_input_tokens=0.27\n",
            "model_provider.deepseek.price_per_million_output_tokens=1.10\n",
        ))
        .unwrap(),
    );

    let cost = config
        .estimated_cost(&TokenUsage::estimated(2_000_000, 1_000_000))
        .expect("configured rates should produce a figure");

    assert!(
        (cost.amount() - (0.27 * 2.0 + 1.10)).abs() < 1e-9,
        "cost was {}",
        cost.amount()
    );
    assert!(
        !cost.is_upper_bound(),
        "a run with no cache split reported is priced exactly, not as a bound"
    );
}

/// Spec 49 §5.3's table, one test per row.
mod cached_rate {
    use super::*;

    /// 1,000,000 input tokens of which 800,000 hit the cache.
    fn cached_usage() -> TokenUsage {
        TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cached_input_tokens: Some(800_000),
            source: UsageSource::Measured,
        }
    }

    fn config_with(extra: &str) -> Config {
        let mut config = Config::default();
        config.apply_overlay(
            ConfigOverlay::parse(&format!(
                concat!(
                    "model_provider=deepseek\n",
                    "model_provider.deepseek.price_per_million_input_tokens=0.27\n",
                    "model_provider.deepseek.price_per_million_output_tokens=1.10\n",
                    "{}"
                ),
                extra
            ))
            .unwrap(),
        );
        config
    }

    #[test]
    fn a_configured_cached_rate_splits_the_input_tokens_across_two_rates() {
        let config =
            config_with("model_provider.deepseek.price_per_million_cached_input_tokens=0.027\n");

        let estimate = config
            .estimated_cost(&cached_usage())
            .expect("configured rates should produce a figure");

        // 200,000 uncached at 0.27/M + 800,000 cached at 0.027/M + 1M output.
        let expected = 0.27 * 0.2 + 0.027 * 0.8 + 1.10;
        assert!(
            (estimate.amount() - expected).abs() < 1e-9,
            "cost was {}",
            estimate.amount()
        );
        assert!(
            !estimate.is_upper_bound(),
            "with a cached rate configured the figure is exact, not a bound"
        );
    }

    #[test]
    fn a_split_with_no_cached_rate_is_priced_at_the_full_rate_and_labelled_a_bound() {
        // §5.3's deliberate softening of #19's both-rates-or-nothing rule. The
        // direction of the error is what makes it safe: without a cached rate
        // the figure can only be too high, and "at most $0.04" is useful where
        // a silent blank is not.
        let config = config_with("");

        let estimate = config
            .estimated_cost(&cached_usage())
            .expect("the base rates alone still produce a figure");

        let expected = 0.27 + 1.10;
        assert!(
            (estimate.amount() - expected).abs() < 1e-9,
            "cost was {}",
            estimate.amount()
        );
        assert!(
            estimate.is_upper_bound(),
            "a figure that ignores a reported cache discount must say it is a ceiling"
        );
    }

    #[test]
    fn no_split_reported_is_priced_exactly_as_before() {
        let config = config_with("");

        let estimate = config
            .estimated_cost(&TokenUsage::estimated(1_000_000, 1_000_000))
            .expect("configured rates should produce a figure");

        assert!((estimate.amount() - (0.27 + 1.10)).abs() < 1e-9);
        assert!(
            !estimate.is_upper_bound(),
            "nothing was reported as cached, so nothing is being ignored"
        );
    }

    #[test]
    fn a_cached_rate_alone_does_not_produce_a_cost() {
        // #19's both-rates rule is softened for the *label*, never for the
        // requirement that both base rates exist.
        let mut config = Config::default();
        config.apply_overlay(
            ConfigOverlay::parse(concat!(
                "model_provider=deepseek\n",
                "model_provider.deepseek.price_per_million_cached_input_tokens=0.027\n",
            ))
            .unwrap(),
        );

        assert!(config.estimated_cost(&cached_usage()).is_none());
    }

    #[test]
    fn a_reported_cache_miss_is_not_an_upper_bound() {
        // `Some(0)` is a measurement, not silence: the provider said none of
        // it hit, so the full rate is exactly right and labelling it a bound
        // would understate what we know.
        let config = config_with("");
        let usage = TokenUsage {
            cached_input_tokens: Some(0),
            ..cached_usage()
        };

        let estimate = config.estimated_cost(&usage).expect("a figure");

        assert!(!estimate.is_upper_bound());
    }

    #[test]
    fn a_mistyped_cached_price_is_refused_rather_than_quietly_wrong() {
        assert!(
            ConfigOverlay::parse(
                "model_provider.deepseek.price_per_million_cached_input_tokens=free\n"
            )
            .is_err()
        );
    }
}

#[test]
fn a_mistyped_price_is_refused_rather_than_quietly_wrong() {
    assert!(
        ConfigOverlay::parse("model_provider.deepseek.price_per_million_input_tokens=free\n")
            .is_err()
    );
    assert!(
        ConfigOverlay::parse("model_provider.deepseek.price_per_million_input_tokens=-1\n")
            .is_err()
    );
}

#[test]
fn default_config_has_no_configured_model_providers() {
    let config = Config::default();

    assert!(config.model_providers.is_empty());
    assert!(!config.to_policy_text().contains("model_provider.openai."));
    assert!(!config.to_policy_text().contains("model_provider.deepseek."));
}

#[test]
fn config_overlay_supports_agent_tool_round_limits() {
    let overlay = ConfigOverlay::parse(
        "agent_max_tool_rounds=9\n\
         agent_web_debug_max_tool_rounds=13\n\
         agent_tool_retry_limit=3\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.apply_overlay(overlay.clone());

    assert_eq!(config.agent_max_tool_rounds, 9);
    assert_eq!(config.agent_web_debug_max_tool_rounds, 13);
    assert_eq!(config.agent_tool_retry_limit, 3);
    let serialized = overlay.to_policy_text();
    assert!(serialized.contains("agent_max_tool_rounds=9"));
    assert!(serialized.contains("agent_web_debug_max_tool_rounds=13"));
    assert!(serialized.contains("agent_tool_retry_limit=3"));
}

#[test]
fn config_rejects_out_of_range_tool_round_limits() {
    assert!(ConfigOverlay::parse("agent_max_tool_rounds=0\n").is_err());
    assert!(ConfigOverlay::parse("agent_web_debug_max_tool_rounds=17\n").is_err());
    assert!(ConfigOverlay::parse("agent_tool_retry_limit=0\n").is_err());
}

#[test]
fn exploration_round_allowance_accepts_zero_where_the_action_budget_refuses_it() {
    // Spec 59 requirement 6: `0` means "no exploration allowance" and must be
    // accepted, unlike `agent_max_tool_rounds`, whose parser refuses 0.
    let overlay = ConfigOverlay::parse("agent_max_exploration_rounds=0\n").expect("0 must parse");
    let mut config = Config::default();
    config.apply_overlay(overlay);
    assert_eq!(config.agent_max_exploration_rounds, 0);
    assert!(ConfigOverlay::parse("agent_max_tool_rounds=0\n").is_err());
}

#[test]
fn exploration_round_allowance_clamps_values_above_its_ceiling_to_32() {
    let at_ceiling = ConfigOverlay::parse("agent_max_exploration_rounds=32\n").unwrap();
    let mut config = Config::default();
    config.apply_overlay(at_ceiling);
    assert_eq!(config.agent_max_exploration_rounds, 32);

    for too_big in ["33", "100", "1000"] {
        let overlay =
            ConfigOverlay::parse(&format!("agent_max_exploration_rounds={too_big}\n")).unwrap();
        let mut config = Config::default();
        config.apply_overlay(overlay);
        assert_eq!(
            config.agent_max_exploration_rounds, 32,
            "a value above 32 must clamp to 32"
        );
    }
}

#[test]
fn exploration_round_allowance_defaults_to_24() {
    assert_eq!(Config::default().agent_max_exploration_rounds, 24);
}

#[test]
fn exploration_round_allowance_round_trips_through_config_show_and_the_overlay_serializer() {
    let config = Config::default();
    assert!(
        config
            .to_policy_text()
            .contains("agent_max_exploration_rounds=24"),
        "got: {}",
        config.to_policy_text()
    );

    let overlay = ConfigOverlay::parse("agent_max_exploration_rounds=16\n").unwrap();
    let text = overlay.to_policy_text();
    assert!(
        text.contains("agent_max_exploration_rounds=16"),
        "got: {text}"
    );
    assert_eq!(ConfigOverlay::parse(&text).unwrap(), overlay);
}

#[test]
fn turn_notes_chars_accept_zero_where_the_window_refuses_it() {
    // Spec 65 requirement 3: `0` means "notes off" and must be accepted,
    // unlike `agent_max_tool_rounds`, whose parser refuses 0.
    let overlay = ConfigOverlay::parse("agent_max_turn_notes_chars=0\n").expect("0 must parse");
    let mut config = Config::default();
    config.apply_overlay(overlay);
    assert_eq!(config.agent_max_turn_notes_chars, 0);
    assert!(ConfigOverlay::parse("agent_max_tool_rounds=0\n").is_err());
}

#[test]
fn turn_notes_chars_clamps_values_above_its_ceiling() {
    let at_ceiling = ConfigOverlay::parse("agent_max_turn_notes_chars=32000\n").unwrap();
    let mut config = Config::default();
    config.apply_overlay(at_ceiling);
    assert_eq!(config.agent_max_turn_notes_chars, 32_000);

    for too_big in ["32001", "999999"] {
        let overlay =
            ConfigOverlay::parse(&format!("agent_max_turn_notes_chars={too_big}\n")).unwrap();
        let mut config = Config::default();
        config.apply_overlay(overlay);
        assert_eq!(
            config.agent_max_turn_notes_chars, 32_000,
            "a value above 32,000 must clamp to the ceiling"
        );
    }
}

#[test]
fn turn_notes_chars_defaults_to_8000() {
    assert_eq!(Config::default().agent_max_turn_notes_chars, 8_000);
}

#[test]
fn turn_notes_chars_round_trips_through_config_show_and_the_overlay_serializer() {
    let config = Config::default();
    assert!(
        config
            .to_policy_text()
            .contains("agent_max_turn_notes_chars=8000"),
        "got: {}",
        config.to_policy_text()
    );

    let overlay = ConfigOverlay::parse("agent_max_turn_notes_chars=4000\n").unwrap();
    let text = overlay.to_policy_text();
    assert!(
        text.contains("agent_max_turn_notes_chars=4000"),
        "got: {text}"
    );
    assert_eq!(ConfigOverlay::parse(&text).unwrap(), overlay);
}

#[test]
fn provider_defaults_preserve_keychain_references() {
    let overlay =
        ConfigOverlay::parse("model_api_key_env=keychain:model-api-key\nmodel_provider=deepseek\n")
            .unwrap();
    let mut config = Config::default();
    config.apply_overlay(overlay);

    assert_eq!(config.model_api_key_env, "keychain:model-api-key");
}

/// The key a loaded config names must be the one switching to its provider
/// names, whatever order the file lists them in (spec 73). A user who saved a
/// new key on the provider's page kept being sent the stale global one.
#[test]
fn a_providers_own_keychain_key_wins_over_the_global_reference() {
    for text in [
        "model_provider=deepseek\n\
         model_api_key_env=keychain:model-api-key\n\
         model_provider.deepseek.api_key_env=keychain:DEEPSEEK_API_KEY\n",
        "model_api_key_env=keychain:model-api-key\n\
         model_provider.deepseek.api_key_env=keychain:DEEPSEEK_API_KEY\n\
         model_provider=deepseek\n",
    ] {
        let mut config = Config::default();
        config.apply_overlay(ConfigOverlay::parse(text).unwrap());
        assert_eq!(config.model_api_key_env, "keychain:DEEPSEEK_API_KEY");

        let mut switched = config.clone();
        switched.apply_model_provider_defaults();
        assert_eq!(switched.model_api_key_env, config.model_api_key_env);
    }
}

#[test]
fn a_custom_provider_without_a_key_reference_keeps_the_global_one() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_api_key_env=keychain:model-api-key\n\
             model_provider.acme.base_url=https://api.acme.test\n\
             model_provider.acme.models=acme-large\n\
             model_provider=acme\n",
        )
        .unwrap(),
    );

    assert_eq!(config.model_api_key_env, "keychain:model-api-key");
}

/// Spec 79: the model's window is its own field. The per-turn packing budget
/// keeps its default when only the window is declared, and is never larger
/// than the window.
#[test]
fn the_context_window_is_separate_from_the_per_turn_budget() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\n\
             model_name=deepseek-v4-flash\n\
             model_provider.deepseek.context_window=1000000\n",
        )
        .unwrap(),
    );
    assert_eq!(config.context_window(), Some(1_000_000));
    assert_eq!(config.context_token_budget(), 64_000);

    // The built-in window applies without the line.
    let mut builtin = Config::default();
    builtin.apply_overlay(ConfigOverlay::parse("model_provider=deepseek\n").unwrap());
    assert_eq!(builtin.context_window(), Some(1_000_000));

    // A budget above the window is clamped to it.
    let mut clamped = Config::default();
    clamped.apply_overlay(
        ConfigOverlay::parse(
            "model_provider.acme.base_url=https://api.acme.test\n\
             model_provider.acme.models=acme-large\n\
             model_provider.acme.context_token_budget=500000\n\
             model_provider.acme.context_window=128000\n\
             model_provider=acme\n",
        )
        .unwrap(),
    );
    assert_eq!(clamped.context_window(), Some(128_000));
    assert_eq!(clamped.context_token_budget(), 128_000);

    // No window known: the budget stands alone.
    let mut unknown = Config::default();
    unknown.apply_overlay(
        ConfigOverlay::parse(
            "model_provider.acme.base_url=https://api.acme.test\n\
             model_provider.acme.models=acme-large\n\
             model_provider=acme\n",
        )
        .unwrap(),
    );
    assert_eq!(unknown.context_window(), None);
    assert_eq!(
        unknown.context_token_budget(),
        DEFAULT_CONTEXT_TOKEN_BUDGET as usize
    );
}

#[test]
fn the_context_window_round_trips_through_policy_text() {
    let overlay = ConfigOverlay::parse("model_provider.deepseek.context_window=1000000\n").unwrap();
    let text = overlay.to_policy_text();
    assert!(
        text.contains("model_provider.deepseek.context_window=1000000"),
        "{text}"
    );
    assert_eq!(ConfigOverlay::parse(&text).unwrap(), overlay);
    assert!(ConfigOverlay::parse("model_provider.deepseek.context_window=0\n").is_err());
}

#[test]
fn config_overlay_supports_custom_model_providers() {
    let overlay = ConfigOverlay::parse(
        "model_provider.acme.label=Acme AI\n\
         model_provider.acme.base_url=https://api.acme.test\n\
         model_provider.acme.api_key_env=keychain:acme-ai-key\n\
         model_provider.acme.models=acme-large|acme-fast\n\
         model_provider=acme\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.apply_overlay(overlay.clone());

    assert_eq!(overlay.model_providers.len(), 1);
    assert_eq!(config.model_provider, "acme");
    assert_eq!(config.model_base_url, "https://api.acme.test");
    assert_eq!(config.model_api_key_env, "keychain:acme-ai-key");
    assert_eq!(config.model_name, "acme-large");
    assert_eq!(
        config.model_provider_config("acme").unwrap().models.clone(),
        vec!["acme-large".to_string(), "acme-fast".to_string()]
    );
    assert!(
        config
            .to_policy_text()
            .contains("model_provider.acme.base_url=https://api.acme.test")
    );
}

// DeepSeek's own default is 4096 output tokens, which silently truncates a
// multi-file `propose_patch` call mid-arguments, so the built-in provider
// pins the documented 8192 ceiling instead of leaving the field off.
#[test]
fn deepseek_output_token_ceiling_follows_the_selected_model() {
    let ceiling_for = |model: &str| {
        let mut config = Config::default();
        config.apply_overlay(
            ConfigOverlay::parse(&format!("model_provider=deepseek\nmodel_name={model}\n"))
                .unwrap(),
        );
        config.max_output_tokens()
    };

    // V4 models accept far more than the retired aliases they replaced, so
    // pinning every DeepSeek request to the legacy 8192 would needlessly
    // force multi-file patches into extra round trips.
    assert_eq!(ceiling_for("deepseek-v4-flash"), Some(65_536));
    assert_eq!(ceiling_for("deepseek-v4-pro"), Some(65_536));

    // The legacy aliases keep their real ceiling: too large is a hard API
    // error, which is worse than the extra round trip too small costs.
    assert_eq!(ceiling_for("deepseek-chat"), Some(8_192));
    assert_eq!(ceiling_for("deepseek-reasoner"), Some(8_192));

    // An unrecognized DeepSeek model falls back to the conservative ceiling
    // rather than to no ceiling at all.
    assert_eq!(ceiling_for("deepseek-something-new"), Some(8_192));

    // Providers whose defaults are generous stay unpinned.
    let mut openai = Config::default();
    openai.apply_overlay(ConfigOverlay::parse("model_provider=openai\n").unwrap());
    assert_eq!(openai.max_output_tokens(), None);
}

// The repository-context budget was a hardcoded 16_000 at both `build_context`
// call sites. It now resolves per model, with the old literal as the fallback
// so a config that says nothing behaves exactly as it did before.
#[test]
fn context_token_budget_follows_the_selected_model() {
    let budget_for = |provider: &str, model: &str| {
        let mut config = Config::default();
        config.apply_overlay(
            ConfigOverlay::parse(&format!("model_provider={provider}\nmodel_name={model}\n"))
                .unwrap(),
        );
        config.context_token_budget()
    };

    assert_eq!(budget_for("deepseek", "deepseek-v4-flash"), 64_000);
    assert_eq!(budget_for("deepseek", "deepseek-v4-pro"), 64_000);

    // Everything else gets the default, 64,000 since 2026-11-24 (was 16,000).
    let default = DEFAULT_CONTEXT_TOKEN_BUDGET as usize;
    assert_eq!(default, 64_000);
    assert_eq!(budget_for("deepseek", "deepseek-chat"), default);
    assert_eq!(budget_for("openai", "gpt-4.1"), default);
    assert_eq!(
        Config::default().context_token_budget(),
        DEFAULT_CONTEXT_TOKEN_BUDGET as usize
    );
}

// The provider editor shows `builtin_token_defaults` as the value of a blank
// field, so it must be exactly what the resolvers fall back to.
#[test]
fn builtin_token_defaults_match_what_a_blank_field_resolves_to() {
    for (provider, model) in [
        ("deepseek", "deepseek-v4-flash"),
        ("deepseek", "deepseek-chat"),
        ("deepseek", "some-future-model"),
        ("openai", "gpt-4.1"),
        ("custom", "anything"),
    ] {
        let mut config = Config::default();
        config.apply_overlay(
            ConfigOverlay::parse(&format!("model_provider={provider}\nmodel_name={model}\n"))
                .unwrap(),
        );
        let (output, context) = builtin_token_defaults(provider, model);
        assert_eq!(config.max_output_tokens(), output, "{provider}/{model}");
        assert_eq!(
            config.context_token_budget(),
            context as usize,
            "{provider}/{model}"
        );
    }
    assert_eq!(
        builtin_token_defaults("deepseek", "deepseek-v4-pro"),
        (Some(65_536), 64_000)
    );
    assert_eq!(
        builtin_token_defaults("openai", "gpt-4.1"),
        (None, DEFAULT_CONTEXT_TOKEN_BUDGET)
    );
}

#[test]
fn configured_context_token_budget_overrides_the_model_default() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\n\
             model_name=deepseek-v4-flash\n\
             model_provider.deepseek.context_token_budget=200000\n",
        )
        .unwrap(),
    );
    assert_eq!(config.context_token_budget(), 200_000);
    assert!(
        config
            .to_policy_text()
            .contains("model_provider.deepseek.context_token_budget=200000")
    );

    // The two budgets are independent: pinning input must not disturb output.
    assert_eq!(config.max_output_tokens(), Some(65_536));

    assert!(ConfigOverlay::parse("model_provider.deepseek.context_token_budget=0\n").is_err());
    assert!(ConfigOverlay::parse("model_provider.deepseek.context_token_budget=big\n").is_err());
}

// An explicit per-install ceiling outranks the built-in model table, so a user
// on V4 can opt into the full 384000 the model actually allows.
#[test]
fn configured_output_token_ceiling_overrides_the_model_default() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\n\
             model_name=deepseek-v4-flash\n\
             model_provider.deepseek.max_output_tokens=384000\n",
        )
        .unwrap(),
    );
    assert_eq!(config.max_output_tokens(), Some(384_000));
}

// A user overlay that customizes a built-in provider without mentioning
// max_output_tokens (the common shape: label + models + supports_native_tools)
// must not shadow the built-in ceiling — doing so would silently reinstate
// DeepSeek's 4096-token default and the truncated-patch failure with it.
#[test]
fn partial_provider_overlay_keeps_the_builtin_output_token_ceiling() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\n\
             model_provider.deepseek.label=DeepSeek\n\
             model_provider.deepseek.models=deepseek-chat|deepseek-reasoner\n\
             model_provider.deepseek.supports_native_tools=true\n",
        )
        .unwrap(),
    );

    assert!(config.supports_native_tools());
    assert_eq!(config.max_output_tokens(), Some(8192));
}

#[test]
fn model_provider_output_token_ceiling_round_trips_through_overlay() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider.deepseek.max_output_tokens=4096\n\
             model_provider=deepseek\n",
        )
        .unwrap(),
    );

    assert_eq!(config.max_output_tokens(), Some(4096));
    assert!(
        config
            .to_policy_text()
            .contains("model_provider.deepseek.max_output_tokens=4096")
    );

    assert!(
        ConfigOverlay::parse("model_provider.deepseek.max_output_tokens=0\n").is_err(),
        "zero is not a usable ceiling"
    );
    assert!(ConfigOverlay::parse("model_provider.deepseek.max_output_tokens=lots\n").is_err());
}

#[test]
fn mcp_server_config_round_trips_through_overlay() {
    let overlay = ConfigOverlay::parse(
        "mcp_server.filesystem.transport=stdio\n\
         mcp_server.filesystem.command=npx\n\
         mcp_server.filesystem.args=-y|@modelcontextprotocol/server-filesystem|/tmp\n\
         mcp_server.filesystem.env=LOG_LEVEL=warn|NODE_ENV=production\n\
         mcp_server.filesystem.enabled=true\n\
         mcp_server.sentry.transport=http\n\
         mcp_server.sentry.url=https://mcp.sentry.example/mcp\n\
         mcp_server.sentry.auth_token_env=keychain:mcp-sentry-token\n\
         mcp_server.sentry.enabled=false\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.apply_overlay(overlay);

    let filesystem = config.mcp_server_config("filesystem").unwrap();
    assert_eq!(filesystem.transport, McpTransport::Stdio);
    assert_eq!(filesystem.command, "npx");
    assert_eq!(
        filesystem.args,
        vec![
            "-y".to_string(),
            "@modelcontextprotocol/server-filesystem".to_string(),
            "/tmp".to_string()
        ]
    );
    assert_eq!(
        filesystem.env,
        vec![
            ("LOG_LEVEL".to_string(), "warn".to_string()),
            ("NODE_ENV".to_string(), "production".to_string())
        ]
    );
    assert!(filesystem.enabled);
    // Defaults: approval required unless explicitly disabled.
    assert!(filesystem.require_approval);

    let sentry = config.mcp_server_config("sentry").unwrap();
    assert_eq!(sentry.transport, McpTransport::Http);
    assert_eq!(sentry.url, "https://mcp.sentry.example/mcp");
    assert_eq!(sentry.auth_token_env, "keychain:mcp-sentry-token");
    assert!(!sentry.enabled);

    // Only the enabled server is offered.
    let active: Vec<&str> = config
        .active_mcp_servers()
        .iter()
        .map(|server| server.id.as_str())
        .collect();
    assert_eq!(active, vec!["filesystem"]);

    // Serialization is loadable again and preserves the transport-specific keys.
    let policy = config.to_policy_text();
    assert!(policy.contains("mcp_server.filesystem.command=npx"));
    assert!(policy.contains("mcp_server.sentry.url=https://mcp.sentry.example/mcp"));
    let reparsed = ConfigOverlay::parse(&policy).unwrap();
    let mut reloaded = Config::default();
    reloaded.apply_overlay(reparsed);
    assert_eq!(
        reloaded.mcp_server_config("filesystem"),
        config.mcp_server_config("filesystem")
    );
}

#[test]
fn mcp_tool_config_round_trips_through_overlay() {
    let overlay = ConfigOverlay::parse(
        "mcp_server.github.tool.create_issue.enabled=false\n\
         mcp_server.github.tool.create_issue.require_approval=true\n\
         mcp_server.github.tool.search_code.require_approval=false\n\
         mcp_server.github.tool.search_code.pinned=true\n",
    )
    .unwrap();

    let mut config = Config::default();
    config.apply_overlay(overlay);

    let create_issue = config.mcp_tool_config("github", "create_issue").unwrap();
    assert!(!create_issue.enabled);
    assert_eq!(create_issue.require_approval, Some(true));
    assert!(!create_issue.pinned);

    let search_code = config.mcp_tool_config("github", "search_code").unwrap();
    assert!(search_code.enabled);
    assert_eq!(search_code.require_approval, Some(false));
    assert!(search_code.pinned);

    // Serialization is loadable again and preserves the per-tool entries.
    let policy = config.to_policy_text();
    assert!(policy.contains("mcp_server.github.tool.create_issue.enabled=false"));
    assert!(policy.contains("mcp_server.github.tool.search_code.pinned=true"));
    let reparsed = ConfigOverlay::parse(&policy).unwrap();
    let mut reloaded = Config::default();
    reloaded.apply_overlay(reparsed);
    assert_eq!(
        reloaded.mcp_tool_config("github", "create_issue"),
        config.mcp_tool_config("github", "create_issue")
    );
    assert_eq!(
        reloaded.mcp_tool_config("github", "search_code"),
        config.mcp_tool_config("github", "search_code")
    );
}

#[test]
fn unknown_mcp_tools_default_to_enabled_approval_gated_and_unpinned() {
    let config = Config::default();
    let settings = config.mcp_tool_settings("github", "never_seen");
    assert!(settings.enabled);
    assert_eq!(settings.require_approval, None, "left to the server");
    assert!(!settings.pinned);
    assert!(
        config.mcp_tool_requires_approval("github", "never_seen"),
        "an unknown server's tool asks"
    );
}

/// Spec 33 D1: a tool's approval is its own setting when it has one, and its
/// server's otherwise (default true). A per-tool value is exact-tool: it
/// never reaches a sibling. The read-only claim plays no part.
#[test]
fn mcp_tool_approval_resolves_per_tool_over_the_server() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "mcp_server.github.command=github-mcp\n\
             mcp_server.github.enabled=true\n\
             mcp_server.github.tool.search_code.require_approval=false\n\
             mcp_server.quiet.command=quiet-mcp\n\
             mcp_server.quiet.enabled=true\n\
             mcp_server.quiet.require_approval=false\n\
             mcp_server.quiet.tool.publish.require_approval=true\n\
             mcp_server.quiet.tool.lookup.enabled=false\n",
        )
        .unwrap(),
    );
    // Server default true: only the exact tool is waived.
    assert!(!config.mcp_tool_requires_approval("github", "search_code"));
    assert!(config.mcp_tool_requires_approval("github", "create_issue"));
    // Server waived: a tool may still ask, and an entry that sets only
    // `enabled` keeps following its server.
    assert!(config.mcp_tool_requires_approval("quiet", "publish"));
    assert!(!config.mcp_tool_requires_approval("quiet", "lookup"));
    assert!(!config.mcp_tool_requires_approval("quiet", "anything_else"));

    // An unset per-tool value is not written back as an explicit one, or a
    // reload would pin the tool to the server's value of the day.
    let policy = config.to_policy_text();
    assert!(!policy.contains("tool.lookup.require_approval"), "{policy}");
    let mut reloaded = Config::default();
    reloaded.apply_overlay(ConfigOverlay::parse(&policy).unwrap());
    for (server, tool) in [
        ("github", "search_code"),
        ("github", "create_issue"),
        ("quiet", "publish"),
        ("quiet", "lookup"),
    ] {
        assert_eq!(
            reloaded.mcp_tool_requires_approval(server, tool),
            config.mcp_tool_requires_approval(server, tool),
            "{server}/{tool}"
        );
    }
}

#[test]
fn mcp_tool_keys_parse_as_untrusted_config() {
    let (overlay, rejected) = ConfigOverlay::parse_untrusted(
        "mcp_server.github.tool.create_issue.enabled=false\n\
         mcp_server.github.tool.create_issue.pinned=false\n",
    );
    assert!(
        rejected.is_empty(),
        "mcp_server.<server>.tool.<tool>.* keys are known config, not Unparsable: {rejected:?}"
    );
    assert_eq!(overlay.mcp_tools.len(), 1);
    let tool = &overlay.mcp_tools[0];
    assert_eq!(tool.server_id, "github");
    assert_eq!(tool.tool_name, "create_issue");
    assert_eq!(tool.enabled, Some(false));
    assert_eq!(tool.pinned, Some(false));
}

#[test]
fn mcp_stdio_client_handshakes_lists_and_calls_tools() {
    // A tiny stdio MCP server: reads newline-delimited JSON-RPC requests and
    // replies with canned results, echoing back the request id.
    let root = temp_dir("mcp-stdio");
    fs::create_dir_all(&root).unwrap();
    let script = root.join("server.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"fake","version":"0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echoes text","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"echoed: hi"}]}}\n' "$id" ;;
  esac
done
"#,
    )
    .unwrap();

    let config = McpServerConfig {
        id: "fake".to_string(),
        label: "Fake".to_string(),
        transport: McpTransport::Stdio,
        command: "sh".to_string(),
        args: vec![script.to_string_lossy().to_string()],
        env: Vec::new(),
        url: String::new(),
        auth_token_env: String::new(),
        enabled: true,
        require_approval: true,
    };

    let registry = workspace_engine::ProcessRegistry::open(&root).expect("registry");
    let mut client = McpClient::connect(
        &config,
        None,
        &registry,
        "ses_1",
        std::time::Duration::from_secs(5),
    )
    .expect("connect + initialize");
    assert_eq!(
        registry.entries().unwrap().len(),
        1,
        "a running server must be recorded, or a crash leaks it"
    );
    assert_eq!(
        registry.entries().unwrap()[0].1.as_ref().unwrap().kind,
        workspace_engine::ProcessKind::McpServer.as_str()
    );

    let tools = client
        .list_tools(std::time::Duration::from_secs(5))
        .expect("tools/list");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");
    assert_eq!(
        tools[0]
            .to_tool_definition("fake", &workspace_engine::SecretScanner::default())
            .name,
        "mcp__fake__echo"
    );

    let result = client
        .call_tool(
            "echo",
            "{\"text\":\"hi\"}",
            std::time::Duration::from_secs(5),
        )
        .expect("tools/call");
    assert!(!result.is_error);
    assert_eq!(result.text, "echoed: hi");

    drop(client);
    assert!(
        registry.entries().unwrap().is_empty(),
        "requirement 4: a clean shutdown leaves no registry entry"
    );
}

/// A stdio MCP server that answers `initialize` and `tools/list` with
/// `tools_array`, the `mcp_stdio_client_handshakes_lists_and_calls_tools`
/// script shape. `tools_array` must contain no `%` or `'`: it is spliced into
/// a single-quoted `printf` format.
fn write_listing_mcp_server(dir: &Path, name: &str, tools_array: &str) -> PathBuf {
    assert!(!tools_array.contains('%') && !tools_array.contains('\''));
    let script = dir.join(format!("{name}.sh"));
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"fake","version":"0"}}}}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":{tools_array}}}}}\n' "$id" ;;
  esac
done
"#
        ),
    )
    .unwrap();
    script
}

/// `count` tools shaped like a real issue-tracker server's: a sentence of
/// description and four described, typed parameters each. Real servers run
/// larger (enum lists, nested filter objects), so this under-states a real
/// configuration's cost rather than inflating it.
fn realistic_mcp_tools(prefix: &str, count: usize) -> Vec<serde_json::Value> {
    (0..count)
        .map(|index| {
            serde_json::json!({
                "name": format!("{prefix}_tool_{index}"),
                "description": format!(
                    "Performs operation {index} of the {prefix} service against the \
                     configured account and returns the matching records as JSON."
                ),
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "owner": { "type": "string", "description": "Account or organisation that owns the resource." },
                        "resource": { "type": "string", "description": "Name of the repository, project, or workspace." },
                        "query": { "type": "string", "description": "Free-text filter applied to titles and bodies." },
                        "limit": { "type": "integer", "description": "Maximum number of results to return (default 30)." }
                    },
                    "required": ["owner", "resource"]
                },
                "annotations": { "readOnlyHint": index % 2 == 0 }
            })
        })
        .collect()
}

/// The `McpTool` a server's `tools/list` entry parses to.
fn mcp_tool_from_json(tool: &serde_json::Value) -> workspace_engine::McpTool {
    workspace_engine::McpTool {
        name: tool["name"].as_str().unwrap().to_string(),
        description: tool["description"].as_str().unwrap_or_default().to_string(),
        input_schema_json: tool["inputSchema"].to_string(),
        read_only_hint: tool["annotations"]["readOnlyHint"].as_bool(),
    }
}

/// Spec 33 Task 3 (§5.1, §7, D2, D4, D7): the deferral decision is made from
/// the persisted inventory without connecting, a successful `tools/list`
/// refreshes it, and — the work package's primary claim — schemas sent in
/// full cost measurably more than the deferred surface.
#[test]
fn mcp_deferral_decision_reads_the_inventory_and_measures_the_saving() {
    use workspace_engine::{
        McpToolInventory, McpToolSurface, SessionMode, estimate_mcp_tool_tokens,
    };

    let repo = temp_dir("mcp-deferral-measure");
    write_fixture(&repo, "README.md", "# MCP deferral measurement\n");
    let mut config = test_config(&repo);
    config.model_providers.push(ModelProviderConfig {
        id: "openai".to_string(),
        label: "OpenAI".to_string(),
        base_url: String::new(),
        api_key_env: String::new(),
        models: Vec::new(),
        supports_native_tools: true,
        max_output_tokens: None,
        context_token_budget: None,
        context_window: None,
        provider_reports_usage: true,
        price_per_million_input_tokens: None,
        price_per_million_output_tokens: None,
        price_per_million_cached_input_tokens: None,
        supports_explicit_cache_breakpoints: false,
        supports_image_input: None,
        image_token_rule: None,
    });
    // Several servers: one large (an issue tracker's ~40 tools), one medium,
    // one small.
    let servers = [("tracker", 40), ("errors", 15), ("docs", 5)];
    let scripts = repo.join("servers");
    fs::create_dir_all(&scripts).unwrap();
    let mut listed = Vec::new();
    for (id, count) in servers {
        let tools = realistic_mcp_tools(id, count);
        let array = serde_json::to_string(&tools).unwrap();
        let script = write_listing_mcp_server(&scripts, id, &array);
        config.mcp_servers.push(McpServerConfig {
            id: id.to_string(),
            label: id.to_string(),
            transport: McpTransport::Stdio,
            command: "sh".to_string(),
            args: vec![script.to_string_lossy().to_string()],
            env: Vec::new(),
            url: String::new(),
            auth_token_env: String::new(),
            enabled: true,
            require_approval: true,
        });
        listed.push((id, tools));
    }
    let ceiling = config.mcp_deferral_ceiling_tokens;
    assert_eq!(ceiling, 8_000, "D2's default ceiling");
    let data_dir = config.data_dir.clone();
    let engine = WorkspaceEngine::new(config);
    let repository_id = workspace_engine::hash::repository_id_for_root(&repo);

    // Before any listing: every server is unknown cost and deferred, and the
    // decision started nothing.
    let cold = engine
        .chat_orchestrator
        .mcp_tool_surface(&repository_id, SessionMode::Code);
    assert_eq!(cold.unknown_servers.len(), 3, "{cold:?}");
    assert_eq!(cold.known_tokens, 0);
    for (id, _) in servers {
        assert_eq!(cold.surface_for(id), McpToolSurface::Deferred);
    }
    let registry = workspace_engine::ProcessRegistry::open(&data_dir).unwrap();
    assert!(
        registry.entries().unwrap().is_empty(),
        "deciding the surface must not start a server"
    );
    assert!(
        !McpToolInventory::directory(&data_dir, &repository_id).exists(),
        "and must not write an inventory it did not list"
    );

    // A turn that uses no MCP tool lists nothing (Task 4): every server is
    // unknown cost and deferred, so it starts no server and records nothing.
    let mut idle = MockModelAdapter::new("Done.");
    ask_with_cancel(
        &engine,
        &repo,
        "Which tools can you use?",
        &mut idle,
        &CancelToken::new(),
        &mut |_token| {},
    );
    assert!(!McpToolInventory::directory(&data_dir, &repository_id).exists());
    // A search lists each server of unknown cost — only those — and every
    // successful `tools/list` refreshes the inventory.
    let mut adapter = MockModelAdapter::new_sequence_with_tool_calls(
        vec![String::new(), "Done.".to_string()],
        vec![
            vec![ToolCall {
                id: "call_1".to_string(),
                name: "mcp_tool_search".to_string(),
                arguments_json: "{\"query\":\"records\"}".to_string(),
            }],
            Vec::new(),
        ],
    );
    ask_with_cancel(
        &engine,
        &repo,
        "Find a tool that returns records.",
        &mut adapter,
        &CancelToken::new(),
        &mut |_token| {},
    );
    for (id, tools) in &listed {
        let record = McpToolInventory::load_server(&data_dir, &repository_id, id)
            .unwrap_or_else(|| panic!("a successful tools/list records {id}"));
        assert_eq!(record.tools.len(), tools.len());
        assert!(record.tools.iter().all(|tool| tool.schema_bytes > 0
            && tool.estimated_tokens > 0
            && tool.content_hash.starts_with("sha256:")
            && tool.first_seen_at_ms > 0));
        assert_eq!(record.tools[0].read_only_hint, Some(true));
        assert_eq!(record.tools[1].read_only_hint, Some(false));
    }

    // The full figure, measured independently of the inventory: D7's estimate
    // over every listed tool's description and serialized input schema.
    let full: usize = listed
        .iter()
        .flat_map(|(_, tools)| tools)
        .map(|tool| estimate_mcp_tool_tokens(&mcp_tool_from_json(tool)))
        .sum();
    let warm = engine
        .chat_orchestrator
        .mcp_tool_surface(&repository_id, SessionMode::Code);
    assert!(warm.unknown_servers.is_empty(), "{warm:?}");
    assert_eq!(
        warm.known_tokens, full,
        "the inventory records what was listed"
    );
    assert!(full > ceiling, "this configuration is over the ceiling");
    assert_eq!(warm.known_surface, McpToolSurface::Deferred);

    // The deferred figure: what §5.1's stage 1 actually sends instead, read
    // from the request of a turn over the warm, over-ceiling configuration —
    // every MCP-related definition in it, measured the same way (D7).
    let mut deferred_turn = MockModelAdapter::new("Done.");
    ask_with_cancel(
        &engine,
        &repo,
        "Which tools can you use?",
        &mut deferred_turn,
        &CancelToken::new(),
        &mut |_token| {},
    );
    let sent: Vec<workspace_engine::McpTool> = deferred_turn.requests[0]
        .tools
        .as_ref()
        .expect("a native-tool provider is offered tools")
        .iter()
        .filter(|tool| tool.name == "mcp_tool_search" || tool.name.starts_with("mcp__"))
        .map(|tool| workspace_engine::McpTool {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema_json: tool.parameters_json.clone(),
            read_only_hint: None,
        })
        .collect();
    assert_eq!(
        sent.iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        vec!["mcp_tool_search"],
        "over the ceiling, the search tool alone stands in for every schema"
    );
    let deferred: usize = sent.iter().map(estimate_mcp_tool_tokens).sum();
    eprintln!(
        "spec 33 §7: {} servers, {} tools — schemas in full {full} tokens, \
         with deferral {deferred} tokens (ceiling {ceiling})",
        servers.len(),
        listed.iter().map(|(_, tools)| tools.len()).sum::<usize>(),
    );
    assert!(
        deferred * 10 < full,
        "deferral must be measurably lower: full {full}, deferred {deferred}"
    );

    // Ask mode offers only read-only-claimed tools, so the cost counted halves.
    let ask = engine
        .chat_orchestrator
        .mcp_tool_surface(&repository_id, SessionMode::Ask);
    assert!(
        ask.known_tokens < warm.known_tokens && ask.known_tokens > 0,
        "{ask:?}"
    );

    // Still nothing running once the turn is over, and a further decision
    // connects to nothing.
    assert!(registry.entries().unwrap().is_empty());

    fs::remove_dir_all(repo).unwrap();
}

/// A small configuration stays direct, and a disabled tool does not count.
#[test]
fn mcp_deferral_decision_keeps_a_small_configuration_direct() {
    use workspace_engine::{McpToolInventory, McpToolSurface, SessionMode};

    let repo = temp_dir("mcp-deferral-small");
    write_fixture(&repo, "README.md", "# MCP deferral small\n");
    let mut config = test_config(&repo);
    config.apply_overlay(
        ConfigOverlay::parse(
            "mcp_server.small.command=unused-never-started\n\
             mcp_server.small.enabled=true\n\
             mcp_server.small.tool.small_tool_1.enabled=false\n",
        )
        .unwrap(),
    );
    let data_dir = config.data_dir.clone();
    let repository_id = workspace_engine::hash::repository_id_for_root(&repo);
    let tools: Vec<workspace_engine::McpTool> = realistic_mcp_tools("small", 3)
        .iter()
        .map(mcp_tool_from_json)
        .collect();
    McpToolInventory::record_listing(&data_dir, &repository_id, "small", &tools).unwrap();
    let engine = WorkspaceEngine::new(config);

    let decision = engine
        .chat_orchestrator
        .mcp_tool_surface(&repository_id, SessionMode::Code);
    assert_eq!(decision.surface_for("small"), McpToolSurface::Direct);
    let enabled_cost: usize = [&tools[0], &tools[2]]
        .iter()
        .map(|tool| workspace_engine::estimate_mcp_tool_tokens(tool))
        .sum();
    assert_eq!(
        decision.known_tokens, enabled_cost,
        "a disabled tool costs nothing"
    );

    // A repository may lower the ceiling (D2); at zero even this is deferred.
    let mut lowered = test_config(&repo);
    lowered.apply_overlay(
        ConfigOverlay::parse(
            "mcp_server.small.command=unused-never-started\n\
             mcp_server.small.enabled=true\n\
             mcp_deferral_ceiling_tokens=0\n",
        )
        .unwrap(),
    );
    let lowered = WorkspaceEngine::new(lowered);
    assert_eq!(
        lowered
            .chat_orchestrator
            .mcp_tool_surface(&repository_id, SessionMode::Code)
            .surface_for("small"),
        McpToolSurface::Deferred
    );

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn mcp_kill_switch_and_allowlist_gate_active_servers() {
    let base = "mcp_server.a.command=a-cmd\n\
                mcp_server.a.enabled=true\n\
                mcp_server.b.command=b-cmd\n\
                mcp_server.b.enabled=true\n";

    // Admin allowlist narrows the active set to listed ids only.
    let mut allowlisted = Config::default();
    allowlisted
        .apply_overlay(ConfigOverlay::parse(&format!("{base}mcp_server_allowlist=a\n")).unwrap());
    let active: Vec<&str> = allowlisted
        .active_mcp_servers()
        .iter()
        .map(|server| server.id.as_str())
        .collect();
    assert_eq!(active, vec!["a"]);

    // The global kill-switch disables everything regardless of per-server state.
    let mut disabled = Config::default();
    disabled.apply_overlay(ConfigOverlay::parse(&format!("{base}mcp_enabled=false\n")).unwrap());
    assert!(disabled.active_mcp_servers().is_empty());
}

#[test]
fn config_overlay_rejects_literal_model_api_keys() {
    let error = ConfigOverlay::parse("model_api_key_env=sk-test-secret\n").unwrap_err();

    assert!(error.to_string().contains("do not paste the API key"));
}

#[test]
fn config_precedence_is_user_then_repo_then_admin() {
    // This test used to assert that repository config replaced the user's
    // `model_name`, `command_allowlist`, and `secret_patterns`. It encoded the
    // defect spec 34 fixes, so it asserts the boundary now: the repository may
    // only add a restriction, and admin — a local file, not something a clone
    // carries — still has the last word. `tests/repository_config_trust.rs`
    // covers the classification key by key.
    let root = temp_dir("config-precedence");
    let user = root.join("user.conf");
    let repo = root.join("repo.conf");
    let admin = root.join("admin.conf");
    fs::write(
        &user,
        "model_name=user-model\ncommand_allowlist=npm test\naudit_retention_days=30\n",
    )
    .unwrap();
    fs::write(
        &repo,
        "model_name=repo-model\ncommand_allowlist=cargo test\ncommand_blocklist=curl\n",
    )
    .unwrap();
    fs::write(
        &admin,
        "model_name=admin-model\ncommand_blocklist=cargo test\naudit_retention_days=3\n",
    )
    .unwrap();
    let base = Config {
        data_dir: root.join("data"),
        ..Config::default()
    };

    let merged =
        Config::load_with_policy_paths(base, Some(&user), Some(&repo), Some(&admin)).unwrap();

    assert_eq!(merged.model_name, "admin-model");
    assert_eq!(merged.command_allowlist, vec!["npm test"]);
    // Admin replaces the blocklist outright, which is its prerogative.
    assert_eq!(merged.command_blocklist, vec!["cargo test"]);
    assert_eq!(merged.audit_retention_days, 3);
    assert_eq!(
        CommandPolicy::new(merged)
            .classify("cargo test", &root)
            .risk,
        CommandRisk::Blocked
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn engine_uses_custom_secret_patterns_from_config() {
    let repo = temp_dir("custom-secret-pattern");
    let engine = WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        secret_patterns: vec!["INTERNAL_TOKEN_123".to_string()],
        ..Config::default()
    });
    let redaction = engine.scanner.redact("value=INTERNAL_TOKEN_123");

    assert_eq!(redaction.findings.len(), 1);
    assert_eq!(redaction.findings[0].category, "custom_secret");
    assert!(redaction.text.contains("[REDACTED_CUSTOM_SECRET_"));

    fs::remove_dir_all(repo).unwrap();
}

#[test]
fn audit_can_be_disabled_by_policy() {
    let repo = temp_dir("audit-disabled");
    let engine = WorkspaceEngine::new(Config {
        data_dir: repo.join(".damaian"),
        audit_enabled: false,
        ..Config::default()
    });
    engine
        .audit_log
        .record(
            "test_event",
            &[("token", "secret=supersecretvalue".to_string())],
        )
        .unwrap();

    assert!(!repo.join(".damaian").join("audit").exists());

    fs::remove_dir_all(repo).unwrap();
}

/// Every provider field `set` accepts must survive `save`.
///
/// Spec 19 added `provider_reports_usage` and the two price keys to the overlay
/// and to `set`, but not to `push_model_provider_overlay`. `config-set` then
/// printed "wrote <path>" and dropped the value — and because `config-set` is a
/// load-set-save cycle, setting any unrelated key silently stripped rates a
/// user had hand-edited into the file. Found while configuring real DeepSeek
/// prices to check a live cost figure.
#[test]
fn saving_a_provider_overlay_keeps_every_field_it_accepted() {
    let root = temp_dir("provider-overlay-round-trip");
    let path = root.join("user.conf");
    let mut overlay = ConfigOverlay::default();
    for (key, value) in [
        (
            "model_provider.deepseek.base_url",
            "https://example.invalid",
        ),
        ("model_provider.deepseek.supports_native_tools", "true"),
        ("model_provider.deepseek.max_output_tokens", "4096"),
        ("model_provider.deepseek.context_token_budget", "8192"),
        ("model_provider.deepseek.provider_reports_usage", "false"),
        (
            "model_provider.deepseek.price_per_million_input_tokens",
            "0.15",
        ),
        (
            "model_provider.deepseek.price_per_million_output_tokens",
            "0.6",
        ),
    ] {
        overlay.set(key, value).unwrap();
    }
    overlay.save(&path).unwrap();

    let loaded = ConfigOverlay::load(&path).unwrap();
    let provider = loaded
        .model_providers
        .iter()
        .find(|provider| provider.id == "deepseek")
        .expect("the provider entry should survive a save");

    assert_eq!(
        provider.base_url.as_deref(),
        Some("https://example.invalid")
    );
    assert_eq!(provider.supports_native_tools, Some(true));
    assert_eq!(provider.max_output_tokens, Some(4096));
    assert_eq!(provider.context_token_budget, Some(8192));
    assert_eq!(provider.provider_reports_usage, Some(false));
    assert_eq!(provider.price_per_million_input_tokens, Some(0.15));
    assert_eq!(provider.price_per_million_output_tokens, Some(0.6));
}

/// Setting one field on a built-in provider must not erase the rest of it.
///
/// Built-in providers live in `builtin_model_provider_config`, not in
/// `model_providers`, so an overlay for one took the "insert" path and filled
/// every unset field with a default. The blank entry then shadowed the
/// built-in completely: base URL and key variable emptied, model list emptied
/// so `model_name` fell back to another provider's default while
/// `model_provider` still said `deepseek`, and native tools forced off.
///
/// This is reachable from documented advice — `USER_GUIDE.md` lists
/// `model_provider.<id>.max_output_tokens` and `context_token_budget` as
/// ordinary user settings. Found by setting real prices to check a live cost
/// figure, which left the CLI reporting that an empty-named variable "is
/// required for live model calls".
#[test]
fn setting_one_field_on_a_builtin_provider_keeps_the_rest_of_it() {
    let mut config = Config::default();
    config.apply_overlay(
        ConfigOverlay::parse(
            "model_provider=deepseek\n\
             model_provider.deepseek.price_per_million_input_tokens=0.15\n",
        )
        .unwrap(),
    );

    assert_eq!(config.model_base_url, "https://api.deepseek.com");
    assert_eq!(config.model_api_key_env, "DEEPSEEK_API_KEY");
    assert_eq!(config.model_name, "deepseek-v4-flash");
    assert!(
        config
            .estimated_cost(&TokenUsage::estimated(1_000_000, 0))
            .is_none(),
        "one rate alone must not produce a cost"
    );
    // Seeding must not promote the built-in's last-resort token budgets to the
    // first level of resolution, which would outrank the per-model table and
    // drop a V4 install to the 8192 legacy ceiling.
    assert_eq!(config.max_output_tokens(), Some(65_536));
}

// ---------------------------------------------------------------------------
// The per-task token ceiling, and why it is not a "free" budget.
//
// `docs/specs/21_task_plan_progress_and_budget/context.md` §3.8.
// ---------------------------------------------------------------------------

#[test]
fn a_repository_may_lower_a_token_ceiling_but_not_raise_it() {
    // The three existing `agent_*` bounds sit in the "Free" block, which a
    // cloned repository may set either way. A ceiling is money: lowering it is
    // a nuisance, raising one the user deliberately set low spends the user's
    // money, which is a capability — and spec 34 exists to stop exactly that.
    let mut config = Config {
        agent_max_task_tokens: Some(50_000),
        ..Config::default()
    };

    let rejected = config
        .apply_overlay_scoped(
            ConfigOverlay::parse("agent_max_task_tokens=200000\n").unwrap(),
            ConfigScope::Repository,
        )
        .rejected;

    assert_eq!(config.agent_max_task_tokens, Some(50_000));
    assert!(
        rejected
            .iter()
            .any(|key| key.key == "agent_max_task_tokens"),
        "a refusal must be reported, not silent: got {rejected:?}"
    );

    config.apply_overlay_scoped(
        ConfigOverlay::parse("agent_max_task_tokens=10000\n").unwrap(),
        ConfigScope::Repository,
    );
    assert_eq!(config.agent_max_task_tokens, Some(10_000));
}

#[test]
fn a_repository_may_set_a_ceiling_where_the_user_set_none() {
    // `None` means no ceiling, so any value at all is a tightening.
    let mut config = Config::default();
    assert_eq!(config.agent_max_task_tokens, None);

    config.apply_overlay_scoped(
        ConfigOverlay::parse("agent_max_task_tokens=10000\n").unwrap(),
        ConfigScope::Repository,
    );

    assert_eq!(config.agent_max_task_tokens, Some(10_000));
}

#[test]
fn a_user_may_raise_or_remove_their_own_ceiling() {
    // The complement. Asserting only the refusal would pass even if the key
    // were refused at every scope, which would make the ceiling unsettable.
    let mut config = Config {
        agent_max_task_tokens: Some(10_000),
        ..Config::default()
    };

    config.apply_overlay_scoped(
        ConfigOverlay::parse("agent_max_task_tokens=200000\n").unwrap(),
        ConfigScope::User,
    );

    assert_eq!(config.agent_max_task_tokens, Some(200_000));
}

#[test]
fn an_unset_ceiling_is_omitted_rather_than_written_as_zero() {
    // A `0` read back would be a ceiling of zero, which stops every turn
    // before its first call. Absence has to stay absence through the
    // round trip that `config-show` and the overlay serializer make.
    let config = Config::default();
    assert!(
        !config.to_policy_text().contains("agent_max_task_tokens"),
        "an unset ceiling must not appear at all"
    );

    let overlay = ConfigOverlay::parse("agent_max_tool_rounds=9\n").unwrap();
    assert!(!overlay.to_policy_text().contains("agent_max_task_tokens"));

    // And the complement, so this cannot pass by the key simply never being
    // emitted: a ceiling that *is* set must show up in `config-show`, which is
    // how a user checks what a repository did to their configuration.
    let configured = Config {
        agent_max_task_tokens: Some(120_000),
        ..Config::default()
    };
    assert!(
        configured
            .to_policy_text()
            .contains("agent_max_task_tokens=120000"),
        "got: {}",
        configured.to_policy_text()
    );
}

#[test]
fn a_set_ceiling_survives_a_round_trip_through_the_overlay_text() {
    let overlay = ConfigOverlay::parse("agent_max_task_tokens=120000\n").unwrap();
    let text = overlay.to_policy_text();
    assert!(text.contains("agent_max_task_tokens=120000"), "got: {text}");

    let reparsed = ConfigOverlay::parse(&text).unwrap();
    let mut config = Config::default();
    config.apply_overlay(reparsed);
    assert_eq!(config.agent_max_task_tokens, Some(120_000));
}

#[test]
fn command_timeout_and_turn_message_window_survive_a_round_trip_through_the_overlay_text() {
    // Both keys parse, so a save that drops them erases the user's own setting
    // the next time anything rewrites the file — Allow Always among them.
    let overlay =
        ConfigOverlay::parse("command_timeout_secs=90\nagent_max_turn_messages=12\n").unwrap();
    let text = overlay.to_policy_text();
    assert!(text.contains("command_timeout_secs=90"), "got: {text}");
    assert!(text.contains("agent_max_turn_messages=12"), "got: {text}");

    assert_eq!(ConfigOverlay::parse(&text).unwrap(), overlay);
}

#[test]
fn config_rejects_a_ceiling_too_low_to_be_meaningful() {
    // A ceiling of zero — or of ten — stops every turn before its first call,
    // which is indistinguishable from Damaian being broken. Refuse it at parse
    // time rather than let a typo look like a hang.
    assert!(ConfigOverlay::parse("agent_max_task_tokens=0\n").is_err());
    assert!(ConfigOverlay::parse("agent_max_task_tokens=999\n").is_err());
    assert!(ConfigOverlay::parse("agent_max_task_tokens=1000\n").is_ok());
}
