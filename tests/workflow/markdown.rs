use super::{Driver, Value, commit, fs, git, json};
use std::path::Path;

// Same non-redundant dependency shape as the reviewed dispatcher:
// T5 depends on T2 only, but B2 also contains T3 and T4.
const PLAN: &str = r#"# Plan — demo

## Summary

Document a tested change.

## Tasks

### T1: Add a foundation

- **Status**: pending
- **Category**: implementation
- **Depends on**: none
- **Files**: `foundation`

Provide a foundation.

Tests included: exercise a fresh run and a repeated run.
Compare the two results for equality.

### T2: Change the behavior

- **Status**: pending
- **Category**: implementation
- **Depends on**: T1
- **Files**: `behavior`

Respect the new contract.

### T3: Check the behavior

- **Status**: pending
- **Category**: test
- **Depends on**: T1
- **Files**: `behavior-test`

Cover the new contract.

### T4: Check the limits

- **Status**: pending
- **Category**: test
- **Depends on**: T1
- **Files**: `limits`

Exercise the boundary.

### T5: Deliver the result

- **Status**: pending
- **Category**: implementation
- **Depends on**: T2
- **Files**: `delivery`, `another`

Complete the release.

Tests included: check a fresh installation.

### T6: Record the release

- **Status**: pending
- **Category**: docs
- **Depends on**: T3
- **Files**: `.forge/sessions/demo/handoff.md`

Document the user-visible result.

## Execution batches

| Batch | Tasks | Strategy | Notes |
| ----- | ----- | -------- | ----- |
| B1 | T1 | sequential | first |
| B2 | T2, T3, T4 | parallel | concurrent |
| B3 | T5, T6 | sequential | ordered even without a DAG edge |
"#;

impl Driver {
    fn prepare_md(&self, plan: &str) -> String {
        let base = git(&self.repo.root, &["rev-parse", "HEAD"]);
        let input = self.repo.root.with_file_name("input.md");
        for (phase, raw) in [
            (
                "brainstorm",
                "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n",
            ),
            (
                "research",
                "# Research\n\n## Chosen direction\n\nA as selected by the owner.\n\n## Code map\n\n- `base` — entry point.\n",
            ),
            ("plan", plan),
        ] {
            fs::write(&input, raw).unwrap();
            let args = [phase, "demo", "--file", input.to_str().unwrap(), "--apply"];
            self.repo.run(&args);
            self.repo.fails(&args, "preserving");
            commit(&self.repo.root);
        }
        base
    }

    fn authorized(&self, single: bool) -> Value {
        self.authorize_plan(PLAN, single)
    }

    fn authorize_plan(&self, plan: &str, single: bool) -> Value {
        let base = self.prepare_md(plan);
        let check = self.repo.run(&["validate", "demo", "--apply"]);
        assert_eq!(check["verdict"], "ok", "{check}");
        let digest = check["digest"].as_str().unwrap();
        commit(&self.repo.root);
        assert_eq!(self.run()["status"], "blocked");
        let mut args = vec![
            "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
        ];
        if single {
            args.push("--single-branch");
        }
        self.repo.run(&args);
        assert_eq!(self.run()["status"], "blocked");
        commit(&self.repo.root);
        self.run()
    }

    fn verify_md(&self, request: &Value) -> Value {
        assert_eq!(request["request"], "verify", "{request}");
        self.reply(
            request,
            json!({"result":"verified","outcome":"pass","receipt":"test:passed"}),
            None,
        )
    }
}

#[test]
fn optional_traceability_is_local_metadata_and_never_activates_a_connector() {
    let d = Driver::new("2", Some("tickets = ['git','branch','unexpected']"));
    let plan = PLAN.replace("## Tasks", "## Project traceability\n\n| Task | Issues | Contribution |\n| --- | --- | --- |\n| T1 | tracker:project/42, APP-7 | foundation |\n\n## Tasks");
    let start = d.authorize_plan(&plan, false);
    let req = &start["requests"][0];
    assert_eq!(req["issues"], json!(["APP-7", "tracker:project/42"]));
    let verify = d.implement(req, "tested");
    let review = d.verify_md(&verify["requests"][0]);
    let wave = d.review(&review["requests"][0], "approve");
    assert_eq!(wave["tickets_synced"], false);
    assert_eq!(wave["requests"][0]["issues"], json!([]));
    assert_eq!(wave["requests"][0]["brief"], "Respect the new contract.");
    assert_eq!(git(&d.repo.root, &["branch", "--list", "unexpected"]), "");
}

#[test]
fn declared_entry_gate_and_prior_verdict_cannot_be_bypassed() {
    let d = Driver::new("2", None);
    let base = d.prepare_md(&format!(
        "{PLAN}\n**Entry gate.** Require the reviewed upstream handoff.\n"
    ));
    let file = d.repo.dir().join("validation.md");
    fs::write(&file, "# Earlier decision\n\nVerdict: **ok**\n").unwrap();
    commit(&d.repo.root);
    let preview = d.repo.run(&["validate", "demo"]);
    assert_eq!(preview["entry_gate"], true);
    assert_eq!(preview["batches"][1]["tasks"], json!(["T2", "T3", "T4"]));
    d.repo.fails(&["validate", "demo", "--apply"], "preserving");
    let validated = d.repo.run(&[
        "validate",
        "demo",
        "--apply",
        "--replace",
        preview["validation_digest"].as_str().unwrap(),
    ]);
    commit(&d.repo.root);
    d.repo.fails(
        &[
            "approve",
            "demo",
            "--base",
            &base,
            "--by",
            "owner",
            "--digest",
            validated["digest"].as_str().unwrap(),
        ],
        "gate-receipt",
    );
    assert!(!d.repo.dir().join("events").exists());
    assert_eq!(d.run()["requests"], json!([]));
}

#[test]
fn markdown_executes_declared_batches_on_the_correct_branches_then_requires_a_pr() {
    let d = Driver::new("8", None);
    let first = d.authorized(false);
    let req = &first["requests"][0];
    assert_eq!(req["task"], "T1", "{first}");
    assert_eq!(req["branch"], "forge/demo/session");
    assert_eq!(req["worktree"], d.repo.root.to_str().unwrap());
    assert!(
        req["tests_included"]
            .as_str()
            .unwrap()
            .ends_with("repeated run. Compare the two results for equality.")
    );
    let verify = d.implement(req, "foundation");
    let review = d.verify_md(&verify["requests"][0]);
    let wave = d.review(&review["requests"][0], "approve");
    let tasks = wave["requests"].as_array().unwrap();
    assert_eq!(tasks.len(), 3, "{wave}");
    for (req, id) in tasks.iter().zip(["T2", "T3", "T4"]) {
        assert_eq!(req["batch"], "B2");
        assert_eq!(req["task"], id);
        assert!(
            req["worktree"]
                .as_str()
                .unwrap()
                .ends_with(&format!("demo/batch-2/{id}"))
        );
    }
    let waiting = d.implement(&tasks[0], "behavior");
    assert_eq!(waiting["requests"].as_array().unwrap().len(), 2);
    assert!(
        waiting["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["request"] == "implement")
    );
    assert_eq!(d.repo.run(&["ready", "demo"])["ready"], json!([]));
    assert_eq!(
        d.repo.run(&["next", "demo", "--task", "T1"])["tasks"][0]["branch"],
        "forge/demo/session"
    );
    assert_eq!(
        d.repo.run(&["next", "demo", "--task", "T2"])["tasks"][0]["action"],
        "wait"
    );
    assert_eq!(
        d.repo.run(&["next", "demo", "--task", "T5"])["tasks"][0]["action"],
        "wait"
    );
    assert_eq!(
        d.repo.run(&["dispatch", "demo", "--recursive"])["tasks"],
        json!([])
    );
    assert_eq!(
        d.repo.run(&["next", "demo", "--recursive"])["parallel"],
        json!([])
    );
    d.repo.fails(
        &[
            "dispatch",
            "demo",
            "--recursive",
            "--by",
            "worker",
            "--apply",
        ],
        "execute",
    );
    d.repo
        .fails(&["claim", "demo", "T5", "--by", "worker"], "execute");
    d.implement(&tasks[2], "limits");
    let mut wave = d.implement(&tasks[1], "behavior-test");
    for _ in 0..3 {
        let verify = wave["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["request"] == "verify")
            .unwrap();
        wave = d.verify_md(verify);
    }
    for i in 0..3 {
        wave = d.review(&wave["requests"][0], "approve");
        if i < 2 {
            assert_eq!(d.repo.run(&["ready", "demo"])["ready"], json!([]));
        }
    }
    let retire = d.repo.run(&["retire", "demo"]);
    assert_eq!(retire["moves"].as_array().unwrap().len(), 3);
    for pair in retire["moves"].as_array().unwrap() {
        assert!(Path::new(pair[0].as_str().unwrap()).is_dir());
        assert!(pair[1].as_str().unwrap().contains("/archived/batch-2/"));
    }
    d.repo.run(&["retire", "demo", "--apply"]);
    assert_eq!(d.repo.run(&["retire", "demo"])["moves"], json!([]));
    for id in ["T5", "T6"] {
        assert_eq!(wave["requests"].as_array().unwrap().len(), 1, "{wave}");
        let r = &wave["requests"][0];
        assert_eq!(r["task"], id);
        assert_eq!(r["branch"], "forge/demo/session");
        let verify = d.implement(r, id);
        let review = d.verify_md(&verify["requests"][0]);
        wave = d.review(&review["requests"][0], "approve");
    }
    let handoff = &wave["requests"][0];
    assert_eq!(handoff["request"], "handoff");
    assert_eq!(
        d.repo.run(&["next", "demo", "--recursive"])["action"],
        "handoff"
    );
    let diff = d.repo.run(&["diff", "demo"]);
    assert_eq!(diff["missed_promises"], json!(["another"]));
    assert_eq!(diff["scope_leaks"], json!([]));
    assert_eq!(diff["tasks"].as_array().unwrap().len(), 6);
    assert_eq!(
        fs::read_to_string(d.repo.dir().join("plan.md")).unwrap(),
        PLAN.replace("**Status**: pending", "**Status**: done")
    );
    assert!(!d.repo.dir().join("plan.toml").exists());
    let result = d.reply(
        handoff,
        json!({"result":"handoff","by":"owner","pr":"https://example.invalid/pr/1"}),
        None,
    );
    assert_eq!(result["status"], "done");
    let status = fs::read_to_string(d.repo.dir().join("status.md")).unwrap();
    assert_eq!(status.matches("\nbase: ").count(), 1);
    assert!(status.contains("## Completion") && status.contains("example.invalid/pr/1"));
    fs::write(d.repo.root.join("undeclared"), "extra").unwrap();
    let head = commit(&d.repo.root);
    assert_eq!(
        d.repo.run(&["diff", "demo"])["scope_leaks"],
        json!(["undeclared"])
    );
    assert_eq!(git(&d.repo.root, &["rev-parse", "HEAD"]), head);
}

#[test]
fn markdown_delegation_requires_its_own_plan_scope_and_reviewed_handoff() {
    let d = Driver::new("1", None);
    let start = d.authorized(false);
    assert_eq!(start["requests"][0]["task"], "T1");
    let split = d.repo.run(&[
        "task", "split", "demo", "T1", "--into", "leaf", "--by", "author", "--apply",
    ]);
    commit(&d.repo.root);
    let path = split["path"].as_str().unwrap();
    let child = Path::new(path);
    let dir = child.join(".forge/sessions/leaf");
    assert!(dir.join("parent.json").exists());
    assert!(!dir.join("plan.toml").exists());
    assert_eq!(d.run()["status"], "blocked");
    let leaf_plan = format!(
        "{}## Execution batches\n\n| Batch | Tasks | Strategy |\n| --- | --- | --- |\n| B1 | T1 | sequential |\n",
        PLAN.split_once("### T2:")
            .unwrap()
            .0
            .replace("demo", "leaf")
    );
    for file in ["brainstorm.md", "research.md"] {
        fs::copy(d.repo.dir().join(file), dir.join(file)).unwrap();
    }
    fs::write(
        dir.join("plan.md"),
        leaf_plan.replace("`foundation`", "`unrelated`"),
    )
    .unwrap();
    let invalid = d.repo.at(child, &["validate", "leaf"]);
    assert_eq!(invalid["verdict"], "errors", "{invalid}");
    fs::write(dir.join("plan.md"), leaf_plan).unwrap();
    let validation = d.repo.at(child, &["validate", "leaf", "--apply"]);
    assert_eq!(validation["verdict"], "ok", "{validation}");
    commit(child);
    d.repo.at(
        child,
        &[
            "approve",
            "leaf",
            "--by",
            "owner",
            "--base",
            split["base"].as_str().unwrap(),
            "--digest",
            validation["digest"].as_str().unwrap(),
        ],
    );
    commit(child);
    d.repo
        .run(&["pause", "demo", "--by", "owner", "--reason", "review"]);
    commit(&d.repo.root);
    assert_eq!(
        d.repo
            .run(&["execute", "leaf", "--apply", "--by", "author"])["status"],
        "blocked"
    );
    d.repo
        .run(&["resume", "demo", "--by", "owner", "--reason", "approved"]);
    commit(&d.repo.root);
    let wave = d.run();
    assert_eq!(wave["requests"][0]["session"], "leaf", "{wave}");
    let nested = d.repo.at(
        child,
        &[
            "task", "split", "leaf", "T1", "--into", "deep", "--by", "author", "--apply",
        ],
    );
    commit(child);
    let deep = Path::new(nested["path"].as_str().unwrap());
    let docs = deep.join(".forge/sessions/deep");
    for file in ["brainstorm.md", "research.md", "plan.md"] {
        let raw = fs::read_to_string(dir.join(file)).unwrap();
        fs::write(docs.join(file), raw.replace("leaf", "deep")).unwrap();
    }
    fs::write(docs.join("notes.md"), "Independent child assumptions.\n").unwrap();
    let verdict = d.repo.at(deep, &["validate", "deep", "--apply"]);
    commit(deep);
    d.repo.at(
        deep,
        &[
            "approve",
            "deep",
            "--by",
            "owner",
            "--base",
            nested["base"].as_str().unwrap(),
            "--digest",
            verdict["digest"].as_str().unwrap(),
        ],
    );
    commit(deep);
    let wave = d.run();
    assert_eq!(wave["requests"][0]["session"], "deep", "{wave}");
    let verify = d.implement(&wave["requests"][0], "child change");
    let review = d.verify_md(&verify["requests"][0]);
    let handoff = d.review(&review["requests"][0], "approve");
    let deep_req = &handoff["requests"][0];
    assert_eq!(deep_req["session"], "deep", "{handoff}");
    let parent = d.reply(deep_req,json!({"result":"handoff","by":"owner","bypass":"Owner requested a single PR for the entire tree"}),None);
    let req = &parent["requests"][0];
    assert_eq!(req["request"], "handoff", "{handoff}");
    assert_eq!(req["session"], "leaf");
    let pending = d.repo.run(&["next", "demo", "--recursive"]);
    assert_eq!(pending["action"], "handoff", "{pending}");
    assert_eq!(pending["actions"][0]["session"], "leaf");
    assert!(!d.repo.root.join("foundation").exists());
    let next = d.reply(req,json!({"result":"handoff","by":"owner","bypass":"Owner requested a single PR for the entire tree"}),None);
    assert_eq!(next["requests"][0]["task"], "T2", "{next}");
    assert_eq!(
        fs::read_to_string(d.repo.root.join("foundation")).unwrap(),
        "child change"
    );
    let diff = d.repo.run(&["diff", "demo"]);
    assert_eq!(diff["files"], json!(["foundation"]));
    assert_eq!(diff["scope_leaks"], json!([]));
    let tree = d.repo.run(&["analytics", "demo", "--recursive"]);
    assert_eq!(tree["totals"]["leaves"], 6, "{tree}");
    assert_eq!(tree["totals"]["accepted"], 2);
}

#[test]
fn executable_checks_bind_to_the_exact_verification_and_return_a_consumable_reply() {
    let d = Driver::new("1", None);
    let plan = PLAN.replace(
        "`foundation`",
        "`foundation`, `.forge/sessions/demo/checks.md`",
    );
    let start = d.authorize_plan(&plan, false);
    let args = ["checks", "demo", "--task", "T1"];
    d.repo.fails(&args, "no pending checks");
    let input = d.repo.root.with_file_name("code.md");
    fs::write(&input,"```python\nimport os, pathlib\nassert os.environ['FORGE_TASK'] == 'T1'\nassert pathlib.Path('foundation').read_text() == 'correct'\n```\n").unwrap();
    let source = input.to_str().unwrap();
    d.repo.fails(
        &[
            "artifact", "add", "demo", "other.md", "--file", source, "--apply",
        ],
        "no active implementation",
    );
    d.repo.run(&[
        "artifact",
        "add",
        "demo",
        "checks.md",
        "--file",
        source,
        "--apply",
    ]);
    let mut verify = d.implement(&start["requests"][0], "wrong");
    for outcome in ["fail", "pass"] {
        let req = &verify["requests"][0];
        assert_eq!(req["checks_file"], ".forge/sessions/demo/checks.md");
        let preview = d.repo.run(&args);
        assert_eq!(preview["request_id"], req["request_id"]);
        assert_eq!(preview["revision"], req["revision"]);
        let mut apply = args.to_vec();
        apply.extend(["--apply", "--digest", preview["digest"].as_str().unwrap()]);
        let result = d.repo.call(&apply, outcome == "pass");
        assert_eq!(result["reply"]["outcome"], outcome, "{result}");
        assert_eq!(result["reply"]["request_id"], req["request_id"]);
        assert_eq!(d.run()["requests"][0], *req);
        let next = d.reply(req, result["reply"].clone(), None);
        d.repo.fails(&apply, "no pending checks");
        if outcome == "fail" {
            assert_eq!(next["requests"][0]["request"], "implement");
            verify = d.implement(&next["requests"][0], "correct");
        } else {
            assert_eq!(next["requests"][0]["request"], "review");
            assert_eq!(
                next["requests"][0]["checks"]["checks"]["receipt"],
                result["receipt"]
            );
        }
    }
}

#[test]
fn markdown_artifact_edits_pin_attachments_and_invalidate_previous_verdicts() {
    let d = Driver::new("1", None);
    let repo = &d.repo;
    let base = d.prepare_md(PLAN);
    let input = repo.root.with_file_name("new.md");
    let source = input.to_str().unwrap();
    let initial = repo.run(&["artifact", "add", "demo", "validation", "--apply"]);
    commit(&repo.root);
    let report = initial["validation_digest"].as_str().unwrap();
    let raw = "# Reproduce\n```bash\ntest -f foundation\n```\n";
    fs::write(&input, raw).unwrap();
    let add = ["md", "create", "demo", "checks", "--file", source];
    let preview = repo.run(&add);
    assert!(
        preview["diff"]
            .as_str()
            .unwrap()
            .contains("+test -f foundation")
    );
    assert!(!repo.dir().join("checks.md").exists());
    let mut apply = add.to_vec();
    apply.push("--apply");
    let added = repo.run(&apply);
    assert_eq!(added["revalidate"], true);
    repo.fails(&apply, "preserving existing");
    repo.fails(&["artifact", "remove", "demo", "checks"], "clean committed");
    commit(&repo.root);
    let stale = repo.run(&["validate", "demo"]);
    assert_eq!(stale["phase"], "stale");
    assert_eq!(repo.run(&["execute", "demo"])["phase"], "stale");
    assert_eq!(stale["digest"], Value::Null);
    repo.fails(
        &[
            "approve",
            "demo",
            "--by",
            "owner",
            "--base",
            &base,
            "--digest",
            initial["digest"].as_str().unwrap(),
        ],
        "stale",
    );
    let shown = repo.run(&["artifact", "show", "demo", "checks.md"]);
    assert_eq!(shown["content"], raw);
    assert_eq!(shown["digest"], added["next_digest"]);
    let list = repo.run(&["artifact", "list", "demo"]);
    assert_eq!(list["artifacts"].as_array().unwrap().len(), 5);
    let update = ["artifact", "update", "demo", "checks", "--file", source];
    fs::write(&input, raw.replace("test -f", "test -s")).unwrap();
    let change = repo.apply_edit(&update);
    assert_ne!(change["next_digest"], shown["digest"]);
    let mut stale_update = update.to_vec();
    stale_update.extend(["--digest", shown["digest"].as_str().unwrap(), "--apply"]);
    repo.fails(&stale_update, "stale artifact");
    commit(&repo.root);
    let other = repo.root.with_file_name("reader");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            other.to_str().unwrap(),
            "HEAD",
        ],
    );
    let read = repo.at(&other, &["artifact", "read", "demo", "checks"]);
    assert_eq!(read["local"], false);
    assert_eq!(read["digest"], change["next_digest"]);
    repo.fails(
        &[
            "-C",
            other.to_str().unwrap(),
            "md",
            "delete",
            "demo",
            "checks",
        ],
        "matching dispatcher",
    );
    repo.fails(
        &["md", "update", "demo", "validation", "--file", source],
        "generated",
    );
    let verdict = repo.run(&[
        "md",
        "update",
        "demo",
        "validation",
        "--digest",
        report,
        "--apply",
    ]);
    assert_eq!(
        verdict["attachments"][".forge/sessions/demo/checks.md"],
        change["next_digest"]
    );
    commit(&repo.root);
    repo.run(&[
        "approve",
        "demo",
        "--by",
        "owner",
        "--base",
        &base,
        "--digest",
        verdict["digest"].as_str().unwrap(),
    ]);
    commit(&repo.root);
    let start = d.run();
    assert_eq!(start["requests"][0]["task"], "T1", "{start}");
    for file in ["brainstorm", "research", "plan", "validation"] {
        repo.fails(&["md", "remove", "demo", file], "frozen");
    }
    repo.fails(
        &["md", "remove", "demo", "checks"],
        "no active implementation",
    );
    let verify = d.implement(&start["requests"][0], "tested");
    let check = repo.run(&["checks", "demo", "--task", "T1"]);
    assert_eq!(check["request_id"], verify["requests"][0]["request_id"]);
    let review = d.verify_md(&verify["requests"][0]);
    d.review(&review["requests"][0], "approve");
    assert_eq!(repo.run(&["diff", "demo"])["scope_leaks"], json!([]));
}

#[test]
fn markdown_crud_preserves_phase_order_history_and_exact_bytes() {
    let d = Driver::new("1", None);
    let repo = &d.repo;
    d.prepare_md(PLAN);
    let input = repo.root.with_file_name("draft.md");
    let source = input.to_str().unwrap();
    for name in ["brainstorm", "research", "plan"] {
        let show = repo.run(&["md", "show", "demo", name]);
        let revised = format!(
            "{}\nA reviewed amendment.\n",
            show["content"].as_str().unwrap()
        );
        fs::write(&input, &revised).unwrap();
        let applied = repo.apply_edit(&["md", "update", "demo", name, "--file", source]);
        assert_eq!(applied["digest"], show["digest"]);
        assert_eq!(repo.run(&["md", "read", "demo", name])["content"], revised);
        commit(&repo.root);
    }
    repo.fails(&["md", "remove", "demo", "research"], "dependent plan.md");
    repo.fails(
        &["md", "remove", "demo", "brainstorm"],
        "dependent research.md",
    );
    for name in ["status", "aborted.md"] {
        repo.fails(
            &["md", "add", "demo", name, "--file", source],
            "dispatcher-owned",
        );
    }
    for name in [
        "../other.md",
        "sub/file.md",
        "/absolute.md",
        "events/evil.md",
        "..",
        "STATUS.md",
    ] {
        assert!(
            !repo
                .invoke(&["md", "add", "demo", name, "--file", source, "--apply"])
                .status
                .success()
        );
    }
    let bytes = "## Notes\r\n\r\nüberprüfung  \r\n";
    fs::write(&input, bytes).unwrap();
    repo.run(&[
        "md",
        "add",
        "demo",
        "bench-notes.md",
        "--file",
        source,
        "--apply",
    ]);
    assert_eq!(
        fs::read_to_string(repo.dir().join("bench-notes.md")).unwrap(),
        bytes
    );
    commit(&repo.root);
    repo.run(&["md", "add", "demo", "validation", "--apply"]);
    commit(&repo.root);
    for name in [
        "bench-notes.md",
        "validation",
        "plan",
        "research",
        "brainstorm",
    ] {
        repo.fails(
            &["md", "delete", "demo", name, "--apply"],
            "requires --digest",
        );
        let removed = repo.apply_edit(&["md", "delete", "demo", name]);
        assert_eq!(removed["next_digest"], Value::Null);
        let path = removed["path"].as_str().unwrap();
        assert!(!repo.root.join(path).exists());
        assert!(!git(&repo.root, &["show", &format!("HEAD:{path}")]).is_empty());
        commit(&repo.root);
    }
    assert_eq!(repo.run(&["md", "list", "demo"])["artifacts"], json!([]));
}

#[cfg(unix)]
#[test]
fn markdown_artifacts_do_not_follow_links() {
    let d = Driver::new("1", None);
    let repo = &d.repo;
    let other = repo.root.with_file_name("outside");
    fs::create_dir(&other).unwrap();
    fs::create_dir_all(repo.dir()).unwrap();
    fs::write(other.join("file.md"), "intact").unwrap();
    std::os::unix::fs::symlink(other.join("file.md"), repo.dir().join("alias.md")).unwrap();
    repo.fails(&["md", "show", "demo", "alias"], "invalid or oversized");
    fs::remove_file(repo.dir().join("alias.md")).unwrap();
    fs::remove_dir(repo.dir()).unwrap();
    std::os::unix::fs::symlink(&other, repo.dir()).unwrap();
    repo.fails(
        &[
            "md",
            "add",
            "demo",
            "notes",
            "--file",
            other.join("file.md").to_str().unwrap(),
            "--apply",
        ],
        "not a real directory",
    );
    assert!(!other.join("notes.md").exists());
}

#[test]
fn committed_dispatcher_drift_stops_the_parallel_wave() {
    let d = Driver::new("2", None);
    let start = d.authorized(false);
    let check = d.implement(&start["requests"][0], "reviewed");
    let review = d.verify_md(&check["requests"][0]);
    let wave = d.review(&review["requests"][0], "approve");
    for path in ["unrelated", "foundation", "delivery"] {
        let file = d.repo.root.join(path);
        fs::write(&file, "unreviewed").unwrap();
        commit(&d.repo.root);
        let blocked = d.run();
        assert_eq!(blocked["requests"], json!([]));
        assert!(blocked["blockers"]["demo"].as_str().unwrap().contains(path));
        if path == "foundation" {
            fs::write(&file, "reviewed").unwrap();
        } else {
            fs::remove_file(file).unwrap();
        }
        commit(&d.repo.root);
    }
    assert_eq!(d.run()["requests"], wave["requests"]);
}

#[test]
fn markdown_replay_stops_on_edited_status_approval_or_plan() {
    let d = Driver::new("1", None);
    d.authorized(false);
    let dir = d.repo.dir();
    let approval = fs::read_dir(dir.join("events"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .min()
        .unwrap();
    for path in [
        dir.join("status.md"),
        dir.join("validation.md"),
        dir.join("plan.md"),
        dir.join("research.md"),
        dir.join("brainstorm.md"),
        approval,
    ] {
        let before = fs::read_to_string(&path).unwrap();
        fs::remove_file(&path).unwrap();
        commit(&d.repo.root);
        assert!(
            !d.repo
                .invoke(&["execute", "demo", "--apply", "--by", "author"])
                .status
                .success(),
            "missing {path:?}"
        );
        fs::write(&path, format!("{before}\nmanual edits\n")).unwrap();
        commit(&d.repo.root);
        assert!(
            !d.repo
                .invoke(&["execute", "demo", "--apply", "--by", "author"])
                .status
                .success(),
            "{path:?}"
        );
        fs::write(&path, before).unwrap();
        commit(&d.repo.root);
    }
    assert_eq!(d.run()["requests"][0]["task"], "T1");
}

#[test]
fn single_branch_preserves_scope_reviews_and_aborted_work() {
    let d = Driver::new("8", None);
    let start = d.authorized(true);
    let r = &start["requests"][0];
    fs::write(d.repo.root.join("unrelated"), "keep").unwrap();
    assert!(
        d.run()["blockers"]["demo"]
            .as_str()
            .unwrap()
            .contains("does not own")
    );
    fs::remove_file(d.repo.root.join("unrelated")).unwrap();
    let verify = d.implement(r, "first");
    let review = d.verify_md(&verify["requests"][0]);
    let redo = d.review(&review["requests"][0], "changes");
    let verify = d.implement(&redo["requests"][0], "revised");
    let review = d.verify_md(&verify["requests"][0]);
    let next = d.review(&review["requests"][0], "approve");
    assert_eq!(next["requests"].as_array().unwrap().len(), 1);
    assert_eq!(next["requests"][0]["task"], "T2");
    assert_eq!(next["requests"][0]["mode"], "B");
    assert_eq!(next["requests"][0]["branch"], "forge/demo/session");
    assert_eq!(
        git(&d.repo.root, &["branch", "--list", "forge/demo/task/*"]),
        ""
    );
    d.repo.run(&[
        "abort",
        "demo",
        "--by",
        "owner",
        "--reason",
        "preserve work",
    ]);
    commit(&d.repo.root);
    assert_eq!(d.run()["phase"], "aborted");
    assert_eq!(
        fs::read_to_string(d.repo.root.join("foundation")).unwrap(),
        "revised"
    );
    assert!(
        fs::read_to_string(d.repo.dir().join("aborted.md"))
            .unwrap()
            .contains("1/6 complete")
    );
}

#[test]
fn markdown_warnings_are_acknowledged_on_the_exact_artifacts() {
    let d = Driver::new("8", None);
    let base = d.prepare_md(&PLAN.replace("`foundation`", "`missing/foundation`"));
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "warnings", "{check}");
    commit(&d.repo.root);
    let mut args = vec![
        "approve",
        "demo",
        "--by",
        "owner",
        "--base",
        &base,
        "--digest",
        check["digest"].as_str().unwrap(),
    ];
    d.repo.fails(&args, "ack-warnings");
    args.push("--ack-warnings");
    let file = d.repo.dir().join("research.md");
    let before = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{before}\nnew constraint")).unwrap();
    commit(&d.repo.root);
    d.repo.fails(&args, "stale");
    fs::write(&file, before).unwrap();
    commit(&d.repo.root);
    d.repo.run(&args);
    commit(&d.repo.root);
    assert_eq!(d.run()["requests"][0]["task"], "T1");
    d.repo.fails(&["validate", "demo", "--apply"], "frozen");
}

fn budget_rows(check: &Value) -> Vec<(String, String)> {
    warning_rows(check, "budget")
}

fn warning_rows(check: &Value, code: &str) -> Vec<(String, String)> {
    let rows = check["findings"].as_array().unwrap().iter();
    rows.filter(|f| f["code"] == code)
        .map(|f| {
            assert_eq!(f["severity"], "warning", "{f}");
            (
                f["file"].as_str().unwrap().into(),
                f["message"].as_str().unwrap().into(),
            )
        })
        .collect()
}

#[test]
fn budget_warnings_need_acknowledgement_and_pin_the_committed_budget() {
    let d = Driver::new("8", None);
    let heavy = PLAN.replace(
        "Document a tested change.\n",
        &"Document a tested change.\n".repeat(3000),
    );
    let base = d.prepare_md(&heavy);
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "warnings", "{check}");
    let bytes = format!("{} bytes exceed budget 65536", heavy.len());
    let plan = ".forge/sessions/demo/plan.md".to_string();
    assert_eq!(budget_rows(&check), [(plan, bytes)]);
    commit(&d.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let mut args = vec![
        "approve", "demo", "--by", "owner", "--base", &base, "--digest", digest,
    ];
    d.repo.fails(&args, "ack-warnings");
    args.push("--ack-warnings");
    // Approval re-checks the committed budget: a changed limit makes it stale.
    let budget = d.repo.root.join(".forge/budget.toml");
    fs::write(&budget, "plan_bytes = 0\n").unwrap();
    commit(&d.repo.root);
    d.repo.fails(&args, "stale");
    fs::remove_file(&budget).unwrap();
    commit(&d.repo.root);
    d.repo.run(&args);
}

#[test]
fn budget_counts_tasks_and_checks_and_reports_an_invalid_committed_file() {
    let d = Driver::new("8", None);
    d.prepare_md(PLAN);
    let checks = "```bash\ntrue\n```\n\n```text\nskipped\n```\n\n```sh\ntrue\n```\n";
    fs::write(d.repo.dir().join("checks.md"), checks).unwrap();
    let budget = d.repo.root.join(".forge/budget.toml");
    fs::write(&budget, "tasks = 2\nchecks_bytes = 10\nchecks = 1\n").unwrap();
    commit(&d.repo.root);
    let (plan, file) = (
        ".forge/sessions/demo/plan.md",
        ".forge/sessions/demo/checks.md",
    );
    let expected = [
        (plan.to_string(), "6 tasks exceed budget 2".to_string()),
        (
            file.into(),
            format!("{} bytes exceed budget 10", checks.len()),
        ),
        (file.into(), "2 executable blocks exceed budget 1".into()),
    ];
    assert_eq!(budget_rows(&d.repo.run(&["validate", "demo"])), expected);
    fs::write(&budget, "tasks = 0\nchecks_bytes = 0\nchecks = 0\n").unwrap();
    commit(&d.repo.root);
    assert_eq!(d.repo.run(&["validate", "demo"])["verdict"], "ok");
    fs::write(&budget, "plan = 1\n").unwrap();
    commit(&d.repo.root);
    // Only the committed budget counts; the working copy is ignored.
    fs::write(&budget, "checks = 0\n").unwrap();
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(check["verdict"], "warnings", "{check}");
    let rows = budget_rows(&check);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, ".forge/budget.toml");
    assert!(rows[0].1.starts_with("invalid budget:"), "{rows:?}");
}

#[test]
fn unreadable_budget_files_warn_once_and_keep_the_defaults() {
    let d = Driver::new("8", None);
    d.prepare_md(PLAN);
    let budget = d.repo.root.join(".forge/budget.toml");
    let only_invalid = |reason: &str| {
        commit(&d.repo.root);
        let check = d.repo.run(&["validate", "demo"]);
        assert_eq!(check["verdict"], "warnings", "{check}");
        // `tasks = 1` inside the file is ignored: the defaults apply.
        let rows = budget_rows(&check);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0, ".forge/budget.toml");
        assert!(rows[0].1.starts_with("invalid budget:"), "{rows:?}");
        assert!(rows[0].1.contains(reason), "{rows:?}");
    };
    fs::create_dir_all(&budget).unwrap();
    fs::write(budget.join("tasks.toml"), "tasks = 1\n").unwrap();
    only_invalid("invalid or oversized object");
    fs::remove_dir_all(&budget).unwrap();
    fs::write(&budget, b"tasks = 1\n# \xff\n").unwrap();
    only_invalid("not UTF-8");
    let padding = "#".repeat(2 * 1024 * 1024);
    fs::write(&budget, format!("tasks = 1\n{padding}\n")).unwrap();
    only_invalid("invalid or oversized object");
}

#[test]
fn unparseable_checks_warn_regardless_of_the_budget() {
    let d = Driver::new("8", None);
    d.prepare_md(PLAN);
    fs::write(d.repo.dir().join("checks.md"), "```bash\ntrue\n").unwrap();
    let budget = d.repo.root.join(".forge/budget.toml");
    for limits in ["", "checks = 0\n"] {
        fs::write(&budget, limits).unwrap();
        commit(&d.repo.root);
        let check = d.repo.run(&["validate", "demo"]);
        assert_eq!(check["verdict"], "warnings", "{check}");
        assert!(budget_rows(&check).is_empty(), "{check}");
        let rows = warning_rows(&check, "checks");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0, ".forge/sessions/demo/checks.md");
        assert!(rows[0].1.contains("unclosed fence"), "{rows:?}");
    }
}

#[test]
fn combined_brief_replaces_research_for_small_work() {
    let d = Driver::new("8", None);
    let base = git(&d.repo.root, &["rev-parse", "HEAD"]);
    let input = d.repo.root.with_file_name("input.md");
    let src = input.to_str().unwrap();
    let options = "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n";
    fs::write(&input, options).unwrap();
    d.repo
        .run(&["brainstorm", "demo", "--file", src, "--apply"]);
    commit(&d.repo.root);
    fs::write(&input, PLAN).unwrap();
    d.repo.fails(
        &["plan", "demo", "--file", src],
        "run research first or add",
    );
    // Replace brainstorm.md through the artifact API, as a harness would.
    let update = |raw: &str, error: Option<&str>| {
        let current = d.repo.run(&["artifact", "show", "demo", "brainstorm"]);
        fs::write(&input, raw).unwrap();
        let digest = current["digest"].as_str().unwrap();
        let args = [
            "artifact",
            "update",
            "demo",
            "brainstorm",
            "--file",
            src,
            "--digest",
            digest,
            "--apply",
        ];
        match error {
            Some(needle) => d.repo.fails(&args, needle),
            None => drop(d.repo.run(&args)),
        }
    };
    let brief = format!(
        "{options}\n## Chosen direction\n\nA as selected by the owner.\n\n## Code map\n\n- `base` — entry point.\n"
    );
    update(&brief, None);
    commit(&d.repo.root);
    fs::write(&input, PLAN).unwrap();
    d.repo.run(&["plan", "demo", "--file", src, "--apply"]);
    commit(&d.repo.root);
    // Before validation, `validate` and the runner both read it as planned.
    assert_eq!(d.repo.run(&["validate", "demo"])["phase"], "planned");
    assert_eq!(d.repo.run(&["execute", "demo"])["phase"], "planned");
    // Once planned, the combined brief must keep its direction and code map.
    update(options, Some("chosen direction"));
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(
        (&check["verdict"], &check["phase"]),
        (&json!("ok"), &json!("validated")),
        "{check}"
    );
    commit(&d.repo.root);
    let digest = check["digest"].as_str().unwrap();
    d.repo.run(&[
        "approve", "demo", "--by", "owner", "--base", &base, "--digest", digest,
    ]);
    commit(&d.repo.root);
    let req = &d.run()["requests"][0];
    assert_eq!(req["request"], "implement", "{req}");
    assert_eq!(req["research"], ".forge/sessions/demo/brainstorm.md");
}

#[test]
fn an_incomplete_brief_needs_research_and_reads_as_legacy() {
    let d = Driver::new("8", None);
    let input = d.repo.root.with_file_name("input.md");
    let src = input.to_str().unwrap();
    let options = "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n";
    // A chosen direction without a code map is no combined brief.
    let direction = format!("{options}\n## Chosen direction\n\nA as selected by the owner.\n");
    fs::write(&input, &direction).unwrap();
    d.repo
        .run(&["brainstorm", "demo", "--file", src, "--apply"]);
    commit(&d.repo.root);
    fs::write(&input, PLAN).unwrap();
    d.repo.fails(
        &["plan", "demo", "--file", src],
        "run research first or add",
    );
    // A plan committed without the command stays legacy until researched.
    fs::write(d.repo.dir().join("plan.md"), PLAN).unwrap();
    commit(&d.repo.root);
    let phases = || {
        let check = d.repo.run(&["validate", "demo"]);
        let codes = check["findings"].as_array().unwrap().iter();
        assert!(
            codes.map(|f| &f["code"]).any(|c| c == "preparation"),
            "{check}"
        );
        let run = d.repo.run(&["execute", "demo"]);
        (check["phase"].clone(), run["phase"].clone())
    };
    assert_eq!(phases(), (json!("legacy"), json!("legacy")));
    fs::write(d.repo.dir().join("brainstorm.md"), options).unwrap();
    commit(&d.repo.root);
    assert_eq!(phases(), (json!("legacy"), json!("legacy")));
}

#[test]
fn an_empty_research_file_makes_an_earlier_report_stale() {
    let d = Driver::new("8", None);
    let base = git(&d.repo.root, &["rev-parse", "HEAD"]);
    let input = d.repo.root.with_file_name("input.md");
    let brief = "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n\n## Chosen direction\n\nA as selected by the owner.\n\n## Code map\n\n- `base` — entry point.\n";
    for (phase, raw) in [("brainstorm", brief), ("plan", PLAN)] {
        fs::write(&input, raw).unwrap();
        d.repo
            .run(&[phase, "demo", "--file", input.to_str().unwrap(), "--apply"]);
        commit(&d.repo.root);
    }
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok", "{check}");
    commit(&d.repo.root);
    let digest = check["digest"].as_str().unwrap().to_string();
    fs::write(d.repo.dir().join("research.md"), "").unwrap();
    commit(&d.repo.root);
    let stale = d.repo.run(&["validate", "demo"]);
    assert_eq!(
        (&stale["phase"], &stale["stale"]),
        (&json!("stale"), &json!(true)),
        "{stale}"
    );
    assert_eq!(d.repo.run(&["execute", "demo"])["phase"], "stale");
    // Revalidation names the empty file as a preparation error.
    assert_eq!(stale["verdict"], "errors", "{stale}");
    let rows = stale["findings"].as_array().unwrap();
    assert!(rows.iter().any(|f| f["code"] == "preparation"), "{stale}");
    d.repo.fails(
        &[
            "approve", "demo", "--by", "owner", "--base", &base, "--digest", &digest,
        ],
        "stale",
    );
}

#[test]
fn invalid_plans_get_persisted_findings_and_never_grant_a_claim() {
    let d = Driver::new("8", None);
    let base = d.prepare_md(PLAN);
    for invalid in [
        PLAN.replace("`limits`", "`behavior-test`"),
        PLAN.replace("T2, T3, T4", "T2, T4"),
        PLAN.replace("**Depends on**: T2", "**Depends on**: T6"),
        PLAN.replace("Tests included: exercise", "Tests missing: exercise"),
        PLAN.replace("**Depends on**: T2", "**Depends on**: missing"),
        PLAN.replace("**Category**: docs", "**Category**: tool"),
        PLAN.replace("**Files**: `foundation`", "**Files**: `../escape`"),
    ] {
        fs::write(d.repo.dir().join("plan.md"), &invalid).unwrap();
        let result = d.repo.run(&["validate", "demo"]);
        assert_eq!(result["verdict"], "errors", "{result}");
        assert!(!d.repo.dir().join("validation.md").exists());
    }
    let result = d.repo.run(&["validate", "demo", "--apply"]);
    assert!(
        fs::read_to_string(d.repo.dir().join("validation.md"))
            .unwrap()
            .contains("Verdict: **errors**")
    );
    commit(&d.repo.root);
    d.repo.fails(
        &[
            "approve",
            "demo",
            "--by",
            "owner",
            "--base",
            &base,
            "--digest",
            result["digest"].as_str().unwrap(),
        ],
        "expected a literal",
    );
    assert_eq!(d.run()["status"], "blocked");
}

/// A plan with one documentation task per list of paths, each in its own batch.
fn docs_plan(name: &str, paths: &[&str]) -> String {
    let mut tasks = String::new();
    let mut rows = String::new();
    for (i, path) in paths.iter().enumerate() {
        let n = i + 1;
        let files = path.replace(", ", "`, `");
        tasks.push_str(&format!("### T{n}: Describe {path}\n\n- **Status**: pending\n- **Category**: docs\n- **Depends on**: none\n- **Files**: `{files}`\n\nDescribe it.\n\n"));
        rows.push_str(&format!("| B{n} | T{n} | sequential |\n"));
    }
    format!(
        "# Plan — {name}\n\n## Summary\n\nDescribe.\n\n## Tasks\n\n{tasks}## Execution batches\n\n| Batch | Tasks | Strategy |\n| --- | --- | --- |\n{rows}"
    )
}

/// `docs_plan` with its tasks in one parallel batch.
fn parallel_plan(name: &str, paths: &[&str]) -> String {
    let plan = docs_plan(name, paths);
    let ids: Vec<_> = (1..=paths.len()).map(|n| format!("T{n}")).collect();
    let (head, _) = plan.split_once("| B1 ").unwrap();
    format!("{head}| B1 | {} | parallel |\n", ids.join(", "))
}

#[test]
fn a_failed_check_takes_the_slot_of_its_implementer_again() {
    let d = Driver::new("1", None);
    d.authorize_plan(&parallel_plan("demo", &["left", "right-a, right-b"]), false);
    for (task, child, paths) in [
        ("T1", "left", &["left"] as &[&str]),
        ("T2", "right", &["right-a", "right-b"]),
    ] {
        let split = d.repo.run(&[
            "task", "split", "demo", task, "--into", child, "--by", "author", "--apply",
        ]);
        commit(&d.repo.root);
        let path = Path::new(split["path"].as_str().unwrap());
        let dir = path.join(".forge/sessions").join(child);
        for file in ["brainstorm.md", "research.md"] {
            fs::copy(d.repo.dir().join(file), dir.join(file)).unwrap();
        }
        fs::write(dir.join("plan.md"), docs_plan(child, paths)).unwrap();
        let check = d.repo.at(path, &["validate", child, "--apply"]);
        assert_eq!(check["verdict"], "ok", "{check}");
        commit(path);
        d.repo.at(
            path,
            &[
                "approve",
                child,
                "--by",
                "owner",
                "--base",
                split["base"].as_str().unwrap(),
                "--digest",
                check["digest"].as_str().unwrap(),
            ],
        );
        commit(path);
    }
    let names = |run: &Value| -> Vec<String> {
        let requests = run["requests"].as_array().unwrap();
        let name = |r: &Value| format!("{} {}/{}", r["request"], r["session"], r["task"]);
        requests.iter().map(|r| name(r).replace('"', "")).collect()
    };
    let run = d.run();
    assert_eq!(names(&run), ["implement left/T1"], "{run}");
    // A submission leaves the slot to the other session.
    let run = d.implement(&run["requests"][0], "left");
    assert_eq!(names(&run), ["verify left/T1", "implement right/T1"]);
    let run = d.implement(&run["requests"][1], "right");
    let run = d.reply(
        &run["requests"][0],
        json!({"result":"verified","outcome":"fail","receipt":"test:failed"}),
        None,
    );
    assert_eq!(names(&run), ["implement left/T1", "verify right/T1"]);
    let run = d.verify_md(&run["requests"][1]);
    let run = d.review(&run["requests"][1], "approve");
    // Without a free slot the next task of the other session waits.
    assert_eq!(names(&run), ["implement left/T1"], "{run}");
    let run = d.implement(&run["requests"][0], "left again");
    assert_eq!(names(&run), ["verify left/T1", "implement right/T2"]);
}

#[test]
fn parallel_tasks_with_nested_paths_need_another_batch() {
    let d = Driver::new("2", None);
    d.draft_md(&parallel_plan("demo", &["guide", "guide/intro"]));
    let check = d.repo.run(&["validate", "demo"]);
    assert_eq!(check["verdict"], "errors", "{check}");
    let findings: Vec<_> = check["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["severity"] == "error")
        .collect();
    assert_eq!(findings.len(), 1, "{check}");
    assert_eq!(findings[0]["code"], "parallel_conflict");
    assert_eq!(findings[0]["task"], "T1, T2");
    assert_eq!(findings[0]["file"], "guide/intro");
    fs::write(
        d.repo.dir().join("plan.md"),
        docs_plan("demo", &["guide", "guide/intro"]),
    )
    .unwrap();
    commit(&d.repo.root);
    // Only the parent directory is new.
    assert_eq!(d.repo.run(&["validate", "demo"])["verdict"], "warnings");
}

#[test]
fn an_abort_reads_the_verdict_like_every_other_command() {
    for (report, phase) in [
        (
            "# Validation\n\nVerdict: **ok**\n\nNo **errors** left.\n",
            "validated",
        ),
        ("# Validation\n\nVerdict: `errors`\n", "invalid"),
        ("# Validation\n\nStill to do.\n", "invalid"),
    ] {
        let d = Driver::new("1", None);
        d.draft_md(&docs_plan("demo", &["left"]));
        fs::write(d.repo.dir().join("validation.md"), report).unwrap();
        let args = ["abort", "demo", "--by", "owner", "--reason", "stop"];
        assert_eq!(d.repo.run(&args)["previous_phase"], phase, "{report}");
    }
}
