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

/// A read-only Markdown plan from the repository workflow: one task per
/// status, no FORGE validation.
fn legacy_plan(id: &str, statuses: &[&str]) -> String {
    let mut plan = format!("# Plan — {id}\n\n## Summary\n\nChange files.\n\n## Tasks\n");
    for (n, status) in statuses.iter().enumerate() {
        let n = n + 1;
        plan.push_str(&format!(
            "\n### T{n}: Step {n}\n\n- **Status**: {status}\n- **Category**: implementation\n- **Depends on**: none\n- **Files**: `f{n}`\n\nDo step {n}.\n"
        ));
    }
    plan.push_str("\n## Execution batches\n\n| Batch | Tasks | Strategy | Notes |\n| ----- | ----- | -------- | ----- |\n| B1 | T1 | sequential | only |\n");
    plan
}

/// Commit a legacy session branch from `main` that writes `files`, then
/// return to `main`.
fn legacy(repo: &Path, id: &str, statuses: &[&str], files: &[(&str, &str)]) {
    legacy_on(repo, id, "main", statuses, files);
}

/// As [`legacy`], but the branch starts at `base`.
fn legacy_on(repo: &Path, id: &str, base: &str, statuses: &[&str], files: &[(&str, &str)]) {
    git(
        repo,
        &["switch", "-q", "-c", &format!("forge/{id}/session"), base],
    );
    legacy_commit(repo, id, statuses, files);
}

/// As [`legacy`], but on a branch that shares no commit with `main`, as a
/// session branch does after the target's history was rewritten.
fn orphan(repo: &Path, id: &str, statuses: &[&str], files: &[(&str, &str)]) {
    git(
        repo,
        &["switch", "-q", "--orphan", &format!("forge/{id}/session")],
    );
    legacy_commit(repo, id, statuses, files);
}

/// Write and commit the session records and `files` on the current branch,
/// then return to `main`.
fn legacy_commit(repo: &Path, id: &str, statuses: &[&str], files: &[(&str, &str)]) {
    let dir = repo.join(format!(".forge/sessions/{id}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.md"), legacy_plan(id, statuses)).unwrap();
    fs::write(
        dir.join("status.md"),
        "# Status\n\n## Execution\n\nStarted.\n",
    )
    .unwrap();
    for (path, content) in files {
        fs::write(repo.join(path), content).unwrap();
    }
    commit(repo, id);
    git(repo, &["switch", "-q", "main"]);
}

fn merge(repo: &Path, id: &str) {
    git(
        repo,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            id,
            &format!("forge/{id}/session"),
        ],
    );
}

fn states(overlaps: &Value) -> Vec<(String, String, bool)> {
    overlaps["integration"]["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b["session"].as_str().unwrap().to_owned(),
                b["state"].as_str().unwrap().to_owned(),
                b["finished"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn unintegrated_branches_wait_to_be_integrated() {
    let env = Env::new();
    let repo = env.repo("app");
    fs::write(repo.join("b"), "b\n").unwrap();
    commit(&repo, "b");

    // Integrated in three ways: merged, merged with a later status commit,
    // and squashed into an unrelated commit with the same content.
    legacy(&repo, "merged", &["done"], &[("a", "a\n")]);
    merge(&repo, "merged");
    legacy(&repo, "tail", &["done"], &[("t", "t\n")]);
    merge(&repo, "tail");
    git(&repo, &["switch", "-q", "forge/tail/session"]);
    fs::write(
        repo.join(".forge/sessions/tail/status.md"),
        "# Status\n\n## Merged\n",
    )
    .unwrap();
    commit(&repo, "tail: merged");
    git(&repo, &["switch", "-q", "main"]);
    legacy(&repo, "squashed", &["done"], &[("s", "s\n")]);
    fs::write(repo.join("s"), "s\n").unwrap();
    commit(&repo, "squash");
    // A merged branch with tasks left open is history too.
    legacy(&repo, "left-open", &["pending"], &[("l", "l\n")]);
    merge(&repo, "left-open");
    let release = git(&repo, &["rev-parse", "HEAD"]);

    // Not integrated: finished, finished but stale, running, given up, and
    // two finished branches that both add the same file.
    legacy(&repo, "ready", &["done"], &[("c", "ready\n")]);
    legacy(&repo, "stale", &["done", "skipped"], &[("b", "stale\n")]);
    legacy(&repo, "running", &["done", "pending"], &[("d", "d\n")]);
    legacy(&repo, "dropped", &["done"], &[("e", "e\n")]);
    git(&repo, &["switch", "-q", "forge/dropped/session"]);
    fs::write(
        repo.join(".forge/sessions/dropped/aborted.md"),
        "# Aborted\n",
    )
    .unwrap();
    commit(&repo, "dropped: abort");
    git(&repo, &["switch", "-q", "main"]);
    legacy(&repo, "twin", &["done"], &[("c", "twin\n")]);
    fs::write(repo.join("b"), "main\n").unwrap();
    commit(&repo, "main moves on");
    git(&repo, &["branch", "release", &release]);

    let before = objects_untimed(env.snapshot(&[&repo]));
    let inbox = env.inbox_at(&repo, &["--only"]);
    assert_eq!(
        kinds(&inbox),
        ["resolve", "integrate", "integrate"],
        "{inbox}"
    );
    let items = inbox["items"].as_array().unwrap();
    let sessions: Vec<_> = items
        .iter()
        .map(|i| i["session"].as_str().unwrap())
        .collect();
    assert_eq!(sessions, ["stale", "ready", "twin"]);
    assert_eq!(
        items[0]["reason"],
        "finished; conflicts with main in 1 file: b"
    );
    assert_eq!(items[1]["reason"], "finished; not in main");
    assert_eq!(items[1]["args"], serde_json::json!(["overlaps", "ready"]));
    let target = &inbox["repositories"][0];
    assert_eq!(target["into"], "main");
    assert_eq!(target["sessions"], 9);
    // merged, tail, squashed, left-open and the aborted session; `running`
    // is open work, not history.
    assert_eq!(target["historical"], 5, "{inbox}");

    let overlaps = env.run(&repo, &["overlaps"]);
    let report = &overlaps["integration"];
    assert_eq!(report["into"], "main");
    assert_eq!(report["integrated"], 4, "{report}");
    let expected: Vec<(String, String, bool)> = [
        ("ready", "clean", true),
        ("running", "clean", false),
        ("stale", "conflict", true),
        ("twin", "clean", true),
    ]
    .iter()
    .map(|(s, state, f)| ((*s).into(), (*state).into(), *f))
    .collect();
    assert_eq!(states(&overlaps), expected);
    assert_eq!(report["branches"][2]["files"], serde_json::json!(["b"]));
    assert_eq!(
        report["pairs"],
        serde_json::json!([{"first":"ready","second":"twin","files":["c"]}])
    );
    // No pair says nothing about a branch in progress or in conflict.
    let unpaired = serde_json::json!(["running", "stale"]);
    assert_eq!(report["unpaired"], unpaired);
    assert_eq!(overlaps["remote_only"], 0);

    let one = env.run(&repo, &["overlaps", "stale"]);
    assert_eq!(states(&one), [("stale".into(), "conflict".into(), true)]);
    assert_eq!(one["integration"]["pairs"], serde_json::json!([]));
    assert_eq!(one["integration"]["unpaired"], serde_json::json!(["stale"]));
    let paired = env.run(&repo, &["overlaps", "twin"]);
    assert_eq!(paired["integration"]["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(paired["integration"]["unpaired"], unpaired);
    let landed = env.run(&repo, &["overlaps", "merged"]);
    assert_eq!(landed["integration"]["unpaired"], serde_json::json!([]));

    // Against an older target, the stale branch merges cleanly.
    let older = env.run(&repo, &["overlaps", "stale", "--into", "release"]);
    assert_eq!(older["integration"]["into"], "release");
    assert_eq!(states(&older), [("stale".into(), "clean".into(), true)]);
    let missing = env.forge(&repo, &["overlaps", "--into", "nowhere"]);
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("--into nowhere: no such commit"),
        "{missing:?}"
    );

    let out = env.forge(&repo, &["overlaps"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("\nNot in main @ ")
            && text
                .contains(": 4 branches · 1 conflicts with it · 1 colliding pair · 4 integrated"),
        "{text}"
    );
    assert!(
        text.contains("\nconflict stale (executing, finished) · 1 file: b"),
        "{text}"
    );
    assert!(text.contains("\nready to integrate: ready, twin"), "{text}");
    assert!(text.contains("\nin progress: running"), "{text}");
    assert!(text.contains("\nready then twin · 1 file: c"), "{text}");
    assert!(
        text.contains("\npairs compare only finished branches that merge cleanly; not compared: running, stale"),
        "{text}"
    );
    env.assert_no_paths(&text);
    // Probe merges leave no objects, refs or files behind.
    assert_eq!(objects_untimed(env.snapshot(&[&repo])), before);
}

/// Git refreshes the modification time of an object it would write again,
/// even in an alternate store, so that `gc` keeps it. Compare the object
/// store without those times: a new object still shows as a new line.
#[test]
fn stacked_branches_name_the_sessions_they_build_on() {
    let env = Env::new();
    let repo = env.repo("app");
    // `after` starts on a merged branch: an integrated base is not named.
    legacy(&repo, "landed", &["done"], &[("a", "a\n")]);
    merge(&repo, "landed");
    legacy_on(
        &repo,
        "after",
        "forge/landed/session",
        &["done"],
        &[("f", "f\n")],
    );
    // `wip` is still running; `child` and `grandchild` build on it in turn.
    legacy(&repo, "wip", &["done", "pending"], &[("w", "w\n")]);
    legacy_on(
        &repo,
        "child",
        "forge/wip/session",
        &["done"],
        &[("c", "c\n")],
    );
    legacy_on(
        &repo,
        "grandchild",
        "forge/child/session",
        &["done"],
        &[("g", "g\n")],
    );

    let overlaps = env.run(&repo, &["overlaps"]);
    let on: Vec<(&str, &Value)> = overlaps["integration"]["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["session"].as_str().unwrap(), &b["on"]))
        .collect();
    let none = serde_json::json!([]);
    let wip = serde_json::json!(["wip"]);
    let child = serde_json::json!(["child"]);
    assert_eq!(
        on,
        [
            ("after", &none),
            ("child", &wip),
            ("grandchild", &child),
            ("wip", &none),
        ],
        "{overlaps}"
    );
    let out = env.forge(&repo, &["overlaps"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("ready to integrate: after, child (on wip), grandchild (on child)"),
        "{text}"
    );
    assert!(text.contains("in progress: wip"), "{text}");

    let inbox = env.inbox_at(&repo, &["--only"]);
    let reasons: Vec<(&str, &str)> = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["session"].as_str().unwrap(),
                i["reason"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        reasons,
        [
            ("after", "finished; not in main"),
            ("child", "finished; builds on wip; not in main"),
            ("grandchild", "finished; builds on child; not in main"),
        ],
        "{inbox}"
    );
}

#[test]
fn conflicting_paths_cannot_write_terminal_sequences() {
    let env = Env::new();
    let repo = env.repo("app");
    let evil = "red\u{1b}[31m.txt";
    legacy(&repo, "evil", &["done"], &[(evil, "branch\n")]);
    fs::write(repo.join(evil), "main\n").unwrap();
    commit(&repo, "main adds the same file");

    let overlaps = env.run(&repo, &["overlaps"]);
    assert_eq!(
        overlaps["integration"]["branches"][0]["files"],
        serde_json::json!([evil])
    );
    let out = env.forge(&repo, &["overlaps"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("red\\u{1b}[31m.txt"), "{text}");
    let out = env.forge(&repo, &["inbox", "--only"]);
    let inbox = String::from_utf8(out.stdout).unwrap();
    assert!(inbox.contains("in 1 file: red\\u{1b}[31m.txt"), "{inbox}");
    assert!(!text.contains('\u{1b}') && !inbox.contains('\u{1b}'));
}

#[test]
fn unrelated_branches_are_named_not_raised() {
    let env = Env::new();
    let repo = env.repo("app");
    legacy(&repo, "ready", &["done"], &[("c", "ready\n")]);
    // Records from before a history rewrite: finished, still running, and
    // one stacked on another. `old` adds `c` too, but is never paired.
    orphan(&repo, "old", &["done"], &[("c", "old\n")]);
    orphan(&repo, "older", &["done", "pending"], &[("d", "d\n")]);
    legacy_on(
        &repo,
        "later",
        "forge/old/session",
        &["done"],
        &[("e", "e\n")],
    );
    let base = Command::new("git")
        .current_dir(&repo)
        .args(["merge-base", "main", "forge/old/session"])
        .output()
        .unwrap();
    assert_eq!(base.status.code(), Some(1), "{base:?}");

    let before = objects_untimed(env.snapshot(&[&repo]));
    let overlaps = env.run(&repo, &["overlaps"]);
    let report = &overlaps["integration"];
    let expected: Vec<(String, String, bool)> = [
        ("later", "unrelated", true),
        ("old", "unrelated", true),
        ("older", "unrelated", false),
        ("ready", "clean", true),
    ]
    .iter()
    .map(|(s, state, f)| ((*s).into(), (*state).into(), *f))
    .collect();
    assert_eq!(states(&overlaps), expected, "{overlaps}");
    assert_eq!(report["integrated"], 0);
    assert_eq!(report["branches"][0]["on"], serde_json::json!(["old"]));
    assert_eq!(report["pairs"], serde_json::json!([]));

    let out = env.forge(&repo, &["overlaps"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(": 4 branches · 0 conflict with it · 0 colliding pairs · 0 integrated"),
        "{text}"
    );
    assert!(text.contains("\nready to integrate: ready\n"), "{text}");
    assert!(
        text.ends_with("\nno shared history with main: later, old, older\n"),
        "{text}"
    );
    let one = String::from_utf8(env.forge(&repo, &["overlaps", "old"]).stdout).unwrap();
    assert!(
        one.contains("\nno shared history with main: old\n"),
        "{one}"
    );

    // Historical records stay history: no item and no dispatcher check.
    let inbox = env.inbox_at(&repo, &["--only"]);
    assert_eq!(kinds(&inbox), ["integrate"], "{inbox}");
    assert_eq!(inbox["items"][0]["session"], "ready");
    assert_eq!(inbox["repositories"][0]["sessions"], 4);
    assert_eq!(inbox["repositories"][0]["historical"], 3);
    let text = String::from_utf8(env.forge(&repo, &["inbox", "--only"]).stdout).unwrap();
    assert!(text.contains("1 waiting · 1 repository"), "{text}");
    assert_eq!(objects_untimed(env.snapshot(&[&repo])), before);
}

/// Remove the loose object of `path` at `rev`, as a damaged repository would.
fn lose(repo: &Path, rev: &str, path: &str) {
    let blob = git(repo, &["rev-parse", &format!("{rev}:{path}")]);
    fs::remove_file(repo.join(".git/objects").join(&blob[..2]).join(&blob[2..])).unwrap();
}

#[test]
fn failed_probes_are_reported_per_branch_and_pair() {
    let env = Env::new();
    let repo = env.repo("app");
    // Both sides change `base`: the merge needs the branch's lost content.
    legacy(&repo, "broken", &["done"], &[("base", "branch\n")]);
    fs::write(repo.join("base"), "main\n").unwrap();
    commit(&repo, "main changes base");
    lose(&repo, "forge/broken/session", "base");
    // Each adds `c`: alone they merge, but the pair needs the lost content.
    legacy(&repo, "ready", &["done"], &[("c", "ready\n")]);
    legacy(&repo, "twin", &["done"], &[("c", "twin\n")]);
    lose(&repo, "forge/twin/session", "c");

    let overlaps = env.run(&repo, &["overlaps"]);
    let report = &overlaps["integration"];
    let expected: Vec<(String, String, bool)> = [
        ("broken", "error", true),
        ("ready", "clean", true),
        ("twin", "clean", true),
    ]
    .iter()
    .map(|(s, state, f)| ((*s).into(), (*state).into(), *f))
    .collect();
    assert_eq!(states(&overlaps), expected, "{overlaps}");
    let error = report["branches"][0]["error"].as_str().unwrap();
    assert!(error.starts_with("git merge-tree: "), "{error}");
    let pair = &report["pairs"][0];
    assert_eq!(report["pairs"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(
        (&pair["first"], &pair["second"]),
        (&"ready".into(), &"twin".into())
    );
    assert_eq!(pair["files"], serde_json::json!([]));
    assert!(
        pair["error"]
            .as_str()
            .unwrap()
            .starts_with("git merge-tree: ")
    );

    let out = env.forge(&repo, &["overlaps"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(" · 0 colliding pairs · "), "{text}");
    assert!(
        text.contains("\nready then twin · cannot compare: git merge-tree: "),
        "{text}"
    );
    assert!(
        text.contains("\ncannot compare broken with main: git merge-tree: "),
        "{text}"
    );

    let inbox = env.inbox_at(&repo, &["--only"]);
    assert_eq!(
        kinds(&inbox),
        ["resolve", "integrate", "integrate"],
        "{inbox}"
    );
    assert_eq!(inbox["items"][0]["session"], "broken");
    assert_eq!(inbox["items"][0]["reason"], "cannot compare with main");
}

fn objects_untimed(snapshot: String) -> String {
    snapshot
        .lines()
        .map(|line| match line.split_once(" SystemTime") {
            Some((head, _)) if line.contains("/.git/objects/") => head,
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn clones_and_bare_repositories_find_their_target() {
    let env = Env::new();
    let repo = env.repo("app");
    legacy(&repo, "ready", &["done"], &[("c", "c\n")]);
    legacy(&repo, "merged", &["done"], &[("a", "a\n")]);
    merge(&repo, "merged");

    // A clone has the session branches only as remote-tracking refs.
    let clone = env.root.join("clone");
    git(&env.root, &["clone", "-q", repo.to_str().unwrap(), "clone"]);
    let overlaps = env.run(&clone, &["overlaps"]);
    assert_eq!(overlaps["remote_only"], 2);
    assert_eq!(overlaps["integration"]["into"], "origin/main");
    assert_eq!(overlaps["integration"]["branches"], serde_json::json!([]));
    assert_eq!(overlaps["integration"]["unpaired"], serde_json::json!([]));
    let text = String::from_utf8(env.forge(&clone, &["overlaps"]).stdout).unwrap();
    assert!(
        text.contains(
            "\n2 session branches only on a remote, not read; create local branches to include them"
        ),
        "{text}"
    );
    let inbox = env.inbox_at(&clone, &["--only"]);
    assert_eq!(inbox["repositories"][0]["remote_only"], 2);
    assert_eq!(inbox["repositories"][0]["into"], "origin/main");
    // With a local branch, the session is read and compared with origin/main.
    git(
        &clone,
        &[
            "branch",
            "-q",
            "forge/ready/session",
            "origin/forge/ready/session",
        ],
    );
    let inbox = env.inbox_at(&clone, &["--only"]);
    assert_eq!(kinds(&inbox), ["integrate"]);
    assert_eq!(inbox["items"][0]["reason"], "finished; not in origin/main");
    assert_eq!(inbox["repositories"][0]["remote_only"], 1);

    // A linked worktree of a bare repository reads like any checkout.
    git(
        &env.root,
        &["clone", "-q", "--bare", repo.to_str().unwrap(), "bare.git"],
    );
    let bare = env.root.join("bare.git");
    let tree = env.root.join("tree");
    git(
        &bare,
        &["worktree", "add", "-q", tree.to_str().unwrap(), "main"],
    );
    let inbox = env.inbox_at(&tree, &["--only"]);
    assert_eq!(repositories(&inbox), [("tree", "current", "ok")], "{inbox}");
    assert_eq!(kinds(&inbox), ["integrate"]);
    assert_eq!(inbox["repositories"][0]["into"], "main");
}
