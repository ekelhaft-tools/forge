use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

#[path = "workflow/install.rs"]
mod install;
#[path = "workflow/overlaps.rs"]
mod overlaps;
#[path = "workflow/runner.rs"]
mod runner;

struct TestRepo {
    root: PathBuf,
    _tmp: TempDir,
}

fn git(path: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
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

fn commit(path: &Path) -> String {
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "fixture"]);
    git(path, &["rev-parse", "HEAD"])
}

impl TestRepo {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("checkout");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "forge/demo/session"]);
        fs::write(root.join("base"), "base").unwrap();
        commit(&root);
        Self { root, _tmp: tmp }
    }

    fn dir(&self) -> PathBuf {
        self.root.join(".forge/sessions/demo")
    }

    fn invoke(&self, args: &[&str]) -> std::process::Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_forge"));
        command
            .current_dir(&self.root)
            .env("HOME", self.root.with_file_name("test-home"))
            .env("XDG_CONFIG_HOME", self.root.with_file_name("test-xdg"))
            .env("GIT_AUTHOR_NAME", "Forge Test")
            .env("GIT_COMMITTER_NAME", "Forge Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .arg("--json")
            .args(args);
        command
    }

    fn call(&self, args: &[&str], success: bool) -> Value {
        let out = self.invoke(args);
        assert_eq!(
            out.status.success(),
            success,
            "forge {args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn run(&self, args: &[&str]) -> Value {
        self.call(args, true)
    }
    fn fails(&self, args: &[&str], needle: &str) {
        let value = self.call(args, false);
        assert!(
            value["error"].as_str().unwrap().contains(needle),
            "{args:?}: {value}"
        );
    }

    fn publish(&self) {
        let report = self.run(&["validate", "demo"]);
        let digest = report["digest"].as_str().unwrap();
        self.run(&["plan", "demo"]);
        self.fails(
            &["approve", "demo", "--by", "lee", "--digest", "wrong"],
            "digest",
        );
        self.run(&["approve", "demo", "--by", "lee", "--digest", digest]);
        commit(&self.root);
    }

    fn apply_edit(&self, args: &[&str]) -> Value {
        let preview = self.run(args);
        assert_eq!(preview["applied"], false);
        let mut apply = args.to_vec();
        apply.push("--apply");
        if let Some(digest) = preview["digest"].as_str() {
            apply.extend(["--digest", digest]);
        }
        let result = self.run(&apply);
        assert_eq!(result["applied"], true);
        assert_eq!(result["diff"], preview["diff"]);
        assert_eq!(result["next_digest"], preview["next_digest"]);
        result
    }

    fn checkout(&self) -> PathBuf {
        self.run(&["claim", "demo", "T1", "--by", "author"]);
        let task = self.root.with_file_name("task with spaces");
        self.run(&["worktree", "demo", "T1", task.to_str().unwrap()]);
        task
    }

    fn at(&self, dir: &Path, args: &[&str]) -> Value {
        let mut cmd = vec!["-C", dir.to_str().unwrap()];
        cmd.extend_from_slice(args);
        self.run(&cmd)
    }

    fn activate(&self, dir: &Path, id: &str) {
        let draft = self.at(dir, &["validate", id]);
        self.at(dir, &["plan", id]);
        self.at(
            dir,
            &[
                "approve",
                id,
                "--by",
                "approver",
                "--digest",
                draft["digest"].as_str().unwrap(),
            ],
        );
        commit(dir);
    }

    fn delegate(&self, dir: &Path, parent: &str, child: &str) -> PathBuf {
        let draft = self.at(
            dir,
            &[
                "task", "split", parent, "T1", "--into", child, "--by", "author", "--apply",
            ],
        );
        commit(dir);
        let path = PathBuf::from(draft["path"].as_str().unwrap());
        self.activate(&path, child);
        path
    }
}

#[test]
fn offline_update_check_uses_numeric_versions_and_exact_target_hashes() {
    let repo = TestRepo::new();
    // Independent SHA-256 vectors for "abc" and the revision plus newline.
    let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let revision_hash = "0e4f6f5ffe8ab285266465bd48989e24fae411b9a759de839aee5dcab192beb7";
    let mut table = format!("{revision_hash}  REVISION");
    for name in ["LICENSES-rust.html", "LICENSES.txt", "forge-source.tar.gz"] {
        table.push_str(&format!("\n{hash}  {name}"));
    }
    for os in ["linux", "macos", "windows"] {
        for arch in ["arm64", "x64"] {
            let ext = if os == "windows" { ".exe" } else { "" };
            table.push_str(&format!("\n{hash}  forge-{os}-{arch}{ext}"));
        }
    }
    let guide = include_str!("../site/update.txt")
        .replace("{{VERSION}}", "0.10.0")
        .replace("{{REVISION}}", &"1".repeat(40))
        .replace("{{CHECKSUMS}}", &table);
    let file = repo.root.join("update.txt");
    fs::write(&file, guide.replace('\n', "\r\n")).unwrap();
    let query = ["update", "check", "--guide", "update.txt"];
    let check = repo.run(&query);
    assert_eq!(check["status"], "update_available");
    assert!(check["candidate_verified"].is_null());
    let name = check["artifact"].as_str().unwrap();
    assert_eq!(
        check["url"],
        format!(
            "https://forge.ekelhaft.tools/releases/{}/{name}",
            "1".repeat(40)
        )
    );
    let mut verify = query.to_vec();
    verify.extend(["--candidate", name]);
    let candidate = repo.root.join(name);
    fs::write(&candidate, "abc").unwrap();
    assert_eq!(repo.run(&verify)["candidate_verified"], true);
    fs::write(&candidate, "abd").unwrap();
    repo.fails(&verify, "SHA-256 mismatch");
    let other = if name == "forge-windows-x64.exe" {
        "forge-linux-x64"
    } else {
        "forge-windows-x64.exe"
    };
    fs::write(repo.root.join(other), "abc").unwrap();
    repo.fails(
        &[
            "update",
            "check",
            "--guide",
            "update.txt",
            "--candidate",
            other,
        ],
        "this platform",
    );
    for (malformed, reason) in [
        (guide.replace("0.10.0", "0.1.0"), "downgrade"),
        (guide.replace(revision_hash, hash), "REVISION checksum"),
        (
            guide.replace("END SHA256SUMS", &format!("{hash}  {name}\nEND SHA256SUMS")),
            "duplicate",
        ),
        (
            guide.replace("END SHA256SUMS", ""),
            "missing checksum table",
        ),
        (
            guide.replace(
                "https://forge.ekelhaft.tools/releases/",
                "https://invalid.example/",
            ),
            "directory",
        ),
    ] {
        fs::write(&file, malformed).unwrap();
        repo.fails(&query, reason);
    }
    fs::write(&file, guide.replace("0.10.0", env!("CARGO_PKG_VERSION"))).unwrap();
    assert_eq!(repo.run(&query)["status"], "same_version_mismatch");
}

#[test]
fn repository_claim_race_reserves_uncommitted_events_and_serializes_releases() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let second = repo.root.with_file_name("second");
    let path = second.to_str().unwrap();
    git(
        &repo.root,
        &["worktree", "add", "-b", "forge/other/session", path],
    );
    repo.at(&second, &["session", "add", "other", "--apply"]);
    repo.at(
        &second,
        &[
            "task",
            "update",
            "other",
            "T1",
            "--owns",
            "README.md/chapter",
            "--apply",
            "--digest",
            repo.at(&second, &["validate", "other"])["digest"]
                .as_str()
                .unwrap(),
        ],
    );
    repo.activate(&second, "other");
    let a = ["claim", "demo", "T1", "--by", "alice"];
    let b = ["-C", path, "claim", "other", "T1", "--by", "bob"];
    let (left, right) = std::thread::scope(|s| {
        let left = s.spawn(|| repo.invoke(&a));
        let right = s.spawn(|| repo.invoke(&b));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(left.status.success(), right.status.success());
    let (winner, owner, actor, loser, blocked, retry) = if left.status.success() {
        (&repo.root, "demo", "alice", &second, "other", b.as_slice())
    } else {
        (&second, "other", "bob", &repo.root, "demo", a.as_slice())
    };
    repo.fails(retry, &format!("held by {owner}/T1"));
    assert_eq!(
        repo.at(loser, &["context", blocked])["tasks"][0]["ready"],
        false
    );
    assert_eq!(
        repo.at(loser, &["dispatch", blocked])["tasks"],
        serde_json::json!([])
    );
    commit(winner);
    repo.at(
        winner,
        &[
            "release",
            owner,
            "T1",
            "--by",
            actor,
            "--reason",
            "cancelled",
        ],
    );
    repo.fails(retry, "held by");
    commit(winner);
    repo.run(retry);
}

#[test]
fn split_preserves_frozen_plan_and_enforces_a_separate_child_contract() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let plan = repo.dir().join("plan.toml");
    let frozen = fs::read(&plan).unwrap();
    let preview = repo.run(&[
        "session", "add", "child", "--parent", "demo", "--task", "T1",
    ]);
    let child = preview["path"].as_str().unwrap();
    assert!(!Path::new(child).exists());
    assert_eq!(repo.run(&["worktrees"])["total"], 1);
    let applied = repo.run(&[
        "task", "split", "demo", "T1", "--into", "child", "--by", "author", "--apply",
    ]);
    assert_eq!(applied["draft"], preview["draft"]);
    assert_eq!(fs::read(&plan).unwrap(), frozen);
    repo.fails(&["-C", child, "plan", "child"], "commit the parent event");
    commit(&repo.root);
    assert_eq!(repo.run(&["tree"])["totals"]["unresolved"], 1);
    assert_eq!(repo.run(&["next", "--recursive"])["action"], "reconcile");
    repo.fails(
        &["submit", "demo", "T1", "--by", "author"],
        "delegated task",
    );
    repo.fails(&["complete", "demo", "T1"], "delegated task");
    repo.fails(
        &[
            "-C", child, "task", "update", "child", "T1", "--owns", "escape",
        ],
        "outside delegated scope",
    );
    let spec = Path::new(child).join(".forge/sessions/child/plan.toml");
    let raw = fs::read_to_string(&spec).unwrap();
    fs::write(&spec, raw.replace("README.md", "escape")).unwrap();
    repo.fails(&["-C", child, "plan", "child"], "outside delegated scope");
    fs::write(
        &spec,
        raw.replace("verify = [\"docs\"]", "verify = [\"weaker\"]"),
    )
    .unwrap();
    repo.fails(&["-C", child, "plan", "child"], "missing inherited check");
    fs::write(
        &spec,
        raw.replace("session = \"demo\"", "session = \"child\""),
    )
    .unwrap();
    repo.fails(&["-C", child, "plan", "child"], "itself");
    fs::write(&spec, raw).unwrap();
    repo.run(&["-C", child, "plan", "child"]);
    commit(Path::new(child));
    assert_eq!(repo.run(&["next", "child"])["action"], "approve");
    assert_eq!(
        repo.run(&["dispatch", "--recursive"])["tasks"],
        serde_json::json!([])
    );
    repo.fails(&["integrate", "demo", "T1"], "not complete");
}

#[test]
fn split_only_parks_an_untouched_claim_for_its_current_owner() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let work = repo.checkout();
    commit(&repo.root);
    let base = git(&work, &["rev-parse", "HEAD"]);
    let split = [
        "task", "split", "demo", "T1", "--into", "child", "--by", "author", "--apply",
    ];
    let mut wrong = split;
    wrong[7] = "other";
    repo.fails(&wrong, "current owner");
    fs::write(work.join("README.md"), "in progress").unwrap();
    repo.fails(&split, "dirty checkout");
    fs::remove_file(work.join("README.md")).unwrap();
    let result = repo.run(&split);
    assert_eq!(result["base"], base);
    commit(&repo.root);
    let child = Path::new(result["path"].as_str().unwrap());
    repo.activate(child, "child");
    assert_eq!(repo.run(&["reconcile", "demo"])["ok"], true);
    fs::write(work.join("README.md"), "late edit").unwrap();
    commit(&work);
    assert_eq!(repo.run(&["reconcile", "demo"])["ok"], false);
    repo.fails(
        &["integrate", "demo", "T1"],
        "delegated task branch has moved",
    );
}

#[test]
fn nested_stops_and_wave_limits_apply_across_dispatchers() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.apply_edit(&[
        "task", "add", "demo", "T2", "--title", "Parallel", "--kind", "docs", "--owns", "second",
        "--verify", "docs",
    ]);
    repo.publish();
    let child = repo.delegate(&repo.root, "demo", "child");
    let leaf = repo.delegate(&child, "child", "leaf");
    let leaf_path = leaf.to_str().unwrap();
    repo.fails(
        &[
            "-C", leaf_path, "task", "split", "leaf", "T1", "--into", "demo",
        ],
        "fresh child",
    );
    let ctx = repo.run(&["context", "demo", "--recursive"]);
    assert_eq!(ctx["totals"]["leaves"], 2);
    assert_eq!(ctx["omitted"], 1);
    assert_eq!(
        repo.run(&["tree", "--depth", "0"])["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let since = [
        "context",
        "--recursive",
        "--since",
        ctx["cursor"].as_str().unwrap(),
    ];
    assert_eq!(repo.run(&since)["unchanged"], true);
    let sub = repo.run(&["context", "leaf", "--recursive"]);
    repo.run(&["pause", "demo", "--by", "lee", "--reason", "hold"]);
    repo.fails(
        &["-C", leaf_path, "claim", "leaf", "T1", "--by", "author"],
        "uncommitted",
    );
    commit(&repo.root);
    let delta = repo.run(&[
        "tree",
        "--known",
        ctx["sessions"][1]["hash"].as_str().unwrap(),
    ]);
    assert_eq!(delta["unchanged_subtrees"], 1);
    assert_eq!(delta["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(delta["totals"]["sessions"], 3);
    assert_eq!(
        repo.run(&[
            "context",
            "leaf",
            "--recursive",
            "--since",
            sub["cursor"].as_str().unwrap()
        ])["ancestors"][1]["phase"],
        "paused"
    );
    assert_eq!(
        repo.run(&["next", "--recursive"])["parallel"],
        serde_json::json!([])
    );
    assert_eq!(repo.run(&["context", "leaf"])["tasks"][0]["ready"], false);
    repo.fails(
        &[
            "-C", leaf_path, "dispatch", "leaf", "--by", "author", "--apply",
        ],
        "paused",
    );
    repo.run(&["resume", "demo", "--by", "lee", "--reason", "go"]);
    commit(&repo.root);
    let first = repo.run(&["next", "--recursive", "--limit", "1"]);
    assert_eq!(first["parallel"], serde_json::json!(["demo/T2"]));
    assert_eq!(
        repo.run(&["next", "--recursive"])["parallel"],
        serde_json::json!(["demo/T2", "leaf/T1"])
    );
    let wave = repo.run(&["dispatch", "--recursive", "--by", "author", "--apply"]);
    assert_eq!(wave["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(wave["tasks"][1]["session"], "leaf");
    commit(&repo.root);
    commit(&leaf);
    let handoff = repo.run(&["handoff", "leaf", "T1", "--role", "implementer"]);
    assert_eq!(handoff["parent"]["session"], "child");
    assert_eq!(
        handoff["tasks"][0]["parent_contract"]["owns"][0],
        "README.md"
    );
    let changed = repo.run(&since);
    assert_ne!(ctx["sessions"][1]["hash"], changed["sessions"][1]["hash"]);
    repo.run(&["abort", "demo", "--by", "lee", "--reason", "stop"]);
    commit(&repo.root);
    repo.fails(
        &["-C", leaf_path, "submit", "leaf", "T1", "--by", "author"],
        "aborted",
    );
    assert!(Path::new(wave["tasks"][1]["path"].as_str().unwrap()).exists());
}

#[test]
fn completed_children_require_pinned_reviewed_deltas_and_count_leaves_once() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.apply_edit(&[
        "task",
        "add",
        "demo",
        "T2",
        "--title",
        "After",
        "--kind",
        "docs",
        "--owns",
        "after",
        "--verify",
        "docs",
        "--depends",
        "T1",
    ]);
    repo.publish();
    let child = repo.delegate(&repo.root, "demo", "child");
    let leaf = repo.delegate(&child, "child", "leaf");
    let before = repo.run(&["context", "--recursive"]);
    let wave = repo.run(&["dispatch", "--recursive", "--by", "author", "--apply"]);
    assert_eq!(wave["tasks"].as_array().unwrap().len(), 1);
    let task = Path::new(wave["tasks"][0]["path"].as_str().unwrap());
    commit(&leaf);
    fs::write(task.join("README.md"), "reviewed").unwrap();
    let rev = commit(task);
    repo.at(&leaf, &["submit", "leaf", "T1", "--by", "author"]);
    repo.at(
        &leaf,
        &[
            "review",
            "leaf",
            "T1",
            "--by",
            "peer",
            "--revision",
            &rev,
            "approve",
            "--note",
            "ok",
        ],
    );
    commit(&leaf);
    repo.fails(
        &["-C", leaf.to_str().unwrap(), "integrate", "leaf", "T1"],
        "missing passing verification",
    );
    repo.at(
        &leaf,
        &[
            "verify",
            "leaf",
            "T1",
            "--revision",
            &rev,
            "--check",
            "docs",
            "pass",
            "--receipt",
            "fixture",
        ],
    );
    commit(&leaf);
    repo.at(
        &leaf,
        &["integrate", "leaf", "T1", "--revision", &rev, "--apply"],
    );
    repo.at(&leaf, &["complete", "leaf", "T1"]);
    let leaf_head = commit(&leaf);
    assert_ne!(
        before["cursor"],
        repo.run(&["context", "--recursive"])["cursor"]
    );
    assert_eq!(
        repo.run(&["next", "--recursive"])["actions"][0]["revision"],
        leaf_head
    );
    repo.at(
        &child,
        &[
            "integrate",
            "child",
            "T1",
            "--revision",
            &leaf_head,
            "--apply",
        ],
    );
    let child_head = commit(&child);
    assert_eq!(repo.run(&["ready", "demo"])["ready"], serde_json::json!([]));
    let preview = repo.run(&["integrate", "demo", "T1"]);
    assert_eq!(preview["revision"], child_head);
    assert_eq!(preview["files"], serde_json::json!(["README.md"]));
    assert!(!repo.root.join("README.md").exists());
    fs::write(child.join("rogue"), "extra").unwrap();
    commit(&child);
    repo.fails(
        &[
            "integrate",
            "demo",
            "T1",
            "--revision",
            &child_head,
            "--apply",
        ],
        "revision mismatch",
    );
    repo.fails(&["integrate", "demo", "T1"], "unreviewed child path");
    fs::remove_file(child.join("rogue")).unwrap();
    fs::write(child.join("README.md"), "unreviewed").unwrap();
    commit(&child);
    repo.fails(&["integrate", "demo", "T1"], "differ from reviewed");
    fs::write(child.join("README.md"), "reviewed").unwrap();
    let restored = commit(&child);
    repo.run(&[
        "integrate",
        "demo",
        "T1",
        "--revision",
        &restored,
        "--apply",
    ]);
    commit(&repo.root);
    assert_eq!(git(&repo.root, &["show", "HEAD:README.md"]), "reviewed");
    assert_eq!(
        repo.run(&["ready", "demo"])["ready"],
        serde_json::json!(["T2"])
    );
    let totals = &repo.run(&["analytics", "--recursive"])["totals"];
    assert_eq!(totals["sessions"], 3);
    assert_eq!(totals["accepted"], 2);
    assert_eq!(totals["leaves"], 2);
    assert_eq!(totals["statuses"]["done"], 1);
    assert_eq!(totals["longest_chain"], 2);
    assert_eq!(totals["reviews"], 1);
    assert_eq!(totals["checks"], 1);
}

#[test]
fn draft_edits_preserve_comments_require_current_digest_and_freeze_at_publish() {
    let repo = TestRepo::new();
    let add = [
        "plan",
        "add",
        "demo",
        "--title",
        "Package",
        "--hold",
        "Confirm contract",
    ];
    let preview = repo.run(&add);
    assert!(!repo.root.join(".forge").exists());
    let created = repo.apply_edit(&add);
    assert_eq!(created["next_digest"], preview["next_digest"]);
    assert_eq!(
        repo.run(&["plan", "show", "demo"])["plan"]["hold"],
        "Confirm contract"
    );
    repo.fails(&add, "not empty");
    let path = repo.dir().join("plan.toml");
    let raw = fs::read_to_string(&path)
        .unwrap()
        .replace("Document the change\"", "Document the change\" # preserve");
    let source = format!("# Traceability: APP-42\n{raw}").replace('\n', "\r\n");
    fs::write(&path, &source).unwrap();
    let update = [
        "task",
        "update",
        "demo",
        "T1",
        "--title",
        "Build",
        "--kind",
        "implementation",
        "--owns",
        "src/a.rs",
        "--owns",
        "src/b.rs",
        "--verify",
        "build",
        "--issues",
        "APP-42",
    ];
    let proposed = repo.run(&update);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    assert!(
        proposed["diff"]
            .as_str()
            .unwrap()
            .contains("+title = \"Build\" # preserve")
    );
    let mut stale = update.to_vec();
    stale.push("--apply");
    repo.fails(&stale, "requires --digest");
    stale.extend(["--digest", created["next_digest"].as_str().unwrap()]);
    repo.fails(&stale, "stale plan digest");
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    let changed = repo.apply_edit(&update);
    let disk = fs::read_to_string(&path).unwrap();
    assert!(disk.starts_with("# Traceability: APP-42\r\n"));
    assert!(disk.contains("\"Build\" # preserve\r\n"));
    assert_eq!(
        changed["next_digest"],
        repo.run(&["validate", "demo"])["digest"]
    );
    let show = repo.run(&["task", "show", "demo", "T1"]);
    assert_eq!(
        show["task"]["owns"],
        serde_json::json!(["src/a.rs", "src/b.rs"])
    );
    repo.apply_edit(&["plan", "update", "demo", "--clear-hold"]);
    repo.fails(&["plan", "demo"], "missing paired test");
    repo.apply_edit(&[
        "task",
        "add",
        "demo",
        "T2",
        "--title",
        "Prove",
        "--kind",
        "test",
        "--owns",
        "tests/proof.rs",
        "--depends",
        "T1",
        "--issues",
        "APP-42",
        "--verify",
        "test",
    ]);
    assert_eq!(repo.run(&["task", "list", "demo"])["tasks"][1]["id"], "T2");
    let before = fs::read(&path).unwrap();
    repo.fails(&["task", "remove", "demo", "T1"], "missing dependency");
    repo.fails(
        &["task", "update", "demo", "T1", "--depends", "T2"],
        "cycle",
    );
    repo.fails(
        &["task", "update", "demo", "T2", "--owns", "../escape"],
        "relative file",
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    repo.run(&["plan", "demo"]);
    repo.fails(&["task", "remove", "demo", "T2"], "frozen");
    repo.fails(&["plan", "update", "demo", "--title", "New"], "frozen");
    repo.fails(&["plan", "remove", "demo"], "frozen");
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn draft_removal_is_explicit_scoped_and_recoverable_from_git() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.fails(&["task", "remove", "demo", "T1"], "last task");
    repo.fails(&["plan", "remove", "demo"], "clean committed draft");
    let note = repo.dir().join("status.md");
    fs::write(&note, "keep me").unwrap();
    repo.apply_edit(&[
        "task",
        "add",
        "demo",
        "T2",
        "--title",
        "Help",
        "--kind",
        "docs",
        "--owns",
        "help.md",
        "--verify",
        "docs",
        "--depends",
        "T1",
    ]);
    repo.apply_edit(&["task", "update", "demo", "T2", "--clear", "depends"]);
    repo.apply_edit(&["task", "delete", "demo", "T1"]);
    let path = repo.dir().join("plan.toml");
    let before = fs::read(&path).unwrap();
    let head = commit(&repo.root);
    let elsewhere = repo.root.with_file_name("reader");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            elsewhere.to_str().unwrap(),
            &head,
        ],
    );
    let dir = elsewhere.to_str().unwrap();
    assert_eq!(
        repo.run(&["-C", dir, "task", "show", "demo", "T2"])["task"]["depends"],
        serde_json::json!([])
    );
    repo.fails(
        &["-C", dir, "task", "update", "demo", "T2", "--title", "X"],
        "dispatcher",
    );
    repo.apply_edit(&["plan", "remove", "demo"]);
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(note).unwrap(), "keep me");
    git(
        &repo.root,
        &["restore", "--", ".forge/sessions/demo/plan.toml"],
    );
    assert_eq!(fs::read(path).unwrap(), before);
}

const HISTORICAL: &str = r#"# Demo: "quoted" title
## Tasks
### T1: Integrated already
- **Status**: done
- **Category**: implementation
- **Depends on**: none
- **Files**: `src/lib.rs`

### T2-source: Verify "new" input
- **Status**: pending
- **Category**: test:integration
- **Depends on**: T1
- **Files**: `tests/input.rs`, `.forge/sessions/demo/results.md`

### T3: Follow up
- **Status**: pending
- **Category**: docs
- **Depends on**: T2-source
- **Files**: `README.md`

## Execution batches
| Batch | Tasks | Strategy | Notes |
|---|---|---|---|
| B1 | T1 | sequential | first |
| B2 | T2-source, T3 | sequential | second |
"#;

#[test]
fn migration_is_pinned_preserves_history_and_never_grants_approval() {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    let original = repo.dir().join("plan.md");
    fs::write(&original, HISTORICAL).unwrap();
    let tip = commit(&repo.root);
    fs::write(&original, "uncommitted source edits").unwrap();
    let before = git(&repo.root, &["status", "--porcelain"]);
    let preview = repo.run(&["migrate", "demo", "--to", "next"]);
    assert_eq!(preview["phase"], "draftable");
    assert_eq!(preview["carried"], 2);
    assert_eq!(preview["revision"], tip);
    assert_eq!(
        repo.run(&["migrate", "demo", "--to", "next", "--dry-run"]),
        preview
    );
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), before);
    assert!(!repo.root.join(".git/forge-writer.lock").exists());
    repo.fails(
        &["migrate", "demo", "--to", "demo", "--apply"],
        "new destination",
    );
    repo.fails(&["migrate", "demo", "--apply"], "dispatcher checkout");
    let dest = repo.root.with_file_name("new session");
    let path = dest.to_str().unwrap();
    let mut args = [
        "migrate",
        "demo",
        "--to",
        "next",
        "--apply",
        "--worktree",
        path,
        "--revision",
        "stale",
    ];
    repo.fails(&args, "revision mismatch");
    assert!(!dest.exists());
    args[8] = &tip;
    let applied = repo.run(&args);
    let draft = fs::read_to_string(dest.join(".forge/sessions/next/plan.toml")).unwrap();
    assert_eq!(preview["plan"], draft);
    assert_eq!(applied["phase"], "draft");
    let data: toml::Value = toml::from_str(&draft).unwrap();
    assert_eq!(data["migration"]["revision"].as_str(), Some(tip.as_str()));
    assert_eq!(data["migration"]["statuses"]["T1"].as_str(), Some("done"));
    assert_eq!(
        data["migration"]["batches"]["T2-source"].as_str(),
        Some("B2")
    );
    assert_eq!(
        data["migration"]["prior_dependencies"]["T2-source"][0].as_str(),
        Some("T1")
    );
    let context = repo.run(&["-C", path, "context"]);
    assert_eq!(context["phase"], "draft");
    assert_eq!(context["events"], 0);
    assert_eq!(context["tasks"][0]["kind"], "test");
    assert_eq!(context["tasks"][0]["verify"], serde_json::json!(["checks"]));
    assert_eq!(context["tasks"][0]["owns"][1], "docs/forge/next/results.md");
    assert_eq!(context["tasks"][1]["depends"][0], "T2-source");
    assert_eq!(context["tasks"][0]["ready"], false);
    assert_eq!(
        repo.run(&["-C", path, "ready", "next"])["ready"],
        serde_json::json!([])
    );
    repo.fails(
        &["-C", path, "migrate", "demo", "--to", "next", "--apply"],
        "not empty",
    );
    assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]), tip);
    assert_eq!(
        fs::read_to_string(original).unwrap(),
        "uncommitted source edits"
    );
}

#[test]
fn migration_hold_survives_handoff_and_prevents_publication_until_revalidated() {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    fs::write(repo.dir().join("plan.md"), HISTORICAL).unwrap();
    commit(&repo.root);
    git(&repo.root, &["switch", "-qc", "forge/next/session"]);
    let reason = "Wait for the reviewed \"foundation\" handoff";
    let dir = repo.root.join(".forge/sessions/next");
    repo.fails(
        &[
            "migrate", "demo", "--to", "next", "--hold", " \n", "--apply",
        ],
        "hold:",
    );
    assert!(!dir.exists());
    let preview = repo.run(&["migrate", "demo", "--to", "next", "--hold", reason]);
    let applied = repo.run(&[
        "migrate", "demo", "--to", "next", "--hold", reason, "--apply",
    ]);
    assert_eq!(applied["plan"], preview["plan"]);
    let held = repo.run(&["validate", "next"]);
    assert_eq!(held["hold"], reason);
    let ready = repo.run(&["ready", "next"]);
    assert_eq!(ready["hold"], reason);
    assert_eq!(ready["ready"], serde_json::json!([]));
    repo.fails(&["plan", "next"], reason);
    repo.fails(&["claim", "next", "T2-source", "--by", "worker"], "held");
    assert!(!dir.join("events").exists());
    commit(&repo.root);
    git(&repo.root, &["switch", "-q", "forge/demo/session"]);
    let view = repo.run(&["context", "next", "--task", "T2-source"]);
    assert_eq!(view["hold"], reason);
    assert_eq!(view["phase"], "draft");
    assert_eq!(view["tasks"][0]["ready"], false);
    assert_eq!(view["tasks"][0]["reason"], "held");
    assert_eq!(view["events"], 0);

    git(&repo.root, &["switch", "-q", "forge/next/session"]);
    let path = dir.join("plan.toml");
    let mut plan: toml::Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    plan.remove("hold");
    fs::write(path, toml::to_string(&plan).unwrap()).unwrap();
    let revised = repo.run(&["validate", "next"]);
    assert_ne!(revised["digest"], held["digest"]);
    repo.run(&["plan", "next"]);
    repo.fails(
        &[
            "approve",
            "next",
            "--by",
            "owner",
            "--digest",
            held["digest"].as_str().unwrap(),
        ],
        "digest mismatch",
    );
    assert_eq!(repo.run(&["ready", "next"])["ready"], serde_json::json!([]));
}

#[test]
fn legacy_tree_dialect_handles_multiline_files_but_rejects_conflicting_status() {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    let source = repo.dir().join("plan.md");
    let plan = r#"# Project
## Tasks
### T1 — Historical task: verified
Status: completed
- **Status**: completed
Category: docs
Depends on: none
Files: `guide.md`

### T2 - Run checks
**Status:** pending
**Category:** test:unit
- Depends on: T1
- **Files**:
  - `tests/first.rs`
  - `tests/second.rs`
- **Description**: Inspect `a/third.rs` as a reference only.
"#;
    fs::write(&source, plan).unwrap();
    commit(&repo.root);
    git(&repo.root, &["switch", "-qc", "forge/new/session"]);
    repo.run(&[
        "migrate", "demo", "--from", "HEAD", "--to", "new", "--apply",
    ]);
    let current = repo.run(&["context"]);
    assert_eq!(
        current["tasks"][0]["owns"],
        serde_json::json!(["tests/first.rs", "tests/second.rs"])
    );
    assert_eq!(current["total"], 1);
    fs::write(source, plan.replace("Status: completed", "Status: pending")).unwrap();
    commit(&repo.root);
    repo.fails(&["migrate", "demo", "--from", "HEAD"], "ambiguous Status");
}

#[test]
fn migration_inventory_only_counts_immediate_session_directories() {
    let repo = TestRepo::new();
    let sessions = repo.root.join(".forge/sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join(".gitkeep"), "").unwrap();
    fs::write(sessions.join("README.md"), "Session notes").unwrap();
    fs::write(sessions.join("valid-name"), "Still a file").unwrap();
    commit(&repo.root);
    let inventory = ["migrate", "--all", "--from", "HEAD"];
    assert_eq!(repo.run(&inventory)["total"], 0);
    repo.fails(
        &["migrate", "valid-name", "--from", "HEAD"],
        "unknown session",
    );
    for id in ["demo", "invalid.id"] {
        let dir = sessions.join(id).join("nested");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(".gitkeep"), "").unwrap();
    }
    commit(&repo.root);
    let found = repo.run(&inventory);
    assert_eq!(found["total"], 2);
    assert_eq!(
        found["phases"],
        serde_json::json!({"no_plan":1, "incompatible":1})
    );
    assert_eq!(found["sessions"][1]["source"], "invalid.id");
}

#[test]
fn migration_checks_legacy_dispositions_and_supports_tree_only_sources() {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    for (id, plan) in [
        ("demo", HISTORICAL.replacen("pending", "in_progress", 1)),
        ("old", HISTORICAL.replace("pending", "done")),
        (
            "ambiguous",
            HISTORICAL.replace("`README.md`", "`README.md` (read only)"),
        ),
        ("skipped", HISTORICAL.replace("done", "skipped")),
        (
            "broken",
            HISTORICAL.replace("Depends on**: T1", "Depends on**: missing"),
        ),
    ] {
        let dir = repo.root.join(".forge/sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("plan.md"),
            plan.replace("sessions/demo/", &format!("sessions/{id}/")),
        )
        .unwrap();
    }
    commit(&repo.root);
    let inventory = repo.run(&["migrate", "--all", "--from", "HEAD"]);
    assert_eq!(
        inventory["phases"],
        serde_json::json!({"blocked":3,"history_only":1,"incompatible":1})
    );
    assert_eq!(repo.run(&["migrate", "--all"])["total"], 1);
    repo.fails(&["migrate", "demo", "--apply"], "in_progress");
    let requeued = repo.run(&["migrate", "demo", "--requeue"]);
    assert_eq!(requeued["phase"], "draftable");
    assert!(requeued["plan"].as_str().unwrap().contains("in_progress"));
    for id in ["skipped", "ambiguous"] {
        assert_eq!(
            repo.run(&["migrate", id, "--from", "HEAD", "--requeue"])["phase"],
            "blocked"
        );
    }
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
}

#[test]
fn project_install_is_idempotent_and_preflights_every_harness() {
    let repo = TestRepo::new();
    let preview = repo.run(&["install", "--all", "--dry-run"]);
    assert_eq!(preview["adapters"].as_array().unwrap().len(), 86);
    repo.fails(&["install", "--all", "--check"], "missing");
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
    let conflict = repo.root.join(".github/skills/forge-workflow/SKILL.md");
    fs::create_dir_all(conflict.parent().unwrap()).unwrap();
    fs::write(&conflict, "my custom skill").unwrap();
    repo.fails(&["install", "--all"], "conflict");
    assert!(!repo.root.join(".opencode").exists());
    assert_eq!(fs::read_to_string(&conflict).unwrap(), "my custom skill");
    fs::remove_file(conflict).unwrap();
    let nested = repo.root.join("nested");
    fs::create_dir(&nested).unwrap();
    repo.run(&["-C", nested.to_str().unwrap(), "install", "--all"]);
    let mut shared = std::collections::BTreeMap::new();
    for dir in [
        ".agents",
        ".claude",
        ".opencode",
        ".gemini",
        ".github",
        ".cursor",
        ".kiro",
    ] {
        let skill =
            fs::read_to_string(repo.root.join(dir).join("skills/forge-workflow/SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: forge-workflow\n"));
        assert!(!skill.contains("{{binary}}"));
        assert!(!skill.contains(env!("CARGO_BIN_EXE_forge")));
        assert!(skill.contains("forge execute SESSION"));
        let entry = match dir {
            ".opencode" | ".claude" => "commands/forge-execute.md",
            ".gemini" => "commands/forge-execute.toml",
            _ => "skills/forge-execute/SKILL.md",
        };
        for phase in [
            "brainstorm",
            "research",
            "plan",
            "validate",
            "execute",
            "checks",
            "artifact",
            "context",
            "status",
            "diff",
            "abort",
        ] {
            let path = repo.root.join(dir).join(entry.replace("execute", phase));
            let guide = fs::read_to_string(path).unwrap();
            assert!(guide.contains(".forge/workflows/README.md"));
            assert!(guide.contains(&format!("forge {phase}")));
            let body = if dir == ".gemini" {
                let config: toml::Table = toml::from_str(&guide).unwrap();
                let prompt = config["prompt"].as_str().unwrap();
                assert!(prompt.contains("{{args}}"));
                prompt.replace("`{{args}}`", "<input>")
            } else {
                let (header, body) = guide.split_once("\n---\n").unwrap();
                if entry.starts_with("commands/") {
                    assert!(body.contains("$ARGUMENTS"));
                    if phase == "context" && dir == ".claude" {
                        assert!(header.contains("<session-id> [task-id]"));
                    }
                    body.replace("`$ARGUMENTS`", "<input>")
                } else {
                    assert!(header.starts_with(&format!("---\nname: forge-{phase}\n")));
                    assert!(!header.contains("agent:"));
                    assert!(!body.contains("$ARGUMENTS"));
                    body.replace("the arguments supplied by the user", "<input>")
                }
            };
            if phase == "execute" {
                assert!(body.contains("forge execute SESSION --recursive --json"));
                assert!(!body.contains("forge run"));
            }
            if phase == "context" {
                assert!(body.contains("forge context SESSION --task TASK --json"));
                assert!(body.contains("forge context SESSION --json"));
                assert!(body.contains("--since CURSOR"));
                assert!(body.contains("Read-only"));
            }
            if phase == "checks" {
                assert!(body.contains("forge checks SESSION --json"));
                assert!(body.contains("--apply --digest DIGEST"));
            }
            assert_eq!(
                shared.entry(phase).or_insert_with(|| body.clone()),
                &body,
                "{dir}: {phase}"
            );
        }
    }
    let again = repo.run(&["install", "--all"]);
    assert!(!repo.root.join(".github/prompts").exists());
    assert!(
        again["adapters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["state"] == "current")
    );
    repo.run(&["install", "opencode,claude", "codex", "--check"]);
}

#[test]
fn user_install_uses_isolated_home_xdg_and_the_invoked_binary() {
    let repo = TestRepo::new();
    let home = repo.root.with_file_name("test-home");
    let xdg = repo.root.with_file_name("test-xdg");
    let outside = repo.root.parent().unwrap().to_str().unwrap();
    repo.run(&["-C", outside, "install", "--global", "--all"]);
    // Cargo may retain `..` in the build path; current_exe resolves it on Linux.
    let executable = Path::new(env!("CARGO_BIN_EXE_forge"))
        .canonicalize()
        .unwrap();
    for (base, template) in [
        (xdg.join("opencode"), "commands/forge-ENTRY.md"),
        (home.join(".claude"), "commands/forge-ENTRY.md"),
        (home.join(".gemini"), "commands/forge-ENTRY.toml"),
        (home.join(".gemini/config"), "skills/forge-ENTRY/SKILL.md"),
        (home.join(".kiro"), "skills/forge-ENTRY/SKILL.md"),
        (home.join(".cursor"), "skills/forge-ENTRY/SKILL.md"),
        (home.join(".agents"), "skills/forge-ENTRY/SKILL.md"),
        (home.join(".copilot"), "skills/forge-ENTRY/SKILL.md"),
    ] {
        for name in [
            "workflow",
            "brainstorm",
            "research",
            "plan",
            "validate",
            "execute",
            "checks",
            "artifact",
            "context",
            "status",
            "diff",
            "abort",
        ] {
            let path = if name == "workflow" {
                base.join("skills/forge-workflow/SKILL.md")
            } else {
                base.join(template.replace("ENTRY", name))
            };
            let body = fs::read_to_string(&path).unwrap();
            assert!(
                body.contains(executable.to_str().unwrap()),
                "missing executable path in {}",
                path.display()
            );
            if name == "context" {
                assert!(body.contains("forge context SESSION --task TASK --json"));
            }
        }
    }
    assert!(!home.join(".local/bin/forge").exists());
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
}

#[cfg(unix)]
#[test]
fn install_refuses_redirected_directories_and_files() {
    use std::os::unix::fs::symlink;
    let repo = TestRepo::new();
    let outside = repo.root.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, repo.root.join(".agents")).unwrap();
    repo.fails(&["install", "codex"], "not a real directory");
    assert!(!outside.join("skills").exists());
    let skill = repo.root.join(".claude/skills/forge-workflow/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    symlink(outside.join("absent"), skill).unwrap();
    repo.fails(&["install", "claude"], "conflict");
    assert!(!outside.join("absent").exists());
}

#[test]
fn import_is_branch_scoped_and_ignores_non_batch_tables_and_code() {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    fs::write(
        repo.dir().join("plan.md"),
        r#"# Plan
## Tasks
### T4-source: Preserve named task
- **Status**: in_progress
- **Category**: docs
- **Depends on**: none
- **Files**: `example.md`

```markdown
### T9: Ignore this example
- **Status**: done
```

### Decision boundary

## Execution Batches
| Batch | Tasks | Strategy | Notes |
| --- | --- | --- | --- |
| B1 | T4-source | sequential | first |

| Old areas | Count | New responsibility |
| --- | --- | --- |
| Task | 23 | Tool |
"#,
    )
    .unwrap();
    fs::write(
        repo.dir().join("status.md"),
        "## Dispatch\n### Stopped at check\n```\n## Example\n```\n",
    )
    .unwrap();
    let head = commit(&repo.root);
    git(&repo.root, &["switch", "-qc", "forge/other/session"]);
    let other = repo.root.join(".forge/sessions/other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("plan.md"),"# Refers to `demo`\n### T1: Test\nStatus: done\nCategory: test:unit\nFiles: none\nDepends on: none\n\n| Batch | Tasks | Strategy | Worktree |\n|---|---|---|---|\n| 1 | T1 | sequential (manual) | — |\n").unwrap();
    commit(&repo.root);
    fs::write(repo.dir().join("plan.md"), "uncommitted").unwrap();
    let before = git(&repo.root, &["status", "--porcelain"]);
    let context = repo.run(&["context", "demo"]);
    assert_eq!(context["revision"], head);
    assert_eq!(context["total"], 1);
    assert_eq!(context["tasks"][0]["batch"], "B1");
    assert_eq!(context["references"][0], "other");
    assert_eq!(context["counts"]["in_progress"], 1);
    assert_eq!(context["status_heading"], "status.md:2 · Stopped at check");
    let other_task = &repo.run(&["context", "other"])["tasks"][0];
    assert_eq!(other_task["owns"], serde_json::json!([]));
    assert_eq!(other_task["batch"], "1");
    assert_eq!(repo.run(&["validate", "demo"])["phase"], "legacy");
    let blocked = repo.run(&["execute", "demo", "--by", "alice", "--apply"]);
    assert_eq!(blocked["phase"], "legacy");
    assert_eq!(blocked["status"], "blocked");
    assert_eq!(blocked["requests"], serde_json::json!([]));
    assert_eq!(git(&repo.root, &["rev-parse", "forge/demo/session"]), head);
    assert_eq!(repo.run(&["status"])["tasks"], 2);
    repo.fails(&["claim", "other", "T1", "--by", "alice"], "read-only");
    assert_eq!(before, git(&repo.root, &["status", "--porcelain"]));
    fs::remove_file(other.join("plan.md")).unwrap();
    repo.fails(&["init", "other"], "already exists in HEAD");
    fs::write(
        other.join("plan.toml"),
        r#"version = 1
title = "Attempted replacement"
[[task]]
id = "T1"
title = "Test"
kind = "test"
depends = []
owns = ["tests/example.rs"]
verify = ["check"]
"#,
    )
    .unwrap();
    repo.fails(&["plan", "other"], "read-only");
}

#[test]
fn cursor_tracks_local_events_query_and_other_branches() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let view = repo.run(&["context"]);
    let cursor = view["cursor"].as_str().unwrap();
    assert_eq!(repo.run(&["context"]), view);
    assert_eq!(repo.run(&["context", "--since", cursor])["unchanged"], true);
    assert_ne!(
        repo.run(&["context", "--task", "T1", "--since", cursor])["cursor"],
        cursor
    );
    git(&repo.root, &["branch", "forge/second/session"]);
    let after_ref = repo.run(&["context", "--since", cursor]);
    let next = after_ref["cursor"].as_str().unwrap();
    assert_ne!(cursor, next);
    repo.run(&["claim", "demo", "T1", "--by", "alice"]);
    let after_claim = repo.run(&["context", "--since", next]);
    assert_eq!(after_claim["tasks"][0]["progress"]["owner"], "alice");
    assert_ne!(after_claim["cursor"], next);
    assert_eq!(repo.run(&["status"])["phases"]["no_plan"], 1);
    repo.fails(&["validate", "second"], "no plan");
}

#[test]
fn oversized_or_broken_neighbours_do_not_hide_a_valid_plan() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    for (id, bytes) in [
        ("huge", vec![b'a'; 2 * 1024 * 1024 + 1]),
        ("invalid", vec![0xff]),
    ] {
        git(
            &repo.root,
            &["switch", "-qc", &format!("forge/{id}/session")],
        );
        let dir = repo.root.join(".forge/sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plan.md"), bytes).unwrap();
        commit(&repo.root);
    }
    let census = repo.run(&["status"]);
    assert_eq!(census["phases"]["incompatible"], 2);
    assert_eq!(census["phases"]["active"], 1);
    let view = repo.run(&["context", "demo"]);
    assert_eq!(view["total"], 1);
    assert!(view["cursor"].is_null());
    assert!(view["notes"][0].as_str().unwrap().contains("2 unreadable"));
}

#[test]
fn task_checkout_focuses_committed_context_and_preserves_whole_records() {
    let repo = TestRepo::new();
    let dir = repo.dir();
    fs::create_dir_all(&dir).unwrap();
    let mut plan = "# Test\n## Tasks\n".to_string();
    for i in 1..=15 {
        plan.push_str(&format!(
            "### T{i}: Work\nStatus: pending\nCategory: docs\nDepends on: none\nFiles: `{}-file`\n",
            "a".repeat(1500)
        ));
    }
    fs::write(dir.join("plan.md"), plan).unwrap();
    commit(&repo.root);
    git(&repo.root, &["switch", "-qc", "forge/demo/task/T13"]);
    let context = repo.run(&["context"]);
    assert_eq!(context["tasks"][0]["id"], "T13");
    assert_eq!(context["tasks"][0]["owns"][0].as_str().unwrap().len(), 1505);
    let bounded = repo.run(&["context", "demo", "--limit", "15"]);
    assert!(bounded["omitted"].as_u64().unwrap() > 0);
    assert!(bounded.to_string().len() < 12 * 1024);
    assert_eq!(
        repo.run(&["status", "demo"])["tasks"]
            .as_array()
            .unwrap()
            .len(),
        15
    );
}

#[test]
fn inventory_distinguishes_archived_paths_detached_heads_and_orphans() {
    let repo = TestRepo::new();
    for (name, branch) in [
        ("archived/task", "forge/demo/task/T1"),
        ("orphan", "forge/absent/task/T2"),
        ("batch", "forge/sdemo/batch-1-20261217"),
        ("input", "forge/demo/input"),
    ] {
        let path = repo.root.parent().unwrap().join(name);
        git(
            &repo.root,
            &["worktree", "add", "-qb", branch, path.to_str().unwrap()],
        );
    }
    git(
        &repo.root,
        &["worktree", "add", "--detach", "--lock", "../detached"],
    );
    let view = repo.run(&["worktrees"]);
    assert_eq!(view["archived_paths"], 1);
    assert_eq!(
        view["roles"],
        serde_json::json!({"session":1,"task":1,"orphan_task":1,"legacy_batch":1,"input":1,"detached":1})
    );
    assert!(
        view["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["locked"] == true && r["role"] == "detached")
    );
}

#[test]
fn dag_uses_completed_dependencies_and_disjoint_claims() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    let path = repo.dir().join("plan.toml");
    let base = fs::read_to_string(&path).unwrap();
    let task = |id: &str, dep: &str, path: &str| {
        format!(
            r#"
[[task]]
id = "{id}"
title = "Other"
kind = "test"
depends = [{dep}]
owns = ["{path}"]
verify = ["check"]
"#
        )
    };
    for (extra, err) in [
        (task("T2", "\"T2\"", "other"), "cycle"),
        (task("T1", "", "other"), "duplicate"),
        (task("T2", "\"T8\"", "other"), "missing dependency"),
        (task("T2", "", "../escape"), "relative"),
        (task("T2", "", ".forge/sessions/x"), "reserved"),
    ] {
        fs::write(&path, base.clone() + &extra).unwrap();
        repo.fails(&["plan", "demo"], err);
    }
    fs::write(
        path,
        base + &task("T2", "\"T1\"", "two")
            + &task("T3", "", "README.md")
            + &task("T4", "", "four"),
    )
    .unwrap();
    repo.publish();
    repo.run(&["claim", "demo", "T1", "--by", "author"]);
    repo.fails(&["claim", "demo", "T2", "--by", "bob"], "waiting");
    repo.fails(&["claim", "demo", "T3", "--by", "bob"], "held by");
    assert_eq!(
        repo.run(&["ready", "demo"])["ready"],
        serde_json::json!(["T4"])
    );
    repo.run(&["claim", "demo", "T4", "--by", "bob"]);
}

#[test]
fn revision_scoped_evidence_review_merge_and_archive() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let task = repo.checkout();
    assert_eq!(repo.run(&["worktrees"])["roles"]["task"], 1);
    fs::write(task.join("README.md"), "first").unwrap();
    let v1 = commit(&task);
    let submit = ["submit", "demo", "T1", "--by", "author"];
    repo.run(&submit);
    repo.fails(
        &[
            "review",
            "demo",
            "T1",
            "--revision",
            &v1,
            "--by",
            "author",
            "approve",
            "--note",
            "ok",
        ],
        "different reviewer",
    );
    repo.run(&[
        "verify",
        "demo",
        "T1",
        "--revision",
        &v1,
        "--check",
        "docs",
        "pass",
        "--receipt",
        "old",
    ]);
    repo.run(&[
        "review",
        "demo",
        "T1",
        "--revision",
        &v1,
        "--by",
        "peer",
        "changes",
        "--note",
        "more context",
    ]);
    fs::write(task.join("README.md"), "second").unwrap();
    let v2 = commit(&task);
    repo.run(&submit);
    repo.fails(
        &[
            "verify",
            "demo",
            "T1",
            "--revision",
            &v1,
            "--check",
            "docs",
            "pass",
            "--receipt",
            "old",
        ],
        "active submission",
    );
    repo.run(&[
        "review",
        "demo",
        "T1",
        "--revision",
        &v2,
        "--by",
        "peer",
        "approve",
        "--note",
        "checked",
    ]);
    let complete = ["complete", "demo", "T1"];
    repo.fails(&complete, "not integrated");
    git(&repo.root, &["merge", "--ff-only", &v2]);
    repo.fails(&complete, "passing verification");
    repo.run(&[
        "verify",
        "demo",
        "T1",
        "--revision",
        &v2,
        "--check",
        "docs",
        "fail",
        "--receipt",
        "test-2",
    ]);
    repo.fails(&complete, "passing verification");
    repo.run(&[
        "verify",
        "demo",
        "T1",
        "--revision",
        &v2,
        "--check",
        "docs",
        "pass",
        "--receipt",
        "test-3",
    ]);
    repo.run(&complete);
    repo.run(&["archive", "demo"]);
    commit(&repo.root);
    assert_eq!(repo.run(&["status"])["phases"]["archived"], 1);
    let metrics = repo.run(&["analytics", "demo"]);
    assert_eq!(metrics["events"]["submissions"], 2);
    assert_eq!(metrics["events"]["change_requests"], 1);
    assert_eq!(metrics["events"]["failed_checks"], 1);
    assert_eq!(metrics["events"]["checks"], 3);
    assert_eq!(metrics["native"]["statuses"]["done"], 1);
    let context = repo.run(&["context"]);
    let progress = &context["tasks"][0]["progress"];
    assert_eq!(progress["revision"], v2);
    assert_eq!(progress["checks"]["docs"]["receipt"], "test-3");
    assert_eq!(context["approved_by"], "lee");
    repo.fails(&["archive", "demo"], "archived");
    assert!(task.is_dir());
}

#[test]
fn rejects_scope_escape_and_history_rewrites() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let task = repo.checkout();
    fs::write(task.join("unowned"), "no").unwrap();
    commit(&task);
    repo.fails(&["submit", "demo", "T1", "--by", "author"], "does not own");
    let plan = repo.dir().join("plan.toml");
    let raw = fs::read_to_string(&plan).unwrap();
    fs::remove_file(&plan).unwrap();
    repo.fails(&["validate", "demo"], "missing native plan.toml");
    fs::write(&plan, raw.replace("README.md", "unowned")).unwrap();
    repo.fails(&["validate", "demo"], "mismatch");
    fs::write(plan, raw).unwrap();
    let mut files: Vec<_> = fs::read_dir(repo.dir().join("events"))
        .unwrap()
        .map(|r| r.unwrap().path())
        .collect();
    files.sort();
    fs::write(&files[2], b"{}\n").unwrap();
    repo.fails(&["context"], "expected");
    fs::remove_file(&files[1]).unwrap();
    repo.fails(&["context"], "removed or rewritten");
}

#[test]
fn disjoint_dispatch_matches_next_and_survives_cross_checkout_handoffs() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    let path = repo.dir().join("plan.toml");
    let plan = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        format!(
            r#"{plan}
[[task]]
id="overlap"
title="Later"
kind="docs"
depends=[]
owns=["README.md"]
verify=["docs"]

[[task]]
id="independent"
title="Separate"
kind="docs"
depends=[]
owns=["notes.md"]
verify=["docs"]
"#
        ),
    )
    .unwrap();
    fs::write(repo.root.join(".forge/repo-id"), "demo-id\n").unwrap();
    repo.publish();
    let home = repo.root.with_file_name("test-home");
    let doctor = repo.run(&["doctor"]);
    assert_eq!(doctor["repository"]["repo_id"], "demo-id");
    let next = repo.run(&["next"]);
    assert_eq!(next["parallel"], serde_json::json!(["T1", "independent"]));
    let preview = repo.run(&["dispatch", "demo"]);
    assert_eq!(preview["tasks"].as_array().unwrap().len(), 2);
    assert!(!home.exists());
    fs::write(repo.root.join("unrelated"), "in progress").unwrap();
    let apply = ["dispatch", "demo", "--by", "worker", "--apply"];
    repo.fails(&apply, "dirty");
    fs::remove_file(repo.root.join("unrelated")).unwrap();
    assert!(!home.exists());
    fs::create_dir_all(home.join(".forge/worktrees/demo-id")).unwrap();
    let marker = home.join(".forge/worktrees/demo-id/.forge-repository.md");
    fs::write(&marker, "other repo").unwrap();
    repo.fails(&apply, "marker mismatch");
    assert_eq!(repo.run(&["doctor"])["ok"], false);
    fs::remove_file(marker).unwrap();
    let dispatched = repo.run(&apply);
    assert_eq!(dispatched["tasks"], preview["tasks"]);
    assert_eq!(repo.run(&["next"])["action"], "commit_or_reconcile");
    commit(&repo.root);
    let path = dispatched["tasks"][0]["path"].as_str().unwrap();
    let handoff = repo.run(&["-C", path, "next"]);
    assert_eq!(handoff["action"], "implement");
    assert_eq!(
        handoff["tasks"][0]["task"]["owns"],
        serde_json::json!(["README.md"])
    );
    assert_eq!(handoff["tasks"][0]["worktree"], path);
    repo.fails(
        &["handoff", "demo", "T1", "--role", "reviewer"],
        "unavailable",
    );
    assert_eq!(repo.run(&["reconcile"])["ok"], true);
    let metrics = repo.run(&["analytics"]);
    assert_eq!(metrics["events"]["peak_claims"], 2);
    assert_eq!(metrics["legacy"]["tasks"], 0);
    fs::write(Path::new(path).join("unowned"), "changed").unwrap();
    assert_eq!(repo.run(&["reconcile"])["ok"], false);
    assert_eq!(repo.run(&["-C", path, "next"])["action"], "reconcile");
    commit(Path::new(path));
    assert_eq!(
        repo.run(&["next", "demo", "--task", "T1"])["action"],
        "reconcile"
    );
    repo.fails(
        &[
            "release", "demo", "T1", "--by", "worker", "--reason", "lost",
        ],
        "still exists",
    );
}

#[test]
fn recovery_and_terminal_abort_are_replayed_without_deleting_work() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    repo.run(&["claim", "demo", "T1", "--by", "alice"]);
    commit(&repo.root);
    assert!(
        repo.run(&["reconcile"])["findings"]["T1"]
            .as_str()
            .unwrap()
            .contains("without task branch")
    );
    repo.fails(
        &["release", "demo", "T1", "--by", "bob", "--reason", "lost"],
        "owner",
    );
    repo.run(&["release", "demo", "T1", "--by", "lee", "--reason", "lost"]);
    assert_eq!(repo.run(&["ready", "demo"])["ready"][0], "T1");
    let task = repo.checkout();
    fs::write(task.join("README.md"), "unfinished").unwrap();
    repo.run(&["pause", "demo", "--by", "lee", "--reason", "missing API"]);
    commit(&repo.root);
    assert_eq!(repo.run(&["next"])["phase"], "paused");
    repo.fails(&["dispatch", "demo"], "missing API");
    repo.run(&["resume", "demo", "--by", "lee", "--reason", "API landed"]);
    repo.run(&["abort", "demo", "--by", "lee", "--reason", "cancelled"]);
    commit(&repo.root);
    assert_eq!(
        repo.run(&["-C", task.to_str().unwrap(), "context"])["phase"],
        "aborted"
    );
    repo.fails(
        &["resume", "demo", "--by", "lee", "--reason", "retry"],
        "aborted",
    );
    assert_eq!(
        fs::read_to_string(task.join("README.md")).unwrap(),
        "unfinished"
    );
}

#[test]
fn historic_evidence_is_digest_checked_on_replay_but_not_accepted_as_new_input() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let work = repo.checkout();
    fs::write(work.join("README.md"), "result").unwrap();
    let rev = commit(&work);
    repo.run(&["submit", "demo", "T1", "--by", "author"]);
    commit(&repo.root);
    // Historical object keys need not be alphabetical. Both ordering and
    // contents are part of the stored digest.
    let evidence = format!(
        r#"{{"revision":"{rev}","check":"docs","receipt":{{"run":"42","artifact":"log"}}}}"#
    );
    let file = repo.root.with_file_name("history.json");
    fs::write(&file, &evidence).unwrap();
    let verify = [
        "verify",
        "demo",
        "T1",
        "pass",
        "--revision",
        &rev,
        "--check",
        "docs",
    ];
    let mut args = verify.to_vec();
    args.extend(["--receipt-file", file.to_str().unwrap()]);
    repo.fails(&args, "receipt:");
    let state = repo.run(&["status", "demo"]);
    let reference = format!(
        "forge-envelope:blake3:{}",
        blake3::hash(evidence.as_bytes())
    );
    let event = serde_json::json!({
        "version":1,"session":"demo","plan":state["digest"],"sequence":5,
        "previous":state["last_event"],
        "action":{"type":"verified","task":"T1","revision":rev,"check":"docs","outcome":"pass",
                  "receipt":reference,"evidence":serde_json::from_str::<Value>(&evidence).unwrap()}
    });
    let write = |raw: String| {
        let name = format!("00000005-{}.json", blake3::hash(raw.as_bytes()));
        let path = repo.dir().join("events").join(name);
        fs::write(&path, raw).unwrap();
        path
    };
    let path = write(format!("{event}\n"));
    let status = repo.run(&["status", "demo"]);
    assert_eq!(
        status["tasks"][0]["progress"]["checks"]["docs"]["receipt"],
        reference
    );
    fs::remove_file(path).unwrap();
    write(format!("{event}\n").replace("\"log\"", "\"changed\""));
    repo.fails(&["status", "demo"], "receipt digest mismatch");
}

fn reviewed_task(repo: &TestRepo) -> (PathBuf, String) {
    repo.run(&["init", "demo"]);
    let plan = repo.dir().join("plan.toml");
    let raw = fs::read_to_string(&plan)
        .unwrap()
        .replace("[\"docs\"]", "[\"lint\"]");
    fs::write(plan, raw).unwrap();
    repo.publish();
    let result = repo.run(&["dispatch", "demo", "--by", "alice", "--apply"]);
    let path = PathBuf::from(result["tasks"][0]["path"].as_str().unwrap());
    commit(&repo.root);
    fs::write(path.join("README.md"), "ready").unwrap();
    let rev = commit(&path);
    repo.run(&["submit", "demo", "T1", "--by", "alice"]);
    commit(&repo.root);
    let review = repo.run(&["handoff", "demo", "T1", "--role", "reviewer"]);
    assert_eq!(review["tasks"][0]["revision"], rev);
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
    repo.fails(&["integrate", "demo", "T1"], "missing passing verification");
    let file = repo.root.with_file_name("receipt.json");
    let args = [
        "verify",
        "demo",
        "T1",
        "pass",
        "--revision",
        &rev,
        "--check",
        "lint",
        "--receipt-file",
        file.to_str().unwrap(),
    ];
    let mut envelope =
        serde_json::json!({"revision":rev,"check":"lint","outcome":"fail","receipt":"run-42"});
    fs::write(&file, envelope.to_string()).unwrap();
    repo.fails(&args, "outcome mismatch");
    envelope["outcome"] = "pass".into();
    envelope["check"] = "other".into();
    fs::write(&file, envelope.to_string()).unwrap();
    repo.fails(&args, "check or outcome mismatch");
    envelope["check"] = "lint".into();
    envelope["revision"] = "0".repeat(40).into();
    fs::write(&file, envelope.to_string()).unwrap();
    repo.fails(&args, "revision");
    envelope["revision"] = rev.clone().into();
    envelope["receipt"] = " ".into();
    fs::write(&file, envelope.to_string()).unwrap();
    repo.fails(&args, "single-line text");
    envelope["receipt"] = "run-42".into();
    fs::write(&file, envelope.to_string()).unwrap();
    repo.run(&args);
    commit(&repo.root);
    (path, rev)
}

#[test]
fn integration_is_pinned_and_retirement_preserves_completed_work() {
    let repo = TestRepo::new();
    let (path, rev) = reviewed_task(&repo);
    let preview = repo.run(&["integrate", "demo", "T1"]);
    assert_eq!(preview["integrated"], false);
    assert!(!repo.root.join("README.md").exists());
    repo.fails(
        &["integrate", "demo", "T1", "--revision", "stale", "--apply"],
        "revision mismatch",
    );
    let merged = repo.run(&["integrate", "demo", "T1", "--revision", &rev, "--apply"]);
    assert_eq!(merged["tree"], preview["tree"]);
    assert_eq!(repo.run(&["next"])["action"], "complete");
    let other = repo.root.with_file_name("unrelated-checkout");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            other.to_str().unwrap(),
            "HEAD^1",
        ],
    );
    assert_eq!(
        repo.run(&["-C", other.to_str().unwrap(), "next", "demo"])["action"],
        "complete"
    );
    repo.run(&["complete", "demo", "T1"]);
    repo.run(&["archive", "demo"]);
    let pinned = commit(&repo.root);
    let report = repo.run(&["report"]);
    assert_eq!(report["tasks"][0]["missing"], serde_json::json!([]));
    assert_eq!(
        report["tasks"][0]["progress"]["checks"]["lint"]["structured"],
        true
    );
    assert!(report["markdown"].as_str().unwrap().contains(&rev));
    let moves = repo.run(&["retire", "demo"]);
    let to = Path::new(moves["moves"][0][1].as_str().unwrap());
    assert!(path.exists() && !to.exists());
    repo.run(&["retire", "demo", "--apply"]);
    assert!(!path.exists());
    assert_eq!(git(to, &["rev-parse", "HEAD"]), rev);
    assert_eq!(
        repo.run(&["retire", "demo", "--apply"])["moves"],
        serde_json::json!([])
    );

    git(&repo.root, &["switch", "-qc", "forge/consumer/session"]);
    repo.run(&["init", "consumer"]);
    let file = repo.root.join(".forge/sessions/consumer/plan.toml");
    let raw = fs::read_to_string(&file).unwrap();
    let gated = format!("{raw}\n[[gate]]\nsession=\"demo\"\ntask=\"T1\"\nrevision=\"{pinned}\"\n");
    fs::write(&file, gated.replace(&pinned, &rev)).unwrap();
    assert_eq!(repo.run(&["gate"])["satisfied"], false);
    repo.fails(&["plan", "consumer"], "demo / T1");
    let task_gate = gated.replace("[[gate]]", "[[task.gate]]");
    fs::write(&file, task_gate.replace(&pinned, &rev)).unwrap();
    assert!(repo.run(&["gate"])["task_blockers"]["T1"].is_string());
    fs::write(&file, &task_gate).unwrap();
    assert_eq!(repo.run(&["gate"])["satisfied"], true);
    fs::write(&file, gated).unwrap();
    assert_eq!(repo.run(&["gate"])["satisfied"], true);
    repo.run(&["plan", "consumer"]);
}

#[test]
fn reattach_recovers_the_exact_committed_task_branch() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let path = repo.checkout();
    commit(&repo.root);
    fs::write(path.join("README.md"), "preserved").unwrap();
    let rev = commit(&path);
    git(&repo.root, &["worktree", "remove", path.to_str().unwrap()]);
    let next = repo.run(&["next"]);
    assert_eq!(next["action"], "reattach");
    repo.fails(&["worktree", "demo", "T1"], "--reattach");
    let recovered = repo.run(&["worktree", "demo", "T1", "--reattach"]);
    assert_eq!(recovered["path"], next["tasks"][0]["proposed_path"]);
    let path = Path::new(recovered["path"].as_str().unwrap());
    assert_eq!(git(path, &["rev-parse", "HEAD"]), rev);
    assert_eq!(repo.run(&["next"])["action"], "submit");
}

#[test]
fn integration_preflight_detects_conflicts_without_touching_the_checkout() {
    let repo = TestRepo::new();
    let (task, rev) = reviewed_task(&repo);
    fs::write(repo.root.join("README.md"), "concurrent edit").unwrap();
    let head = commit(&repo.root);
    repo.fails(
        &["integrate", "demo", "T1", "--revision", &rev, "--apply"],
        "merge conflict",
    );
    assert_eq!(git(&repo.root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
    fs::write(task.join("README.md"), "changed again").unwrap();
    commit(&task);
    repo.fails(&["integrate", "demo", "T1"], "has moved");
    assert_eq!(repo.run(&["next"])["action"], "submit");
}

#[test]
fn optional_ticket_skill_and_provider_neutral_coverage_are_local() {
    let repo = TestRepo::new();
    let preview = repo.run(&["install", "--all", "--tickets", "--dry-run"]);
    assert_eq!(preview["adapters"].as_array().unwrap().len(), 93);
    assert_eq!(
        preview["adapters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["path"].as_str().unwrap().contains("forge-tickets"))
            .count(),
        7
    );
    assert!(!repo.root.join(".opencode").exists());
    repo.run(&["install", "--tickets", "codex"]);
    let skill = repo.root.join(".agents/skills/forge-tickets/SKILL.md");
    assert!(
        fs::read_to_string(&skill)
            .unwrap()
            .contains("name: forge-tickets")
    );
    fs::write(&skill, "custom").unwrap();
    repo.fails(&["install", "--tickets", "codex"], "conflict");
    assert_eq!(fs::read_to_string(skill).unwrap(), "custom");
    repo.run(&["init", "demo"]);
    let path = repo.dir().join("plan.toml");
    let native = r#"version=1
title="Track acceptance"
criteria=["github:org/repo#42/C1","linear:ENG-4/C2"]
[[task]]
id="code"
title="Implement"
kind="implementation"
owns=["src/lib.rs"]
depends=[]
issues=["github:org/repo#42"]
criteria=["github:org/repo#42/C1"]
verify=["build"]
[[task]]
id="proof"
title="Verify"
kind="test"
depends=["code"]
issues=["linear:ENG-4"]
criteria=["linear:ENG-4/C2"]
owns=["tests/check.rs"]
verify=["checks"]
"#;
    fs::write(&path, native.replace("depends=[\"code\"]", "depends=[]")).unwrap();
    repo.fails(&["plan", "demo"], "missing paired test");
    fs::write(
        &path,
        native.replace("criteria=[\"linear:ENG-4/C2\"]", "criteria=[]"),
    )
    .unwrap();
    repo.fails(&["validate", "demo"], "uncovered criterion");
    fs::write(&path, native.replace("linear:ENG-4", "https://example.org")).unwrap();
    repo.fails(&["validate", "demo"], "invalid issue");
    fs::write(&path, native).unwrap();
    repo.publish();
    let next = repo.run(&["next"]);
    assert_eq!(
        next["tasks"][0]["task"]["criteria"][0],
        "github:org/repo#42/C1"
    );
    assert_eq!(repo.run(&["analytics"])["native"]["longest_chain"], 2);
}

#[test]
fn a_bare_repository_keeps_its_first_checkout_as_the_primary() {
    let origin = TestRepo::new();
    let bare = origin.root.with_file_name("bare.git");
    git(
        &origin.root,
        &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
    );
    // Git lists linked checkouts by path: this one comes after FORGE's own
    // below `test-home` and after `another`.
    let root = origin.root.with_file_name("work");
    git(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            root.to_str().unwrap(),
            "forge/demo/session",
        ],
    );
    let repo = TestRepo {
        root,
        _tmp: origin._tmp,
    };
    fs::create_dir_all(repo.dir()).unwrap();
    let task = |id: &str| {
        format!(
            "[[task]]\nid = \"{id}\"\ntitle = \"{id}\"\nkind = \"docs\"\nowns = [\"{id}\"]\ndepends = []\nverify = [\"docs\"]\n"
        )
    };
    fs::write(
        repo.dir().join("plan.toml"),
        format!("version = 1\ntitle = \"P\"\n{}{}", task("T1"), task("T2")),
    )
    .unwrap();
    repo.publish();
    for id in ["T1", "T2"] {
        repo.run(&["claim", "demo", id, "--by", "author"]);
        commit(&repo.root);
        repo.run(&["worktree", "demo", id]);
        let doctor = repo.run(&["doctor"]);
        assert_eq!(doctor["ok"], true, "{doctor}");
        assert_eq!(
            doctor["repository"]["primary"],
            repo.root.to_str().unwrap(),
            "{doctor}"
        );
        if id == "T1" {
            let another = repo.root.with_file_name("another");
            let path = another.to_str().unwrap();
            git(&bare, &["worktree", "add", "-q", "--detach", path]);
        }
    }
}

#[test]
fn split_to_an_explicit_path_needs_no_namespace() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    // Something else occupies the place for managed checkouts.
    let root = repo.run(&["doctor"])["repository"]["root"].clone();
    fs::create_dir_all(Path::new(root.as_str().unwrap()).join("other")).unwrap();
    let split = ["task", "split", "demo", "T1", "--into", "child"];
    repo.fails(&split, "occupied namespace");
    let path = repo.root.with_file_name("child");
    let to = ["--worktree", path.to_str().unwrap()];
    let apply = ["--by", "author", "--apply"];
    repo.run(&[&split[..], &to, &apply].concat());
    assert!(path.join(".forge/sessions/child/plan.toml").is_file());
}

#[test]
fn a_file_that_a_crash_left_between_the_events_is_no_event() {
    let repo = TestRepo::new();
    repo.run(&["init", "demo"]);
    repo.publish();
    let before = repo.run(&["next"]);
    fs::write(repo.dir().join("events/.forge-a1b2c3.tmp"), "{").unwrap();
    assert_eq!(repo.run(&["status"])["phases"]["active"], 1);
    commit(&repo.root);
    let after = repo.run(&["next"]);
    assert_eq!(after["action"], before["action"]);
    assert_eq!(after["tasks"][0]["action"], "dispatch");
    assert_eq!(repo.run(&["status"])["phases"]["active"], 1);
}

#[test]
fn a_recursive_wave_names_the_session_of_a_conflict() {
    let repo = TestRepo::new();
    let base = git(&repo.root, &["rev-parse", "HEAD"]);
    repo.run(&["init", "demo"]);
    repo.publish();
    let other = repo.root.with_file_name("other");
    let add = ["worktree", "add", "-q", "-b", "forge/other/session"];
    git(
        &repo.root,
        &[&add[..], &[other.to_str().unwrap(), &base]].concat(),
    );
    let run = |args: &[&str]| repo.run(&[&["-C", other.to_str().unwrap()], args].concat());
    run(&["init", "other"]);
    let digest = run(&["validate", "other"])["digest"].clone();
    run(&["plan", "other"]);
    let digest = digest.as_str().unwrap();
    run(&["approve", "other", "--by", "lee", "--digest", digest]);
    commit(&other);
    // No session is the root, so both start from the top. Both own README.md.
    let plain = repo.root.with_file_name("plain");
    let add = ["worktree", "add", "-q", "--detach", plain.to_str().unwrap()];
    git(&repo.root, &add);
    let next = repo.run(&["-C", plain.to_str().unwrap(), "next", "--recursive"]);
    assert_eq!(next["parallel"], serde_json::json!(["demo/T1"]));
    assert_eq!(
        next["blockers"]["other"],
        "T1: conflicts with selected demo/T1"
    );
}
