use super::{TestRepo, commit, git};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[path = "checks.rs"]
mod checks;
#[path = "constitution.rs"]
mod constitution;
#[path = "markdown.rs"]
mod markdown;
#[cfg(unix)]
#[path = "plugins.rs"]
mod plugins;
#[path = "review.rs"]
mod review;
#[cfg(unix)]
#[path = "secrets.rs"]
mod secrets;
#[path = "usage.rs"]
mod usage;

const PLAN: &str = r#"version = 1
title = "Document software"
[[task]]
id = "T1"
title = "Update usage"
kind = "docs"
owns = ["README.md"]
depends = []
verify = ["docs"]
"#;

struct Driver {
    repo: TestRepo,
    args: Vec<String>,
}

impl Driver {
    fn new(parallel: &str, config: Option<&str>) -> Self {
        let repo = TestRepo::new();
        let mut args: Vec<String> = [
            "execute",
            "demo",
            "--recursive",
            "--parallel",
            parallel,
            "--by",
            "author",
            "--apply",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        if let Some(raw) = config {
            let file = repo.root.with_file_name("config.toml");
            fs::write(&file, raw).unwrap();
            args.extend(["--config".into(), file.to_str().unwrap().into()]);
        }
        Self { repo, args }
    }

    fn run(&self) -> Value {
        self.repo
            .run(&self.args.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn reply(&self, req: &Value, mut result: Value, error: Option<&str>) -> Value {
        result["request_id"] = req["request_id"].clone();
        let path = self.repo.root.with_file_name("reply.json");
        fs::write(&path, result.to_string()).unwrap();
        let mut args: Vec<_> = self.args.iter().map(String::as_str).collect();
        args.extend(["--reply", path.to_str().unwrap()]);
        if let Some(error) = error {
            self.repo.fails(&args, error);
            Value::Null
        } else {
            self.repo.run(&args)
        }
    }

    fn start(&self, raw: &str) -> Value {
        fs::create_dir_all(self.repo.dir()).unwrap();
        fs::write(self.repo.dir().join("plan.toml"), raw).unwrap();
        self.repo.publish();
        self.run()
    }

    fn implement(&self, req: &Value, content: &str) -> Value {
        assert_eq!(req["request"], "implement");
        let file =
            Path::new(req["worktree"].as_str().unwrap()).join(req["owns"][0].as_str().unwrap());
        fs::write(file, content).unwrap();
        self.reply(req, json!({"result":"implemented"}), None)
    }

    fn review(&self, req: &Value, decision: &str) -> Value {
        assert_eq!(req["request"], "review");
        self.reply(req, json!({"result":"reviewed","decision":decision,"by":"reviewer","note":"check examples"}), None)
    }
}

#[test]
fn execute_requires_separate_planning_publication_and_committed_approval() {
    let d = Driver::new("1", None);
    let pre = d.repo.run(&["execute", "demo"]);
    assert_eq!(pre["status"], "preview");
    assert_eq!(d.run()["phase"], "no_plan");
    assert!(!d.repo.dir().exists());
    d.repo.run(&["session", "add", "demo", "--apply"]);
    let head = commit(&d.repo.root);
    let draft = d.run();
    assert_eq!(draft["status"], "blocked");
    assert_eq!(draft["requests"], json!([]));
    let digest = d.repo.run(&["validate", "demo"])["digest"].clone();
    for reply in [
        json!({"result":"planned","plan":PLAN}),
        json!({"result":"approved","by":"operator","digest":digest}),
    ] {
        d.reply(&json!({"request_id":"old"}), reply, Some("unknown variant"));
    }
    assert_eq!(git(&d.repo.root, &["rev-parse", "HEAD"]), head);
    d.repo.run(&["plan", "demo"]);
    commit(&d.repo.root);
    assert_eq!(d.run()["phase"], "awaiting_approval");
    d.repo.run(&[
        "approve",
        "demo",
        "--by",
        "operator",
        "--digest",
        digest.as_str().unwrap(),
    ]);
    assert_eq!(d.run()["status"], "blocked");
    commit(&d.repo.root);
    assert_eq!(d.run()["requests"][0]["request"], "implement");
}

#[test]
fn execute_to_archive_uses_actual_checks_and_revision_bound_review() {
    let d = Driver::new(
        "1",
        Some("[checks]\ndocs = ['git','grep','-q','usage','--','README.md']"),
    );
    let start = d.start(PLAN);
    let first = &start["requests"][0];
    assert_eq!(first, &d.run()["requests"][0]);
    let failed = d.implement(first, "bad");
    let fix = &failed["requests"][0];
    assert_eq!(fix["checks"]["docs"]["outcome"], "fail");
    assert_eq!(d.run()["steps"], json!([]));
    let submitted = d.implement(fix, "usage");
    let request = &submitted["requests"][0];
    assert_eq!(request["checks"]["docs"]["outcome"], "pass");
    assert_ne!(request["revision"], fix["revision"]);
    d.reply(
        request,
        json!({"result":"reviewed","decision":"approve","by":"author","note":"ok"}),
        Some("different reviewer"),
    );
    let rejected = d.review(request, "changes");
    assert_eq!(
        rejected["requests"][0]["changes_requested"],
        "check examples"
    );
    let next = d.implement(&rejected["requests"][0], "usage examples");
    d.reply(
        request,
        json!({"result":"reviewed","decision":"approve","by":"bob","note":"stale"}),
        Some("stale"),
    );
    let done = d.review(&next["requests"][0], "approve");
    assert_eq!(done["status"], "done");
    assert_eq!(done["phase"], "archived");
    assert_eq!(
        fs::read_to_string(d.repo.root.join("README.md")).unwrap(),
        "usage examples"
    );
    assert_eq!(git(&d.repo.root, &["status", "--porcelain"]), "");
    let tip = git(&d.repo.root, &["rev-parse", "HEAD"]);
    assert_eq!(d.run()["steps"], json!([]));
    assert_eq!(git(&d.repo.root, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn parallel_replies_survive_sibling_commits_and_unblock_dependent_work() {
    let d = Driver::new("2", None);
    let raw = format!(
        r#"{PLAN}
[[task]]
id = "T2"
title = "Example"
kind = "docs"
owns = ["EXAMPLE"]
depends = []
verify = ["docs"]
[[task]]
id = "T3"
title = "Index"
kind = "docs"
owns = ["INDEX"]
depends = ["T2"]
verify = ["docs"]
"#
    );
    let start = d.start(&raw);
    assert_eq!(start["requests"].as_array().unwrap().len(), 2);
    assert_eq!(d.run()["steps"], json!([]));
    let second = d.implement(&start["requests"][1], "example");
    let request = &second["requests"][1];
    assert_eq!(request["request"], "verify");
    assert_eq!(request["check"], "docs");
    d.reply(
        request,
        json!({"result":"verified","outcome":"pass","receipt":" "}),
        Some("single-line text"),
    );
    let verified = d.reply(
        request,
        json!({"result":"verified","outcome":"pass","receipt":"external-run-7"}),
        None,
    );
    let more = d.review(&verified["requests"][1], "approve");
    assert_eq!(more["requests"][1]["task"], "T3");
    assert_eq!(more["requests"][0], start["requests"][0]);
    let t3 = Path::new(more["requests"][1]["worktree"].as_str().unwrap());
    assert_eq!(fs::read_to_string(t3.join("EXAMPLE")).unwrap(), "example");
    let first = d.implement(&start["requests"][0], "usage");
    assert_eq!(first["requests"][0]["request"], "verify");
    d.reply(
        &start["requests"][0],
        json!({"result":"implemented"}),
        Some("stale"),
    );
}

#[test]
fn split_validates_scope_before_writes_and_proves_the_child_on_return() {
    let d = Driver::new(
        "1",
        Some("[checks]\ndocs = ['git','diff','--check','HEAD']"),
    );
    let start = d.start(PLAN);
    let req = &start["requests"][0];
    let mut split = json!({"result":"split","child":"sub","tasks":[
        {"id":"D1","title":"Child docs","kind":"docs","owns":["outside"],"verify":["docs"],"depends":[]}
    ]});
    d.reply(req, split.clone(), Some("outside delegated scope"));
    assert_eq!(
        git(&d.repo.root, &["branch", "--list", "forge/sub/session"]),
        ""
    );
    split["tasks"][0]["owns"][0] = json!("README.md");
    let next = d.reply(req, split, None);
    assert_eq!(next["status"], "blocked");
    assert!(next["blockers"]["sub"].as_str().unwrap().contains("draft"));
    let trees = d.repo.run(&["worktrees"]);
    let sub = trees["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tree| tree["branch"] == "forge/sub/session")
        .unwrap();
    let dispatcher = Path::new(sub["path"].as_str().unwrap());
    let digest = d.repo.at(dispatcher, &["validate", "sub"])["digest"].clone();
    d.repo.at(dispatcher, &["plan", "sub"]);
    d.repo.at(
        dispatcher,
        &[
            "approve",
            "sub",
            "--by",
            "operator",
            "--digest",
            digest.as_str().unwrap(),
        ],
    );
    commit(dispatcher);
    let child = d.run();
    assert_eq!(child["requests"][0]["task"], "D1");
    d.repo
        .run(&["pause", "demo", "--by", "operator", "--reason", "wait"]);
    commit(&d.repo.root);
    assert_eq!(d.run()["status"], "blocked");
    d.reply(
        &child["requests"][0],
        json!({"result":"implemented"}),
        Some("stale"),
    );
    d.repo
        .run(&["resume", "demo", "--by", "operator", "--reason", "ready"]);
    commit(&d.repo.root);
    let submitted = d.implement(&d.run()["requests"][0], "child docs");
    let result = d.review(&submitted["requests"][0], "approve");
    assert_eq!(result["status"], "done");
    assert_eq!(
        fs::read_to_string(d.repo.root.join("README.md")).unwrap(),
        "child docs"
    );
    let tree = d.repo.run(&["tree", "demo"]);
    assert_eq!(tree["totals"]["accepted"], 1);
    assert_eq!(tree["totals"]["leaves"], 1);
}

#[test]
fn no_unowned_commits_dirty_dispatchers_or_cross_actor_takeovers() {
    let d = Driver::new("1", None);
    let start = d.start(PLAN);
    let req = &start["requests"][0];
    let path = Path::new(req["worktree"].as_str().unwrap());
    let other = d.repo.run(&[
        "execute",
        "demo",
        "--by",
        "other",
        "--apply",
        "--parallel",
        "1",
    ]);
    assert_eq!(other["status"], "blocked");
    fs::write(path.join("outside"), "keep").unwrap();
    d.reply(req, json!({"result":"implemented"}), Some("does not own"));
    assert_eq!(git(path, &["rev-parse", "HEAD"]), req["revision"]);
    fs::write(d.repo.root.join("unrelated"), "keep").unwrap();
    assert_eq!(d.run()["status"], "blocked");
    assert_eq!(
        git(&d.repo.root, &["status", "--porcelain"]),
        "?? unrelated"
    );
    assert_eq!(fs::read_to_string(path.join("outside")).unwrap(), "keep");
}

#[test]
fn changed_checkout_during_a_check_cannot_produce_a_receipt() {
    let d = Driver::new("1", Some("[checks]\ndocs = ['git','checkout','--detach']"));
    let start = d.start(PLAN);
    let req = &start["requests"][0];
    fs::write(
        Path::new(req["worktree"].as_str().unwrap()).join("README.md"),
        "result",
    )
    .unwrap();
    d.reply(req, json!({"result":"implemented"}), Some("discarded"));
    let status = d.repo.run(&["status", "demo"]);
    assert_eq!(status["tasks"][0]["progress"]["checks"], json!({}));
}

#[test]
fn executable_harness_configuration_is_rejected_before_writes() {
    let d = Driver::new("1", Some("harness = ['git','branch','unexpected']"));
    let args: Vec<_> = d.args.iter().map(String::as_str).collect();
    d.repo.fails(&args, "unknown field `harness`");
    assert_eq!(git(&d.repo.root, &["branch", "--list", "unexpected"]), "");
    assert!(!d.repo.dir().exists());
}

#[test]
fn invalid_batch_cannot_consume_the_first_reply() {
    let d = Driver::new("2", None);
    let start = d.start(PLAN);
    let req = &start["requests"][0];
    let work = Path::new(req["worktree"].as_str().unwrap());
    fs::write(work.join("README.md"), "work in progress").unwrap();
    let path = d.repo.root.with_file_name("batch.json");
    let mut args: Vec<_> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", path.to_str().unwrap()]);
    let good = json!({"request_id":req["request_id"],"result":"implemented"});
    let stale = json!({"request_id":"stale","result":"implemented"});
    for (other, reason) in [(&good, "duplicate"), (&stale, "stale")] {
        fs::write(&path, json!([good, other]).to_string()).unwrap();
        d.repo.fails(&args, reason);
        assert_eq!(git(work, &["rev-parse", "HEAD"]), req["revision"]);
        assert_eq!(d.run()["requests"][0], *req);
    }
}

#[test]
fn conflicting_integration_returns_both_pins_without_starting_a_merge() {
    let d = Driver::new(
        "1",
        Some("[checks]\ndocs = ['git','diff','--check','HEAD']"),
    );
    let start = d.start(PLAN);
    let submitted = d.implement(&start["requests"][0], "worker");
    fs::write(d.repo.root.join("README.md"), "dispatcher").unwrap();
    commit(&d.repo.root);
    let result = d.review(&submitted["requests"][0], "approve");
    let conflict = &result["requests"][0];
    assert_eq!(conflict["request"], "resolve");
    assert_eq!(conflict["revision"], submitted["requests"][0]["revision"]);
    assert_eq!(
        conflict["dispatcher_revision"],
        git(&d.repo.root, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        fs::read_to_string(d.repo.root.join("README.md")).unwrap(),
        "dispatcher"
    );
    assert_eq!(git(&d.repo.root, &["status", "--porcelain"]), "");
    assert!(!d.repo.root.join(".git/MERGE_HEAD").exists());
    assert_eq!(d.run()["requests"][0], *conflict);
}

#[cfg(unix)]
#[test]
fn tickets_include_a_finished_child_without_a_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let hook = tempfile::tempdir().unwrap();
    let script = hook.path().join("sync");
    let log = hook.path().join("log");
    fs::write(&script, format!("#!/bin/sh\ncat > '{}'\n", log.display())).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!("tickets = ['{}']", script.display());
    let d = Driver::new("1", Some(&config));
    d.start(&format!("{PLAN}issues = [\"APP-7\"]\n"));
    let child = d.repo.delegate(&d.repo.root, "demo", "sub");
    let issues = || -> Value {
        let raw = fs::read_to_string(&log).unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()["issues"]["APP-7"].clone()
    };
    let verify = d.implement(&d.run()["requests"][0], "child docs");
    let pass = json!({"result":"verified","outcome":"pass","receipt":"run-1"});
    let review = d.reply(&verify["requests"][0], pass, None);
    let done = d.review(&review["requests"][0], "approve");
    assert_eq!(done["status"], "done", "{done}");
    let before = issues();
    assert_eq!(before.as_array().unwrap().len(), 2, "{before}");
    git(
        &d.repo.root,
        &["worktree", "remove", child.to_str().unwrap()],
    );
    fs::remove_file(&log).unwrap();
    let again = d.run();
    assert_eq!(again["tickets_synced"], true, "{again}");
    assert_eq!(issues(), before);
}

/// A failure of Git is no conflict that an agent could resolve.
#[cfg(unix)]
#[test]
fn an_old_git_stops_the_integration_without_a_resolve_request() {
    use std::os::unix::fs::PermissionsExt;
    let d = Driver::new("1", Some("[checks]\ndocs = ['true']"));
    let start = d.start(PLAN);
    let submitted = d.implement(&start["requests"][0], "worker");
    let review = &submitted["requests"][0];
    assert_eq!(review["request"], "review");
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|file| file.is_file())
        .unwrap();
    let bin = d.repo.root.with_file_name("bin");
    fs::create_dir(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = merge-tree ]; then echo usage >&2; exit 129; fi\nexec '{}' \"$@\"\n",
        real.display()
    );
    fs::write(bin.join("git"), script).unwrap();
    fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let reply = d.repo.root.with_file_name("reply.json");
    let answer = json!({"request_id":review["request_id"],"result":"reviewed",
        "decision":"approve","by":"reviewer","note":"fine"});
    fs::write(&reply, answer.to_string()).unwrap();
    let mut args: Vec<_> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", reply.to_str().unwrap()]);
    let out = d
        .repo
        .command(&args)
        .env("PATH", format!("{}:{path}", bin.display()))
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success(), "{value}");
    assert_eq!(
        value["error"],
        "git merge-tree: FORGE needs Git 2.38 or later"
    );
    // The approval is recorded, and a newer Git goes on from there.
    assert_eq!(d.run()["status"], "done");
}
