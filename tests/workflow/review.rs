use super::{Driver, Value, commit, fs, git};

pub(super) const MD: &str = r#"# Plan — review

## Summary

Deliver one reviewed change.

## Tasks

### T1: Build the change

- **Status**: pending
- **Category**: implementation
- **Depends on**: none
- **Files**: `change`
- **Effort**: judgement

Make the change.

Tests included: cover the change with a fresh run.

## Execution batches

| Batch | Tasks | Strategy | Notes |
| ----- | ----- | -------- | ----- |
| B1 | T1 | sequential | only |
"#;

pub(super) const TOML: &str = r#"version = 1
title = "Document software"
[[task]]
id = "T1"
title = "Update usage"
kind = "docs"
owns = ["README.md"]
depends = []
verify = ["docs"]
effort = "mechanical"
"#;

impl Driver {
    /// Commit brainstorm and research; return the original base.
    pub(super) fn research_md(&self) -> String {
        let base = git(&self.repo.root, &["rev-parse", "HEAD"]);
        for (phase, raw) in [
            (
                "brainstorm",
                "# Brainstorm\n\n## Options\n\n### Option A: Small\n",
            ),
            (
                "research",
                "# Research\n\n## Chosen direction\n\nA.\n\n## Code map\n\n- `base` — entry.\n",
            ),
        ] {
            self.write_md(phase, raw);
        }
        base
    }

    pub(super) fn write_md(&self, phase: &str, raw: &str) {
        let input = self.repo.root.with_file_name("input.md");
        fs::write(&input, raw).unwrap();
        self.repo
            .run(&[phase, "demo", "--file", input.to_str().unwrap(), "--apply"]);
        commit(&self.repo.root);
    }

    /// Commit brainstorm, research and plan; return the original base.
    pub(super) fn draft_md(&self, plan: &str) -> String {
        let base = self.research_md();
        self.write_md("plan", plan);
        base
    }

    /// Validate, commit and approve a Markdown plan; return the first run.
    pub(super) fn approve_md(&self, plan: &str) -> Value {
        let base = self.draft_md(plan);
        let check = self.repo.run(&["validate", "demo", "--apply"]);
        assert_eq!(check["verdict"], "ok", "{check}");
        commit(&self.repo.root);
        let digest = check["digest"].as_str().unwrap();
        self.repo.run(&[
            "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
        ]);
        commit(&self.repo.root);
        self.run()
    }
}

fn verdict(d: &Driver, plan: &str) -> Value {
    d.draft_md(plan);
    d.repo.run(&["validate", "demo"])
}

#[test]
fn effort_hint_reaches_markdown_and_native_task_rows() {
    let d = Driver::new("1", None);
    d.approve_md(MD);
    let row = &d.repo.run(&["next", "demo", "--task", "T1"])["tasks"][0];
    assert_eq!(row["task"]["effort"], "judgement", "{row}");

    let d = Driver::new("1", Some("[checks]\ndocs = ['true']"));
    d.start(TOML);
    let handoff = d
        .repo
        .run(&["handoff", "demo", "T1", "--role", "implementer"]);
    assert_eq!(handoff["tasks"][0]["task"]["effort"], "mechanical");
    let next = d.repo.run(&["next", "demo", "--task", "T1"]);
    assert_eq!(next["tasks"][0]["task"]["effort"], "mechanical");
}

#[test]
fn unsupported_or_conflicting_plan_fields_fail_validation() {
    for (plan, needle) in [
        (
            MD.replace("**Effort**: judgement", "**Effort**: hard"),
            "unsupported effort",
        ),
        (
            MD.replace("## Summary", "- **Review**: strict\n\n## Summary"),
            "unsupported review policy",
        ),
        (
            MD.replace(
                "## Summary",
                "- **Review**: cross-family\n- **Review**: none\n\n## Summary",
            ),
            "ambiguous Review",
        ),
        (
            MD.replace(
                "- **Effort**: judgement",
                "- **Effort**: judgement\n- **Effort**: mechanical",
            ),
            "ambiguous Effort",
        ),
        (
            MD.replace("- **Effort**: judgement", "- **Effort**:"),
            "ambiguous Effort",
        ),
    ] {
        let d = Driver::new("1", None);
        let report = verdict(&d, &plan);
        assert_eq!(report["verdict"], "errors", "{report}");
        assert!(report["findings"].to_string().contains(needle), "{report}");
    }
    let d = Driver::new("1", None);
    let plan = MD.replace("## Summary", "- **Review**: cross-family\n\n## Summary");
    assert_eq!(verdict(&d, &plan)["verdict"], "ok");
    // The field is read from the preamble only, never from task text, and
    // prose with the same words in an older plan stays prose.
    let d = Driver::new("1", None);
    let plan = MD
        .replace(
            "Make the change.",
            "Make the change.\n- **Review**: strict\nEffort: 2h",
        )
        .replace(
            "## Summary",
            "Review: pending\n- Effort: high\n\n## Summary",
        );
    assert_eq!(verdict(&d, &plan)["verdict"], "ok");

    let d = Driver::new("1", None);
    fs::create_dir_all(d.repo.dir()).unwrap();
    let raw = TOML.replace("\"mechanical\"", "\"hard\"");
    fs::write(d.repo.dir().join("plan.toml"), raw).unwrap();
    d.repo
        .fails(&["validate", "demo"], "unknown variant `hard`");
    let raw = TOML.replace("[[task]]", "review = \"loose\"\n[[task]]");
    fs::write(d.repo.dir().join("plan.toml"), raw).unwrap();
    d.repo
        .fails(&["validate", "demo"], "unknown variant `loose`");
}

#[test]
fn task_edits_set_and_clear_the_hint_and_plans_without_it_keep_their_digest() {
    let d = Driver::new("1", None);
    d.repo.run(&["session", "add", "demo", "--apply"]);
    commit(&d.repo.root);
    let before = d.repo.run(&["validate", "demo"])["digest"].clone();
    let shown = d.repo.run(&["plan", "show", "demo"]);
    assert!(shown["plan"].get("review").is_none(), "{shown}");
    assert!(shown["plan"]["task"][0].get("effort").is_none(), "{shown}");
    d.repo
        .apply_edit(&["task", "update", "demo", "T1", "--effort", "judgement"]);
    let shown = d.repo.run(&["plan", "show", "demo"]);
    assert_eq!(shown["plan"]["task"][0]["effort"], "judgement");
    assert_ne!(shown["digest"], before);
    d.repo.fails(
        &[
            "task",
            "update",
            "demo",
            "T1",
            "--effort",
            "mechanical",
            "--clear",
            "effort",
        ],
        "cannot set and clear effort",
    );
    d.repo
        .apply_edit(&["task", "update", "demo", "T1", "--clear", "effort"]);
    assert_eq!(d.repo.run(&["plan", "show", "demo"])["digest"], before);
    d.repo.apply_edit(&[
        "task",
        "add",
        "demo",
        "T2",
        "--title",
        "Check usage",
        "--kind",
        "test",
        "--owns",
        "usage",
        "--verify",
        "docs",
        "--effort",
        "mechanical",
    ]);
    let shown = d.repo.run(&["plan", "show", "demo"]);
    assert_eq!(shown["plan"]["task"][1]["effort"], "mechanical");
}

fn repository_default(d: &Driver, raw: &str) {
    let file = d.repo.root.join(".forge/review.toml");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, raw).unwrap();
    commit(&d.repo.root);
}

fn pinned(d: &Driver) -> Option<Value> {
    let report = fs::read_to_string(d.repo.dir().join("validation.md")).unwrap();
    report
        .lines()
        .find_map(|l| l.strip_prefix("Review policy: "))
        .map(|raw| serde_json::from_str(raw).unwrap())
}

fn opted_in(plan: &str) -> String {
    plan.replace("## Summary", "- **Review**: cross-family\n\n## Summary")
}

#[test]
fn validation_pins_the_repository_default_the_plan_opt_in_or_both() {
    for (file, opt_in, expected) in [
        (
            Some("cross_family = true\n[families]\nauthor = \"Claude\"\n"),
            false,
            Some(
                serde_json::json!({"cross_family":true,"source":"repository","families":{"author":"claude"}}),
            ),
        ),
        (
            None,
            true,
            Some(serde_json::json!({"cross_family":true,"source":"plan","families":{}})),
        ),
        (
            Some("cross_family = true\n"),
            true,
            Some(serde_json::json!({"cross_family":true,"source":"both","families":{}})),
        ),
        (
            Some("[families]\nauthor = \"gpt\"\n"),
            false,
            Some(
                serde_json::json!({"cross_family":false,"source":"none","families":{"author":"gpt"}}),
            ),
        ),
        (None, false, None),
    ] {
        let d = Driver::new("1", None);
        if let Some(raw) = file {
            repository_default(&d, raw);
        }
        let plan = if opt_in { opted_in(MD) } else { MD.into() };
        let base = d.draft_md(&plan);
        let check = d.repo.run(&["validate", "demo", "--apply"]);
        assert_eq!(check.get("review"), expected.as_ref(), "{check}");
        commit(&d.repo.root);
        let digest = check["digest"].as_str().unwrap();
        d.repo.run(&[
            "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
        ]);
        commit(&d.repo.root);
        let first = d.run();
        assert_eq!(pinned(&d), expected);
        assert_eq!(first["requests"][0]["request"], "implement", "{first}");
        let report = d.repo.run(&["validate", "demo"]);
        assert_eq!(report["phase"], "active", "{report}");
    }
}

#[test]
fn changed_or_malformed_review_configuration_blocks_approval() {
    // A file added or removed after validation is named at approval, also
    // when it switches nothing on.
    for present in [false, true] {
        let d = Driver::new("1", None);
        if present {
            repository_default(&d, "cross_family = false\n");
        }
        let base = d.draft_md(MD);
        let check = d.repo.run(&["validate", "demo", "--apply"]);
        commit(&d.repo.root);
        if present {
            fs::remove_file(d.repo.root.join(".forge/review.toml")).unwrap();
            commit(&d.repo.root);
        } else {
            repository_default(&d, "cross_family = false\n");
        }
        assert_eq!(d.repo.run(&["validate", "demo"])["stale"], true);
        let digest = check["digest"].as_str().unwrap();
        d.repo.fails(
            &[
                "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
            ],
            "changed after validation",
        );
    }

    let d = Driver::new("1", None);
    repository_default(&d, "cross_family = false\n");
    let base = d.draft_md(MD);
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    commit(&d.repo.root);
    repository_default(&d, "cross_family = true\n");
    let preview = d.repo.run(&["validate", "demo"]);
    assert_eq!(preview["stale"], true, "{preview}");
    assert_eq!(preview["phase"], "stale");
    d.repo.fails(
        &[
            "approve",
            "demo",
            "--digest",
            check["digest"].as_str().unwrap(),
            "--base",
            &base,
            "--by",
            "owner",
        ],
        "changed after validation",
    );
    assert!(!d.repo.dir().join("events").exists());
    for (raw, needle) in [
        ("cross_family = \"yes\"\n", "invalid type"),
        ("strict = true\n", "unknown field `strict`"),
        (
            "[families]\n\"bad actor\" = \"claude\"\n",
            "invalid identifier",
        ),
        ("[families]\nauthor = \"gpt 5\"\n", "invalid family"),
    ] {
        repository_default(&d, raw);
        let report = d.repo.run(&["validate", "demo"]);
        assert_eq!(report["verdict"], "errors", "{report}");
        let finding = &report["findings"][0];
        assert_eq!(finding["code"], "review", "{report}");
        assert!(
            finding["message"].as_str().unwrap().contains(needle),
            "{report}"
        );
    }
}

#[test]
fn native_plans_must_declare_a_required_repository_default() {
    let d = Driver::new("1", None);
    repository_default(&d, "cross_family = true\n");
    fs::create_dir_all(d.repo.dir()).unwrap();
    let plan = d.repo.dir().join("plan.toml");
    fs::write(&plan, TOML).unwrap();
    d.repo
        .fails(&["plan", "demo"], "requires cross-family review");
    fs::write(
        &plan,
        TOML.replace("[[task]]", "review = \"cross-family\"\n[[task]]"),
    )
    .unwrap();
    d.repo.publish();
    assert_eq!(
        d.repo.run(&["plan", "show", "demo"])["plan"]["review"],
        "cross-family"
    );
}

const PAIR: &str = r#"version = 1
title = "Document software"
review = "cross-family"
[[task]]
id = "T1"
title = "Update usage"
kind = "docs"
owns = ["README.md"]
depends = []
verify = ["docs"]
[[task]]
id = "T2"
title = "Update guide"
kind = "docs"
owns = ["GUIDE.md"]
depends = []
verify = ["docs"]
"#;

/// Publish a native plan and dispatch every task to `alice`.
fn dispatched(d: &Driver, plan: &str) -> Vec<std::path::PathBuf> {
    fs::create_dir_all(d.repo.dir()).unwrap();
    fs::write(d.repo.dir().join("plan.toml"), plan).unwrap();
    d.repo.publish();
    let wave = d
        .repo
        .run(&["dispatch", "demo", "--by", "alice", "--apply"]);
    commit(&d.repo.root);
    wave["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["path"].as_str().unwrap().into())
        .collect()
}

fn change(path: &std::path::Path, file: &str, content: &str) -> String {
    fs::write(path.join(file), content).unwrap();
    commit(path)
}

/// Record a manual review; expect `error` or commit the event.
fn review(
    d: &Driver,
    task: &str,
    rev: &str,
    decision: &str,
    by: &str,
    family: Option<&str>,
    error: Option<&str>,
) {
    let mut args = vec![
        "review",
        "demo",
        task,
        decision,
        "--by",
        by,
        "--revision",
        rev,
        "--note",
        "checked",
    ];
    if let Some(family) = family {
        args.extend(["--family", family]);
    }
    match error {
        Some(needle) => d.repo.fails(&args, needle),
        None => {
            d.repo.run(&args);
            commit(&d.repo.root);
        }
    }
}

#[test]
fn manual_reviews_need_a_distinct_family_or_a_human_under_the_rule() {
    let d = Driver::new("1", None);
    repository_default(
        &d,
        "[families]\nalice = \"claude\"\npeer = \"Claude\"\nother = \"gpt\"\nlee = \"human\"\n",
    );
    let paths = dispatched(&d, PAIR);
    let rev = change(&paths[0], "README.md", "usage");
    d.repo.fails(
        &["submit", "demo", "T1", "--by", "alice", "--family", "gpt"],
        "contradicts the mapped family claude",
    );
    d.repo.run(&["submit", "demo", "T1", "--by", "alice"]);
    commit(&d.repo.root);
    for (by, family, needle) in [
        ("peer", None, "other than claude"),
        ("peer", Some("claude"), "other than claude"),
        ("stranger", None, "requires the reviewer's family"),
        ("stranger", Some("human"), "must be assigned"),
        ("other", Some("gemini"), "contradicts the mapped family gpt"),
    ] {
        review(&d, "T1", &rev, "approve", by, family, Some(needle));
    }
    // Requesting changes needs no family.
    review(&d, "T1", &rev, "changes", "peer", None, None);
    let rev = change(&paths[0], "README.md", "usage, revised");
    d.repo.run(&["submit", "demo", "T1", "--by", "alice"]);
    commit(&d.repo.root);
    review(&d, "T1", &rev, "approve", "other", None, None);
    let progress = &d.repo.run(&["status", "demo"])["tasks"][0]["progress"];
    assert_eq!(progress["family"], "claude", "{progress}");
    assert_eq!(progress["reviewer_family"], "gpt", "{progress}");

    let rev = change(&paths[1], "GUIDE.md", "guide");
    d.repo.run(&[
        "submit", "demo", "T2", "--by", "alice", "--family", "CLAUDE",
    ]);
    commit(&d.repo.root);
    review(&d, "T2", &rev, "approve", "lee", None, None);
    let progress = &d.repo.run(&["status", "demo"])["tasks"][1]["progress"];
    assert_eq!(progress["reviewer_family"], "human", "{progress}");
}

#[test]
fn missing_families_block_only_under_the_rule_and_old_histories_replay() {
    let d = Driver::new("1", None);
    let plain = PAIR.replace("review = \"cross-family\"\n", "");
    let paths = dispatched(&d, &plain);
    let rev = change(&paths[0], "README.md", "usage");
    d.repo.run(&["submit", "demo", "T1", "--by", "alice"]);
    commit(&d.repo.root);
    review(&d, "T1", &rev, "approve", "peer", None, None);
    let events = d.repo.dir().join("events");
    for entry in fs::read_dir(&events).unwrap() {
        let raw = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!raw.contains("family"), "{raw}");
    }
    let status = d.repo.run(&["status", "demo"]);
    let progress = &status["tasks"][0]["progress"];
    assert_eq!(progress["reviewer"], "peer");
    assert!(progress.get("family").is_none(), "{progress}");
    // Families are recorded whenever they resolve, also without the rule.
    let rev = change(&paths[1], "GUIDE.md", "guide");
    d.repo.run(&[
        "submit", "demo", "T2", "--by", "alice", "--family", "claude",
    ]);
    commit(&d.repo.root);
    review(&d, "T2", &rev, "approve", "peer", Some("claude"), None);
    let progress = &d.repo.run(&["status", "demo"])["tasks"][1]["progress"];
    assert_eq!(progress["reviewer_family"], "claude", "{progress}");

    let d = Driver::new("1", None);
    let paths = dispatched(&d, PAIR);
    let rev = change(&paths[0], "README.md", "usage");
    d.repo.fails(
        &["submit", "demo", "T1", "--by", "alice"],
        "requires the implementer's family",
    );
    d.repo.run(&[
        "submit", "demo", "T1", "--by", "alice", "--family", "claude",
    ]);
    commit(&d.repo.root);
    review(
        &d,
        "T1",
        &rev,
        "approve",
        "peer",
        None,
        Some("requires the reviewer's family"),
    );
    review(&d, "T1", &rev, "approve", "peer", Some("gpt"), None);
}

#[test]
fn a_delegated_child_keeps_the_parent_rule() {
    let d = Driver::new("1", None);
    fs::create_dir_all(d.repo.dir()).unwrap();
    fs::write(
        d.repo.dir().join("plan.toml"),
        TOML.replace("[[task]]", "review = \"cross-family\"\n[[task]]"),
    )
    .unwrap();
    d.repo.publish();
    let preview = d.repo.run(&[
        "session", "add", "child", "--parent", "demo", "--task", "T1",
    ]);
    let child = preview["path"].as_str().unwrap().to_owned();
    d.repo.run(&[
        "task", "split", "demo", "T1", "--into", "child", "--by", "author", "--apply",
    ]);
    commit(&d.repo.root);
    let spec = std::path::Path::new(&child).join(".forge/sessions/child/plan.toml");
    let raw = fs::read_to_string(&spec).unwrap();
    assert!(raw.contains("review = \"cross-family\""), "{raw}");
    assert!(raw.contains("effort = \"mechanical\""), "{raw}");
    fs::write(&spec, raw.replace("review = \"cross-family\"\n", "")).unwrap();
    d.repo.fails(
        &["-C", &child, "plan", "child"],
        "must keep cross-family review",
    );
    fs::write(&spec, raw).unwrap();
    d.repo.run(&["-C", &child, "plan", "child"]);
}

const WAVE: &str = r#"# Plan — wave

## Summary

Deliver two reviewed changes.

## Tasks

### T1: Build the first change

- **Status**: pending
- **Category**: implementation
- **Depends on**: none
- **Files**: `first`
- **Effort**: mechanical

Make the first change.

Tests included: cover the first change.

### T2: Build the second change

- **Status**: pending
- **Category**: implementation
- **Depends on**: none
- **Files**: `second`

Make the second change.

Tests included: cover the second change.

## Execution batches

| Batch | Tasks | Strategy | Notes |
| ----- | ----- | -------- | ----- |
| B1 | T1, T2 | parallel | independent |
"#;

fn requests<'a>(run: &'a Value, kind: &str) -> Vec<&'a Value> {
    run["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["request"] == kind)
        .collect()
}

/// Send several task replies at once; expect `error` or return the run.
fn batch(d: &Driver, replies: &[(&Value, Value)], error: Option<&str>) -> Value {
    let body: Vec<_> = replies
        .iter()
        .map(|(req, reply)| {
            let mut reply = reply.clone();
            reply["request_id"] = req["request_id"].clone();
            reply
        })
        .collect();
    let path = d.repo.root.with_file_name("batch.json");
    fs::write(&path, Value::Array(body).to_string()).unwrap();
    let mut args: Vec<_> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", path.to_str().unwrap()]);
    match error {
        Some(needle) => {
            d.repo.fails(&args, needle);
            Value::Null
        }
        None => d.repo.run(&args),
    }
}

fn approve(by: &str) -> Value {
    serde_json::json!({"result":"reviewed","decision":"approve","by":by,"note":"checked"})
}

fn ids(run: &Value) -> Vec<Value> {
    run["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["request_id"].clone())
        .collect()
}

#[test]
fn execute_packets_carry_the_hint_and_policy_and_replies_obey_the_rule() {
    let d = Driver::new("2", None);
    repository_default(
        &d,
        "cross_family = true\n[families]\nauthor = \"claude\"\nreviewer = \"claude\"\nother = \"gpt\"\nlee = \"human\"\n",
    );
    let first = d.approve_md(WAVE);
    let work = requests(&first, "implement");
    assert_eq!(work.len(), 2, "{first}");
    assert_eq!(work[0]["effort"], "mechanical");
    assert!(work[1].get("effort").is_none(), "{first}");
    for req in &work {
        assert_eq!(req["review_policy"], "cross-family");
    }
    let file = std::path::Path::new(work[0]["worktree"].as_str().unwrap()).join("first");
    fs::write(&file, "first").unwrap();
    d.reply(
        work[0],
        serde_json::json!({"result":"implemented","family":"gpt"}),
        Some("contradicts the mapped family claude"),
    );
    assert_eq!(ids(&d.run()), ids(&first));
    d.implement(work[0], "first");
    let mut run = d.implement(work[1], "second");
    while let Some(check) = requests(&run, "verify").first().copied() {
        run = d.reply(
            check,
            serde_json::json!({"result":"verified","outcome":"pass","receipt":"test:passed"}),
            None,
        );
    }
    let reviews = requests(&run, "review");
    assert_eq!(reviews.len(), 2, "{run}");
    for req in &reviews {
        assert_eq!(req["family"], "claude", "{req}");
        assert_eq!(req["review_policy"], "cross-family");
    }
    let row = &d.repo.run(&["handoff", "demo", "T1", "--role", "reviewer"])["tasks"][0];
    assert_eq!(row["review_policy"], "cross-family", "{row}");
    assert_eq!(row["family"], "claude", "{row}");
    d.reply(reviews[0], approve("reviewer"), Some("other than claude"));
    assert_eq!(ids(&d.run()), ids(&run));
    for (by, needle) in [
        ("reviewer", "other than claude"),
        ("stranger", "requires the reviewer's family"),
    ] {
        batch(
            &d,
            &[(reviews[0], approve("other")), (reviews[1], approve(by))],
            Some(needle),
        );
        assert_eq!(ids(&d.run()), ids(&run));
    }
    let done = batch(
        &d,
        &[(reviews[0], approve("lee")), (reviews[1], approve("other"))],
        None,
    );
    assert_eq!(done["requests"][0]["request"], "handoff", "{done}");
    let status = d.repo.run(&["status", "demo"]);
    assert_eq!(status["tasks"][0]["progress"]["reviewer_family"], "human");
    assert_eq!(status["tasks"][1]["progress"]["reviewer_family"], "gpt");
}

#[test]
fn an_unmapped_implementer_must_report_a_family_under_the_rule() {
    let d = Driver::new("2", None);
    repository_default(&d, "cross_family = true\n[families]\nreviewer = \"gpt\"\n");
    let first = d.approve_md(WAVE);
    let work = requests(&first, "implement");
    for (req, name) in work.iter().zip(["first", "second"]) {
        let path = std::path::Path::new(req["worktree"].as_str().unwrap());
        fs::write(path.join(name), name).unwrap();
    }
    let bare = serde_json::json!({"result":"implemented"});
    batch(
        &d,
        &[(work[0], bare.clone()), (work[1], bare.clone())],
        Some("requires the implementer's family"),
    );
    d.reply(work[0], bare, Some("requires the implementer's family"));
    assert_eq!(ids(&d.run()), ids(&first));
    for (req, name) in work.iter().zip(["first", "second"]) {
        let path = std::path::Path::new(req["worktree"].as_str().unwrap());
        assert_eq!(git(path, &["rev-parse", "HEAD"]), req["revision"]);
        assert_eq!(git(path, &["status", "--porcelain"]), format!("?? {name}"));
    }
    let reported = serde_json::json!({"result":"implemented","family":"Claude"});
    let mut run = batch(
        &d,
        &[(work[0], reported.clone()), (work[1], reported)],
        None,
    );
    while let Some(check) = requests(&run, "verify").first().copied() {
        run = d.reply(
            check,
            serde_json::json!({"result":"verified","outcome":"pass","receipt":"test:passed"}),
            None,
        );
    }
    let reviews = requests(&run, "review");
    assert_eq!(reviews.len(), 2, "{run}");
    for req in &reviews {
        assert_eq!(req["family"], "claude", "{req}");
    }
    d.reply(
        reviews[0],
        serde_json::json!({"result":"reviewed","decision":"approve","by":"reviewer","note":"ok","family":"gemini"}),
        Some("contradicts the mapped family gpt"),
    );
    let done = batch(
        &d,
        &[
            (reviews[0], approve("reviewer")),
            (reviews[1], approve("reviewer")),
        ],
        None,
    );
    assert_eq!(done["requests"][0]["request"], "handoff", "{done}");
}
