//! End-to-end tests for `forge inbox`, with an isolated home directory and
//! repositories built through the real CLI.
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const BRAINSTORM: &str =
    "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n";
const RESEARCH: &str = "# Research\n\n## Chosen direction\n\nA as selected by the owner.\n\n## Code map\n\n- `base` — entry point.\n";
const PLAN: &str = r#"# Plan — demo

## Summary

Change one file.

## Tasks

### T1: Change the base

- **Status**: pending
- **Category**: implementation
- **Depends on**: none
- **Files**: `base`

Adjust the base.

Tests included: compare the output before and after.

## Execution batches

| Batch | Tasks | Strategy | Notes |
| ----- | ----- | -------- | ----- |
| B1 | T1 | sequential | only |
"#;

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // Reading status must not refresh the index the tests watch.
        .env("GIT_OPTIONAL_LOCKS", "0")
        // Every call runs at a checkout root: never search above it.
        .env("GIT_CEILING_DIRECTORIES", path.parent().unwrap_or(path))
        .env("GIT_AUTHOR_NAME", "Forge Test")
        .env("GIT_COMMITTER_NAME", "Forge Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn commit(path: &Path, message: &str) {
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", message]);
}

/// One isolated machine: a home directory, repositories and a directory
/// outside any Git checkout.
struct Env {
    root: PathBuf,
    _tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in ["home", "xdg", "outside"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        Self { root, _tmp: tmp }
    }

    fn outside(&self) -> PathBuf {
        self.root.join("outside")
    }

    fn namespaces(&self) -> PathBuf {
        self.root.join("home/.forge/worktrees")
    }

    fn forge(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(cwd)
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("xdg"))
            // Never discover a repository that encloses the test directory.
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Forge Test")
            .env("GIT_COMMITTER_NAME", "Forge Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .args(args)
            .output()
            .unwrap()
    }

    fn call(&self, cwd: &Path, args: &[&str], success: bool) -> Value {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.forge(cwd, &all);
        assert_eq!(
            out.status.success(),
            success,
            "forge {args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Value {
        self.call(cwd, args, true)
    }

    /// A repository on `main` with one committed file.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        fs::write(path.join("base"), "base\n").unwrap();
        commit(&path, "base");
        path
    }

    /// Record a Markdown artifact through the CLI and commit it.
    fn artifact(&self, cwd: &Path, phase: &str, id: &str, raw: &str) -> Value {
        let input = self.root.join(format!("{phase}.md"));
        fs::write(&input, raw).unwrap();
        let result = self.run(
            cwd,
            &[phase, id, "--file", input.to_str().unwrap(), "--apply"],
        );
        let dispatcher = PathBuf::from(result["dispatcher"].as_str().unwrap());
        commit(&dispatcher, phase);
        result
    }

    /// Start a Markdown session from the primary checkout; returns its dispatcher.
    fn brainstorm(&self, repo: &Path, id: &str) -> PathBuf {
        let result = self.artifact(repo, "brainstorm", id, BRAINSTORM);
        PathBuf::from(result["dispatcher"].as_str().unwrap())
    }

    fn inbox_at(&self, cwd: &Path, args: &[&str]) -> Value {
        let mut all = vec!["inbox"];
        all.extend_from_slice(args);
        let value = self.run(cwd, &all);
        assert_eq!(value["scope"], "local_committed_refs", "{value}");
        value
    }

    fn inbox(&self, args: &[&str]) -> Value {
        self.inbox_at(&self.outside(), args)
    }

    fn text(&self, args: &[&str]) -> String {
        let mut all = vec!["inbox"];
        all.extend_from_slice(args);
        let out = self.forge(&self.outside(), &all);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Everything `inbox` must leave alone: every path under the test root
    /// (namespace tree, home, repositories and their Git directories) with its
    /// type, size and modification time, and for every repository its refs,
    /// worktree registrations and the status of each checkout.
    fn snapshot(&self, repos: &[&Path]) -> String {
        let mut out = String::new();
        walk(&self.root, &self.root, &mut out);
        for repo in repos {
            out.push_str(&git(repo, &["for-each-ref"]));
            let trees = git(repo, &["worktree", "list", "--porcelain"]);
            for tree in trees.lines().filter_map(|l| l.strip_prefix("worktree ")) {
                out.push_str(&git(Path::new(tree), &["status", "--porcelain"]));
            }
            out.push_str(&trees);
        }
        out
    }

    /// Text output must not reveal where the test directories live.
    fn assert_no_paths(&self, text: &str) {
        let name = self.root.file_name().unwrap().to_str().unwrap();
        assert!(!text.contains(self.root.to_str().unwrap()), "{text}");
        assert!(!text.contains(name), "{text}");
    }
}

fn walk(root: &Path, dir: &Path, out: &mut String) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let meta = fs::symlink_metadata(&path).unwrap();
        let relative = path.strip_prefix(root).unwrap().display();
        let (kind, modified) = (meta.file_type(), meta.modified().unwrap());
        out.push_str(&format!(
            "{relative} {kind:?} {} {modified:?}\n",
            meta.len()
        ));
        if kind.is_dir() {
            walk(root, &path, out);
        }
    }
}

fn kinds(value: &Value) -> Vec<&str> {
    value["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect()
}

fn repositories(value: &Value) -> Vec<(&str, &str, &str)> {
    value["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["label"].as_str().unwrap(),
                r["source"].as_str().unwrap(),
                r["state"].as_str().unwrap(),
            )
        })
        .collect()
}

#[test]
fn markdown_session_items_follow_the_workflow() {
    let env = Env::new();
    let repo = env.repo("app");
    let dispatcher = env.brainstorm(&repo, "demo");
    assert!(dispatcher.starts_with(env.namespaces()));

    let brainstorm = env.inbox(&[]);
    assert_eq!(kinds(&brainstorm), ["choose_direction"]);
    let item = &brainstorm["items"][0];
    let repo_id = brainstorm["repositories"][0]["repo_id"].as_str().unwrap();
    assert_eq!(item["repository"], repo_id);
    assert_eq!(item["session"], "demo");
    assert_eq!(item["checkout"], repo.to_str().unwrap());
    assert_eq!(
        item["args"],
        serde_json::json!(["artifact", "show", "demo", "brainstorm"])
    );
    assert_eq!(repositories(&brainstorm), [(repo_id, "namespace", "ok")]);
    assert_eq!(brainstorm["repositories"][0]["sessions"], 1);

    // Research and an unvalidated plan wait on the agent, not on a person.
    env.artifact(&dispatcher, "research", "demo", RESEARCH);
    env.artifact(&dispatcher, "plan", "demo", PLAN);
    assert_eq!(env.inbox(&[])["total"], 0);

    let check = env.run(&dispatcher, &["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok", "{check}");
    commit(&dispatcher, "validate");
    let validated = env.inbox(&[]);
    assert_eq!(kinds(&validated), ["approve"]);
    assert_eq!(
        validated["items"][0]["args"],
        serde_json::json!(["validate", "demo"])
    );

    // A plan edited after validation needs a new validation.
    let plan = dispatcher.join(".forge/sessions/demo/plan.md");
    fs::write(&plan, PLAN.replace("`base`", "`missing/file`")).unwrap();
    commit(&dispatcher, "edit plan");
    assert_eq!(kinds(&env.inbox(&[])), ["revalidate"]);

    // A path in a missing directory validates with warnings.
    let preview = env.run(&dispatcher, &["validate", "demo"]);
    assert_eq!(preview["verdict"], "warnings", "{preview}");
    let previous = preview["validation_digest"].as_str().unwrap();
    env.run(
        &dispatcher,
        &["validate", "demo", "--apply", "--replace", previous],
    );
    commit(&dispatcher, "revalidate");
    let before = env.snapshot(&[&repo]);
    let warned = env.inbox(&[]);
    assert_eq!(kinds(&warned), ["acknowledge_warnings"]);
    assert_eq!(warned["kinds"]["acknowledge_warnings"], 1);

    let text = env.text(&[]);
    assert!(
        text.starts_with(&format!("acknowledge_warnings · {repo_id}/demo · ")),
        "{text}"
    );
    assert!(text.contains("\n  forge validate demo\n"), "{text}");
    assert!(text.contains("1 waiting · 1 repository"), "{text}");
    env.assert_no_paths(&text);
    assert_eq!(env.snapshot(&[&repo]), before);
}

#[test]
fn uncommitted_dispatcher_changes_need_resolution() {
    let env = Env::new();
    let repo = env.repo("app");
    let dispatcher = env.brainstorm(&repo, "demo");
    fs::write(dispatcher.join("notes.txt"), "draft\n").unwrap();
    let before = env.snapshot(&[&repo]);
    let found = env.inbox(&[]);
    assert_eq!(kinds(&found), ["choose_direction", "resolve"]);
    assert_eq!(
        found["items"][1]["reason"],
        "uncommitted changes in the dispatcher checkout"
    );
    assert_eq!(
        found["items"][1]["args"],
        serde_json::json!(["next", "demo"])
    );
    assert_eq!(env.snapshot(&[&repo]), before);
}

#[test]
fn discovery_combines_namespaces_current_checkout_and_arguments() {
    let env = Env::new();
    let marked = env.repo("app");
    let dispatcher = env.brainstorm(&marked, "demo");
    // A repository with a committed session but no FORGE namespace.
    let plain = env.repo("plain");
    git(&plain, &["switch", "-qc", "forge/side/session"]);
    fs::create_dir_all(plain.join(".forge/sessions/side")).unwrap();
    fs::write(plain.join(".forge/sessions/side/brainstorm.md"), BRAINSTORM).unwrap();
    commit(&plain, "side");
    git(&plain, &["switch", "-q", "main"]);
    // A namespace directory without a marker is skipped and counted.
    fs::create_dir_all(env.namespaces().join("stray")).unwrap();
    let before = env.snapshot(&[&marked, &plain]);

    let found = env.inbox(&[]);
    let repo_id = found["repositories"][0]["repo_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        repositories(&found),
        [(repo_id.as_str(), "namespace", "ok")]
    );
    assert_eq!(found["skipped"]["unmarked"], 1);

    let plain_path = plain.to_str().unwrap();
    let both = env.inbox(&["--repo", plain_path]);
    assert_eq!(
        repositories(&both),
        [
            ("plain", "argument", "ok"),
            (repo_id.as_str(), "namespace", "ok")
        ]
    );
    assert_eq!(kinds(&both), ["choose_direction", "choose_direction"]);
    let sessions: Vec<_> = both["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["repository"].as_str().unwrap(),
                item["session"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(sessions.contains(&("plain", "side")), "{both}");
    assert!(sessions.contains(&(repo_id.as_str(), "demo")), "{both}");
    let text = env.text(&["--repo", plain_path]);
    assert!(text.contains(" · plain/side · "), "{text}");
    env.assert_no_paths(&text);

    // --only skips the namespaces entirely.
    let only = env.inbox(&["--only", "--repo", plain_path]);
    assert_eq!(repositories(&only), [("plain", "argument", "ok")]);
    assert_eq!(only["skipped"]["unmarked"], 0);

    // The current checkout, a linked worktree and the namespace are one repository.
    let dispatcher_path = dispatcher.to_str().unwrap();
    let once = env.inbox_at(
        &marked,
        &[
            "--repo",
            dispatcher_path,
            "--repo",
            marked.to_str().unwrap(),
        ],
    );
    assert_eq!(repositories(&once), [(repo_id.as_str(), "current", "ok")]);
    assert_eq!(once["repositories"][0]["repo_id"], repo_id.as_str());
    assert_eq!(kinds(&once), ["choose_direction"]);

    assert_eq!(env.snapshot(&[&marked, &plain]), before);
}

#[test]
fn unavailable_repositories_are_reported_without_failing() {
    let env = Env::new();
    let repo = env.repo("app");
    env.brainstorm(&repo, "demo");
    fs::rename(&repo, env.root.join("app-moved")).unwrap();

    let found = env.inbox(&[]);
    assert_eq!(found["total"], 0);
    let repo_id = found["repositories"][0]["repo_id"].as_str().unwrap();
    assert_eq!(repositories(&found), [(repo_id, "namespace", "missing")]);
    let text = env.text(&[]);
    assert!(text.contains(&format!("\n{repo_id}: missing")), "{text}");
    assert!(text.starts_with("Nothing waits on you"), "{text}");
    env.assert_no_paths(&text);

    let error = env.call(
        &env.outside(),
        &["inbox", "--repo", env.outside().to_str().unwrap()],
        false,
    );
    assert!(
        error["error"].as_str().unwrap().starts_with("--repo "),
        "{error}"
    );
}
