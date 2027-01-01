//! `forge overlaps`: cross-session scope forecast and waiting work.
use super::{TestRepo, commit, git};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A native plan whose tasks own the given paths.
fn plan(tasks: &[(&str, &[&str])]) -> String {
    let mut out = String::from("version = 1\ntitle = \"Fixture\"\nsupersedes = []\n");
    for (id, owns) in tasks {
        let owns: Vec<_> = owns.iter().map(|path| format!("\"{path}\"")).collect();
        out.push_str(&format!(
            "\n[[task]]\nid = \"{id}\"\ntitle = \"Task {id}\"\nkind = \"docs\"\ndepends = []\nowns = [{}]\nverify = [\"docs\"]\n",
            owns.join(", ")
        ));
    }
    out
}

/// Commit everything with a fixed committer date.
fn commit_at(path: &Path, date: &str) {
    git(path, &["add", "-A"]);
    let out = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Forge Test")
        .env("GIT_COMMITTER_NAME", "Forge Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_DATE", date)
        .args(["commit", "-qm", "fixture"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn pair_names(report: &Value) -> Vec<String> {
    report["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            format!(
                "{}/{}~{}/{}",
                pair["left"]["session"].as_str().unwrap(),
                pair["left"]["task"].as_str().unwrap(),
                pair["right"]["session"].as_str().unwrap(),
                pair["right"]["task"].as_str().unwrap()
            )
        })
        .collect()
}

impl TestRepo {
    /// Publish `demo` in the main checkout with the given tasks.
    fn overlap_demo(&self, tasks: &[(&str, &[&str])]) {
        self.run(&["init", "demo"]);
        fs::write(self.dir().join("plan.toml"), plan(tasks)).unwrap();
        self.publish();
    }

    /// A fresh dispatcher checkout for another session, started at `base`.
    fn overlap_branch(&self, base: &str, id: &str) -> PathBuf {
        let dir = self.root.with_file_name(id);
        let branch = format!("forge/{id}/session");
        git(
            &self.root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                dir.to_str().unwrap(),
                base,
            ],
        );
        dir
    }

    /// Publish and approve another native session.
    fn overlap_neighbour(&self, base: &str, id: &str, tasks: &[(&str, &[&str])]) -> PathBuf {
        let dir = self.overlap_branch(base, id);
        self.at(&dir, &["init", id]);
        let file = dir.join(".forge/sessions").join(id).join("plan.toml");
        fs::write(file, plan(tasks)).unwrap();
        self.activate(&dir, id);
        dir
    }

    fn overlap_refs_and_status(&self) -> String {
        git(
            &self.root,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        ) + &git(&self.root, &["status", "--porcelain"])
    }

    fn overlap_text(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(&self.root)
            .env("HOME", self.root.with_file_name("test-home"))
            .env("XDG_CONFIG_HOME", self.root.with_file_name("test-xdg"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn overlaps_report_cross_session_paths_with_filters_and_without_writes() {
    let repo = TestRepo::new();
    let base = git(&repo.root, &["rev-parse", "HEAD"]);
    // T1 and T2 share README.md inside one session: plan order governs that.
    repo.overlap_demo(&[
        ("T1", &["README.md"]),
        ("T2", &["src/x/y.rs", "src/x/z.rs", "README.md"]),
    ]);
    repo.overlap_neighbour(&base, "other", &[("T1", &["src/x"])]);
    // Near misses: a shared string prefix is not a directory prefix.
    repo.overlap_neighbour(&base, "third", &[("T1", &["src/xy.rs", "src/x2"])]);
    let before = repo.overlap_refs_and_status();

    let all = repo.run(&["overlaps"]);
    assert_eq!(all["scope"], "local_committed_refs");
    assert!(all["as_of"].as_str().unwrap().ends_with('Z'), "{all}");
    assert_eq!(all["session"], Value::Null);
    assert_eq!(all["sessions"], 3);
    assert_eq!(all["open_tasks"], 4);
    assert_eq!(
        all["overlaps"],
        json!([{
            "left": {"session": "demo", "task": "T2", "title": "Task T2", "status": "pending", "reserved": false, "exact": true},
            "right": {"session": "other", "task": "T1", "title": "Task T1", "status": "pending", "reserved": false, "exact": true},
            "paths": [
                {"left": "src/x/y.rs", "right": "src/x"},
                {"left": "src/x/z.rs", "right": "src/x"}
            ]
        }])
    );
    assert_eq!(all["waiting"], json!([]));
    assert_eq!(all["unscoped"], json!([]));
    assert_eq!(all["incompatible"], json!({}));

    // The selected session is always on the left, paths swapped with it.
    let other = repo.run(&["overlaps", "other"]);
    assert_eq!(other["session"], "other");
    assert_eq!(pair_names(&other), ["other/T1~demo/T2"]);
    assert_eq!(
        other["overlaps"][0]["paths"],
        json!([
            {"left": "src/x", "right": "src/x/y.rs"},
            {"left": "src/x", "right": "src/x/z.rs"}
        ])
    );
    let narrowed = repo.run(&["overlaps", "demo", "--task", "T2"]);
    assert_eq!(narrowed["task"], "T2");
    assert_eq!(pair_names(&narrowed), ["demo/T2~other/T1"]);
    assert_eq!(
        repo.run(&["overlaps", "demo", "--task", "T1"])["overlaps"],
        json!([])
    );
    assert_eq!(repo.run(&["overlaps", "third"])["overlaps"], json!([]));
    repo.fails(&["overlaps", "nope"], "unknown session");
    repo.fails(&["overlaps", "demo", "--task", "T9"], "unknown task");
    let unbound = repo.invoke(&["overlaps", "--task", "T1"]);
    assert!(!unbound.status.success());
    let stderr = String::from_utf8_lossy(&unbound.stderr);
    assert!(stderr.contains("<SESSION>"), "{stderr}");

    let text = repo.overlap_text(&["overlaps"]);
    assert!(
        text.contains(
            "demo/T2 pending ↔ other/T1 pending · src/x/y.rs ↔ src/x, src/x/z.rs ↔ src/x"
        ),
        "{text}"
    );
    assert_eq!(repo.overlap_refs_and_status(), before);
}

#[test]
fn waiting_work_is_dated_by_the_dispatcher_commit_of_its_submission() {
    let repo = TestRepo::new();
    let base = git(&repo.root, &["rev-parse", "HEAD"]);
    repo.overlap_demo(&[("T1", &["README.md"]), ("T2", &["two.md"])]);
    repo.overlap_neighbour(&base, "other", &[("T1", &["README.md"])]);

    // Claims are committed separately and earlier: only the submission dates.
    repo.run(&["claim", "demo", "T2", "--by", "bob"]);
    let second = repo.root.with_file_name("second task");
    repo.run(&["worktree", "demo", "T2", second.to_str().unwrap()]);
    commit_at(&repo.root, "2025-12-30T00:00:00Z");
    fs::write(second.join("two.md"), "two").unwrap();
    commit(&second);
    repo.run(&["submit", "demo", "T2", "--by", "bob"]);
    commit_at(&repo.root, "2026-01-01T00:00:00Z");

    let task = repo.checkout();
    commit_at(&repo.root, "2026-01-01T12:00:00Z");
    fs::write(task.join("README.md"), "one").unwrap();
    let rev = commit(&task);
    repo.run(&["submit", "demo", "T1", "--by", "author"]);
    commit_at(&repo.root, "2026-01-02T03:04:05Z");

    let report = repo.run(&["overlaps"]);
    let waiting = report["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 2, "{report}");
    assert_eq!(waiting[0]["task"], "T2");
    assert_eq!(waiting[0]["since"], "2026-01-01T00:00:00Z");
    assert_eq!(waiting[0]["overlaps"], 0);
    assert_eq!(waiting[1]["task"], "T1");
    assert_eq!(waiting[1]["status"], "submitted");
    assert_eq!(waiting[1]["revision"], rev.as_str());
    assert_eq!(waiting[1]["since"], "2026-01-02T03:04:05Z");
    assert_eq!(waiting[1]["overlaps"], 1);
    // Both ages use the same query time, so their gap is exact.
    let age = |item: &Value| item["age_seconds"].as_i64().unwrap();
    assert_eq!(age(&waiting[0]) - age(&waiting[1]), 97_445, "{report}");
    assert_eq!(pair_names(&report), ["demo/T1~other/T1"]);
    assert_eq!(report["overlaps"][0]["left"]["reserved"], true);
    assert_eq!(report["overlaps"][0]["right"]["reserved"], false);
    let text = repo.overlap_text(&["overlaps", "demo", "--task", "T1"]);
    assert!(text.contains("waiting demo/T1 submitted "), "{text}");

    // Requested changes return the work to its owner; a resubmission of a new
    // revision restarts the wait.
    repo.run(&[
        "review",
        "demo",
        "T1",
        "changes",
        "--by",
        "peer",
        "--revision",
        &rev,
        "--note",
        "more context",
    ]);
    commit(&repo.root);
    let returned = repo.run(&["overlaps", "demo", "--task", "T1"]);
    assert_eq!(returned["waiting"], json!([]), "{returned}");
    assert_eq!(
        returned["overlaps"][0]["left"]["status"],
        "changes_requested"
    );
    fs::write(task.join("README.md"), "two").unwrap();
    let rev = commit(&task);
    repo.run(&["submit", "demo", "T1", "--by", "author"]);
    commit_at(&repo.root, "2026-01-03T00:00:00Z");

    // An approving review keeps the work waiting since its submission.
    repo.run(&[
        "review",
        "demo",
        "T1",
        "approve",
        "--by",
        "peer",
        "--revision",
        &rev,
        "--note",
        "checked",
    ]);
    commit(&repo.root);
    let approved = repo.run(&["overlaps", "demo", "--task", "T1"]);
    let waiting = approved["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{approved}");
    assert_eq!(waiting[0]["status"], "approved");
    assert_eq!(waiting[0]["revision"], rev.as_str());
    assert_eq!(waiting[0]["since"], "2026-01-03T00:00:00Z");

    // Integrated work leaves both lists.
    repo.run(&[
        "verify",
        "demo",
        "T1",
        "--revision",
        &rev,
        "--check",
        "docs",
        "pass",
        "--receipt",
        "test-1",
    ]);
    commit(&repo.root);
    repo.run(&["integrate", "demo", "T1", "--revision", &rev, "--apply"]);
    repo.run(&["complete", "demo", "T1"]);
    commit(&repo.root);
    let done = repo.run(&["overlaps"]);
    assert_eq!(done["overlaps"], json!([]));
    let waiting = done["waiting"].as_array().unwrap();
    assert_eq!(waiting.len(), 1, "{done}");
    assert_eq!(waiting[0]["task"], "T2");
}

#[test]
fn unscoped_broken_and_delegated_sessions_do_not_hide_or_invent_pairs() {
    let repo = TestRepo::new();
    let base = git(&repo.root, &["rev-parse", "HEAD"]);
    repo.overlap_demo(&[("T1", &["README.md"])]);
    let child = repo.delegate(&repo.root, "demo", "child");
    repo.delegate(&child, "child", "leaf");
    repo.overlap_neighbour(&base, "other", &[("T1", &["README.md"])]);
    // Brainstorming only: no declared scope yet.
    let empty = repo.overlap_branch(&base, "empty");
    fs::create_dir_all(empty.join(".forge/sessions/empty")).unwrap();
    fs::write(
        empty.join(".forge/sessions/empty/brainstorm.md"),
        "# Brainstorm\n\n## Options\n\n- Small\n- Large\n",
    )
    .unwrap();
    commit(&empty);
    // Abandoned before planning: closed, so not reported as unscoped work.
    let gone = repo.overlap_branch(&base, "gone");
    fs::create_dir_all(gone.join(".forge/sessions/gone")).unwrap();
    fs::write(gone.join(".forge/sessions/gone/aborted.md"), "# Aborted\n").unwrap();
    commit(&gone);
    let broken = repo.overlap_branch(&base, "broken");
    fs::create_dir_all(broken.join(".forge/sessions/broken")).unwrap();
    fs::write(broken.join(".forge/sessions/broken/plan.md"), [0xff_u8]).unwrap();
    commit(&broken);

    let report = repo.run(&["overlaps"]);
    assert_eq!(report["unscoped"], json!(["empty"]));
    assert!(report["incompatible"]["broken"].is_string(), "{report}");
    // A delegated task and its descendants share scope by contract.
    assert_eq!(
        pair_names(&report),
        ["child/T1~other/T1", "demo/T1~other/T1", "leaf/T1~other/T1"]
    );
    assert_eq!(report["overlaps"][1]["left"]["status"], "delegated");
    let census = repo.run(&["status"]);
    let phase = |id: &str| {
        census["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["session"] == id)
            .map(|s| s["workflow_phase"].clone())
    };
    assert_eq!(phase("empty"), Some(json!("brainstorming")));
    assert_eq!(phase("gone"), Some(json!("aborted")));
    repo.fails(&["overlaps", "broken"], "not UTF-8");
    repo.fails(&["overlaps", "empty", "--task", "T1"], "unknown task");
}

#[test]
fn annotated_legacy_scope_is_reported_as_inexact() {
    let repo = TestRepo::new();
    let base = git(&repo.root, &["rev-parse", "HEAD"]);
    repo.overlap_demo(&[("T1", &["README.md"])]);
    let notes = repo.overlap_branch(&base, "notes");
    fs::create_dir_all(notes.join(".forge/sessions/notes")).unwrap();
    fs::write(
        notes.join(".forge/sessions/notes/plan.md"),
        "# Plan — notes\n\n## Tasks\n\n### T1: Touch the readme\n\n- **Status**: pending\n- **Category**: docs\n- **Depends on**: none\n- **Files**: `README.md` (shared)\n\nEdit the readme.\n",
    )
    .unwrap();
    commit(&notes);

    let report = repo.run(&["overlaps"]);
    assert_eq!(pair_names(&report), ["demo/T1~notes/T1"], "{report}");
    assert_eq!(report["overlaps"][0]["left"]["exact"], true);
    assert_eq!(report["overlaps"][0]["right"]["exact"], false);
    let text = repo.overlap_text(&["overlaps"]);
    assert!(
        text.contains("notes/T1 pending (annotated scope)"),
        "{text}"
    );
}

#[test]
fn tasks_that_wait_for_a_delegated_one_do_not_overlap_with_its_session() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    let raw = plan(&[
        ("T1", &["a"]),
        ("T2", &["a"]),
        ("T3", &["a"]),
        ("T4", &["a"]),
    ])
    .replacen("depends = []", "depends = [ ]", 1)
    .replacen("depends = []", "depends = [\"T1\"]", 1)
    .replacen("depends = []", "depends = [\"T2\"]", 1);
    fs::write(repo.dir().join("plan.toml"), raw).unwrap();
    repo.publish();
    let child = repo.delegate(&repo.root, "demo", "child");
    repo.delegate(&child, "child", "leaf");
    // T2 and T3 start after the child. Nothing orders T4, which could run
    // beside it if the delegated task did not hold the path.
    let report = repo.run(&["overlaps"]);
    assert_eq!(pair_names(&report), ["child/T1~demo/T4", "demo/T4~leaf/T1"]);
}
