//! The files that always ask (spec 128 requirement 7).

use super::*;
use std::os::unix::fs::symlink;

fn project(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(create_id(&format!("damaian-sensitive-{name}")));
    std::fs::create_dir_all(&root).expect("a project folder");
    root
}

#[test]
fn files_that_run_or_steer_by_themselves_are_sensitive() {
    use SensitiveKind::*;
    let root = project("table");
    for (path, kind) in [
        (".git/hooks/pre-commit", GitHook),
        (".git/config", GitHook),
        ("vendor/tool/.git", GitHook),
        (".husky/pre-push", GitHook),
        (".githooks/commit-msg", GitHook),
        ("lefthook.yml", GitHook),
        (".pre-commit-config.yaml", GitHook),
        (".github/workflows/ci.yml", CiWorkflow),
        (".github/actions/setup/action.yml", CiWorkflow),
        (".gitlab-ci.yml", CiWorkflow),
        (".circleci/config.yml", CiWorkflow),
        ("bitbucket-pipelines.yml", CiWorkflow),
        ("azure-pipelines.yml", CiWorkflow),
        ("azure-pipelines-release.yaml", CiWorkflow),
        ("Jenkinsfile", CiWorkflow),
        ("deploy/Jenkinsfile.release", CiWorkflow),
        ("AGENTS.md", AgentInstructions),
        ("shop/AGENTS.md", AgentInstructions),
        ("CLAUDE.md", AgentInstructions),
        (".cursor/rules/style.mdc", AgentInstructions),
        (".cursorrules", AgentInstructions),
        (".github/copilot-instructions.md", AgentInstructions),
        (".damaian/config.conf", DamaianFiles),
        (".vscode/tasks.json", EditorFiles),
        (".idea/workspace.xml", EditorFiles),
        ("shop.code-workspace", EditorFiles),
        (".envrc", EditorFiles),
        // The same files, as this Mac's file system reads the names.
        (".GitHub/Workflows/x.yml", CiWorkflow),
        (".GIT/hooks/pre-commit", GitHook),
        ("agents.MD", AgentInstructions),
        (".hu\u{17f}ky/pre-push", GitHook),
        (".g\u{200b}it/hooks/pre-commit", GitHook),
        ("./.vscode/tasks.json", EditorFiles),
    ] {
        assert_eq!(sensitive_file(&root, path).unwrap(), Some(kind), "{path}");
    }
}

#[test]
fn ordinary_files_are_not_sensitive() {
    let root = project("ordinary");
    for path in [
        "src/main.rs",
        "README.md",
        ".gitignore",
        ".github/dependabot.yml",
        "docs/agents.md.txt",
        "docs/my-agents.md",
        "src/git/hooks.rs",
        "workflows/ci.yml",
        "src/idea.rs",
        "package.json",
        "docs/jenkins.md",
        "src/über.rs",
    ] {
        assert_eq!(sensitive_file(&root, path).unwrap(), None, "{path}");
    }
}

#[test]
fn a_link_does_not_hide_a_sensitive_file() {
    let root = project("link");
    std::fs::create_dir_all(root.join(".github/workflows")).unwrap();
    std::fs::write(root.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
    symlink(".github/workflows", root.join("flows")).unwrap();
    symlink(".github", root.join("hub")).unwrap();
    symlink(".github/workflows/ci.yml", root.join("ci.txt")).unwrap();

    for path in ["flows/new.yml", "hub/workflows/new.yml", "ci.txt"] {
        assert_eq!(
            sensitive_file(&root, path).unwrap(),
            Some(SensitiveKind::CiWorkflow),
            "{path}"
        );
    }
}

#[test]
fn a_path_nobody_can_resolve_is_an_error() {
    let root = project("unclear");
    symlink("nowhere", root.join("dangling")).unwrap();
    symlink(std::env::temp_dir(), root.join("outside")).unwrap();
    for path in ["../other/a.txt", "/etc/hosts", "dangling", "outside/a.txt"] {
        assert!(sensitive_file(&root, path).is_err(), "{path}");
    }
}
