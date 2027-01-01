//! Optional usage reports in harness replies and their analytics.
use super::{Driver, PLAN, commit, git};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path, process::Command};

const MODEL_A: &str = "example-model-a";
const MODEL_B: &str = "example-model-b";
const KINDS: [&str; 4] = ["input", "output", "cache_read", "cache_write"];

fn usage(tokens: [Option<u64>; 4], cost: Option<&str>) -> Value {
    let mut out = json!({});
    for (key, count) in [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
    ]
    .into_iter()
    .zip(tokens)
    {
        if let Some(count) = count {
            out[key] = json!(count);
        }
    }
    if let Some(amount) = cost {
        out["cost"] = json!({"amount":amount,"currency":"USD"});
    }
    out
}

fn with(mut reply: Value, extra: Value) -> Value {
    for (key, value) in extra.as_object().unwrap() {
        reply[key] = value.clone();
    }
    reply
}

fn request<'a>(value: &'a Value, kind: &str, task: &str) -> &'a Value {
    value["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["request"] == kind && r["task"] == task)
        .unwrap_or_else(|| panic!("no {kind} request for {task}: {value}"))
}

/// Edit the task's file in its checkout, then reply with the extra members.
/// The content names the request, so every submission is a new revision.
fn implement(d: &Driver, req: &Value, extra: Value) -> Value {
    let tree = Path::new(req["worktree"].as_str().unwrap());
    let content = format!("usage {}", req["request_id"].as_str().unwrap());
    fs::write(tree.join(req["owns"][0].as_str().unwrap()), content).unwrap();
    d.reply(req, with(json!({"result":"implemented"}), extra), None)
}

fn verify(d: &Driver, req: &Value, outcome: &str) -> Value {
    d.reply(
        req,
        json!({"result":"verified","outcome":outcome,"receipt":"external-run-1"}),
        None,
    )
}

/// A plan of docs tasks T1.. with one file each, all independent.
fn plan(files: &[&str]) -> String {
    let mut raw = PLAN.to_owned();
    for (i, file) in files.iter().enumerate().skip(1) {
        let id = i + 1;
        raw.push_str(&format!(
            "[[task]]\nid = \"T{id}\"\ntitle = \"Docs {id}\"\nkind = \"docs\"\nowns = [\"{file}\"]\ndepends = []\nverify = [\"docs\"]\n"
        ));
    }
    raw
}

/// Implement, verify and review one task, each reply with a usage report.
fn reported() -> Driver {
    let d = Driver::new("1", None);
    let start = d.start(PLAN);
    let verify = implement(
        &d,
        &start["requests"][0],
        json!({"model":MODEL_A,
            "usage":usage([Some(1000), Some(200), Some(5000), Some(300)], Some("0.10"))}),
    );
    let review = d.reply(
        request(&verify, "verify", "T1"),
        json!({"result":"verified","outcome":"pass","receipt":"external-run-1","model":MODEL_B,
            "usage":usage([Some(100), Some(10), None, None], None)}),
        None,
    );
    let done = d.reply(
        request(&review, "review", "T1"),
        json!({"result":"reviewed","decision":"approve","by":"reviewer","note":"ok","model":MODEL_B,
            "usage":usage([Some(400), Some(50), Some(2000), None], Some("0.02"))}),
        None,
    );
    assert_eq!(done["status"], "done");
    d
}

fn events_in(dir: &Path) -> Vec<Value> {
    let mut names: Vec<_> = fs::read_dir(dir.join("events"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    names
        .iter()
        .map(|path| serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
        .collect()
}

fn actions(d: &Driver) -> Vec<Value> {
    events_in(&d.repo.dir())
        .into_iter()
        .map(|event| event["action"].clone())
        .collect()
}

/// Analytics as plain text, without `--json`.
fn text(d: &Driver, args: &[&str]) -> String {
    let root = &d.repo.root;
    let out = Command::new(env!("CARGO_BIN_EXE_forge"))
        .current_dir(root)
        .env("HOME", root.with_file_name("test-home"))
        .env("XDG_CONFIG_HOME", root.with_file_name("test-xdg"))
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

fn model<'a>(usage: &'a Value, name: &str) -> &'a Value {
    usage["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == name)
        .unwrap_or_else(|| panic!("no model {name}: {usage}"))
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

fn tasks_of(list: &Value) -> Vec<&str> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|r| r["task"].as_str().unwrap())
        .collect()
}

#[test]
fn replies_record_model_and_usage_on_their_work_events() {
    let d = reported();
    let reports: Vec<_> = actions(&d)
        .into_iter()
        .filter(|action| action.get("usage").is_some())
        .collect();
    let kinds: Vec<_> = reports
        .iter()
        .map(|a| a["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["submitted", "verified", "reviewed"]);
    // Exactly what was sent, with unreported members left out.
    assert_eq!(
        reports[0]["usage"],
        usage([Some(1000), Some(200), Some(5000), Some(300)], Some("0.10"))
    );
    assert_eq!(
        reports[1]["usage"],
        json!({"input_tokens":100,"output_tokens":10})
    );
    assert_eq!(
        reports[2]["usage"],
        usage([Some(400), Some(50), Some(2000), None], Some("0.02"))
    );
    let models: Vec<_> = reports.iter().map(|a| a["model"].clone()).collect();
    assert_eq!(models, [json!(MODEL_A), json!(MODEL_B), json!(MODEL_B)]);
}

#[test]
fn analytics_keeps_token_kinds_apart_and_ranks_each_on_its_own() {
    let d = Driver::new("2", None);
    let start = d.start(&plan(&["README.md", "EXAMPLE"]));
    // T1 leads output, T2 leads every other kind and any combined figure.
    implement(
        &d,
        request(&start, "implement", "T1"),
        json!({"model":MODEL_A,"usage":{"input_tokens":100,"output_tokens":9000,
            "cache_read_tokens":50,"cache_write_tokens":1,"cost":{"amount":"0.30","currency":"USD"}}}),
    );
    implement(
        &d,
        request(&start, "implement", "T2"),
        json!({"model":MODEL_A,"usage":{"input_tokens":5000,"output_tokens":10,
            "cache_read_tokens":80000,"cache_write_tokens":7,"cost":{"amount":"0.20","currency":"EUR"}}}),
    );
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    assert_eq!(
        keys(usage),
        BTreeSet::from([
            "cost", "events", "models", "omitted", "reported", "shares", "tasks", "tokens", "top"
        ])
    );
    assert_eq!(
        usage["tokens"],
        json!({"input":{"sum":5100,"reports":2},"output":{"sum":9010,"reports":2},
            "cache_read":{"sum":80050,"reports":2},"cache_write":{"sum":8,"reports":2}})
    );
    assert_eq!(tasks_of(&usage["top"]["output"]), ["T1", "T2"]);
    assert_eq!(tasks_of(&usage["tasks"]["output"]), ["T1", "T2"]);
    for kind in ["input", "cache_read", "cache_write"] {
        assert_eq!(tasks_of(&usage["top"][kind]), ["T2", "T1"], "{kind}");
        assert_eq!(tasks_of(&usage["tasks"][kind]), ["T2", "T1"], "{kind}");
    }
    assert_eq!(
        usage["top"]["output"][0]["tokens"],
        json!({"input":100,"output":9000,"cache_read":50,"cache_write":1})
    );
    assert_eq!(
        usage["tasks"]["output"][0]["tokens"],
        json!({"input":{"sum":100,"reports":1},"output":{"sum":9000,"reports":1},
            "cache_read":{"sum":50,"reports":1},"cache_write":{"sum":1,"reports":1}})
    );
    // Lists only per kind (plus cost): no combined ranking or figure.
    assert_eq!(keys(&usage["top"]), BTreeSet::from(KINDS));
    assert_eq!(keys(&usage["tasks"]), BTreeSet::from(KINDS));
    assert_eq!(
        keys(&model(usage, MODEL_A)["tokens"]),
        BTreeSet::from(KINDS)
    );
    // Two currencies: no cost ranking, and both totals stay apart.
    assert_eq!(
        usage["cost"]["reported"],
        json!([{"currency":"EUR","amount":"0.20","records":1},
            {"currency":"USD","amount":"0.30","records":1}])
    );
    let shown = text(&d, &["analytics", "demo"]);
    let section: Vec<_> = shown
        .lines()
        .skip_while(|line| !line.starts_with("Usage:"))
        .collect();
    assert!(!section.is_empty(), "{shown}");
    assert!(
        section
            .iter()
            .any(|l| l.contains("most output: demo/T1 9000 (1 reports)")),
        "{shown}"
    );
    assert!(
        section
            .iter()
            .all(|l| !l.contains("total") && !l.contains("most cost")),
        "{shown}"
    );
}

#[test]
fn analytics_reports_sums_shares_tasks_and_models() {
    let d = reported();
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    assert_eq!(usage["events"], 3);
    assert_eq!(usage["reported"], 3);
    assert_eq!(
        usage["tokens"],
        json!({"input":{"sum":1500,"reports":3},"output":{"sum":260,"reports":3},
            "cache_read":{"sum":7000,"reports":2},"cache_write":{"sum":300,"reports":1}})
    );
    // Shares only cover records that reported all four kinds.
    assert_eq!(
        usage["shares"],
        json!({"records":1,"input":"15.4","output":"3.1","cache_read":"76.9","cache_write":"4.6"})
    );
    let shown = text(&d, &["analytics", "demo"]);
    assert!(
        shown.contains("input: 1500 (3 reports, 15.4 % of 1 complete)"),
        "{shown}"
    );
    assert_eq!(usage["top"]["cache_write"].as_array().unwrap().len(), 1);
    let task = &usage["tasks"]["cache_read"][0];
    assert_eq!(task["task"], "T1");
    assert_eq!(task["attempts"], 1);
    assert_eq!(task["retries"], 0);
    assert_eq!(task["reviews"], 1);
    assert_eq!(task["verifications"], 1);
    assert_eq!(
        task["tokens"]["cache_read"],
        json!({"sum":7000,"reports":2})
    );
    assert_eq!(
        task["work"]["review"]["cache_read"],
        json!({"sum":2000,"reports":1})
    );
    assert_eq!(
        task["work"]["verify"]["cache_read"],
        json!({"sum":null,"reports":0})
    );
    // The verify reply has no cost, so no cost ranking is shown.
    assert!(usage["top"].get("cost").is_none());
    assert_eq!(
        usage["cost"]["reported"],
        json!([{"currency":"USD","amount":"0.12","records":2}])
    );
    let a = model(usage, MODEL_A);
    assert_eq!(a["submissions"], 1);
    assert_eq!(a["first_pass_approvals"], 1);
    assert_eq!(a["completed"], 1);
    assert_eq!(
        a["per_completed_task"]["cache_read"],
        json!({"mean":5000,"reports":1})
    );
    assert_eq!(
        a["per_completed_task"]["cost"]["reported"],
        json!([{"currency":"USD","mean":"0.10","records":1}])
    );
    let b = model(usage, MODEL_B);
    assert_eq!(b["replies"], 2);
    assert_eq!(b["submissions"], 0);
    assert_eq!(b["tokens"]["cache_write"], json!({"sum":null,"reports":0}));
    let tree = d.repo.run(&["analytics", "demo", "--recursive"]);
    assert_eq!(tree["usage"]["tokens"], usage["tokens"]);
    let shown = text(&d, &["analytics", "demo"]);
    assert!(shown.contains("cache read: 7000 (2 reports"), "{shown}");
    assert!(
        shown.contains("most cache read: demo/T1 7000 (2 reports)"),
        "{shown}"
    );
}

#[test]
fn retries_and_review_outcomes_attach_to_the_submitting_model() {
    let d = Driver::new("1", None);
    let start = d.start(PLAN);
    let first = implement(
        &d,
        &start["requests"][0],
        json!({"model":MODEL_A,"usage":{"input_tokens":100}}),
    );
    let fix = verify(&d, request(&first, "verify", "T1"), "fail");
    let second = implement(
        &d,
        request(&fix, "implement", "T1"),
        json!({"model":MODEL_B,"usage":{"input_tokens":200}}),
    );
    let review = verify(&d, request(&second, "verify", "T1"), "pass");
    let rework = d.review(request(&review, "review", "T1"), "changes");
    let third = implement(
        &d,
        request(&rework, "implement", "T1"),
        json!({"model":MODEL_B,"usage":{"input_tokens":300}}),
    );
    let review = verify(&d, request(&third, "verify", "T1"), "pass");
    let done = d.review(request(&review, "review", "T1"), "approve");
    assert_eq!(done["status"], "done");
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    let task = &usage["tasks"]["input"][0];
    assert_eq!(
        (
            &task["attempts"],
            &task["retries"],
            &task["reviews"],
            &task["verifications"]
        ),
        (&json!(3), &json!(2), &json!(2), &json!(3))
    );
    let attempts: Vec<_> = usage["top"]["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["attempt"].as_u64().unwrap())
        .collect();
    assert_eq!(attempts, [3, 2, 1]);
    let a = model(usage, MODEL_A);
    assert_eq!(a["submissions"], 1);
    assert_eq!(a["failed_checks"], 1);
    assert_eq!(a["change_requests"], 0);
    assert_eq!(a["first_pass_approvals"], 0);
    assert_eq!(a["completed"], 0);
    assert!(a.get("per_completed_task").is_none());
    let b = model(usage, MODEL_B);
    assert_eq!(b["submissions"], 2);
    assert_eq!(b["failed_checks"], 0);
    assert_eq!(b["change_requests"], 1);
    // Only the last submission was approved on its first review.
    assert_eq!(b["first_pass_approvals"], 1);
    assert_eq!(b["completed"], 1);
    assert_eq!(
        b["per_completed_task"]["input"],
        json!({"mean":300,"reports":1})
    );
}

#[test]
fn a_local_price_list_prices_reported_tokens() {
    let d = reported();
    let prices = d.repo.root.with_file_name("prices.toml");
    let path = prices.to_str().unwrap();
    let rates = |b: &str| {
        format!(
            "currency = \"USD\"\n[models.example-model-a]\ninput = \"3.00\"\noutput = \"15.00\"\ncache_read = \"0.30\"\ncache_write = \"3.75\"\n[models.example-model-b]\n{b}"
        )
    };
    fs::write(&prices, rates("input = \"1.00\"\noutput = \"5.00\"\n")).unwrap();
    let usage = &d.repo.run(&["analytics", "demo", "--prices", path])["usage"];
    // The review reported cache reads that have no price, so it stays unpriced.
    assert_eq!(
        usage["cost"]["priced"],
        json!({"totals":[{"currency":"USD","amount":"0.008775","records":2}],"unpriced":1})
    );
    // The review's reported cost and the verify's priced one cover every
    // record in one currency, so a cost ranking appears.
    assert_eq!(usage["top"]["cost"].as_array().unwrap().len(), 3);
    // Priced alone, the review (0.04045) would rank above the implementation
    // (0.008625); the reported costs (0.10, 0.02) decide instead.
    fs::write(
        &prices,
        rates("input = \"100.00\"\noutput = \"5.00\"\ncache_read = \"0.10\"\n"),
    )
    .unwrap();
    let usage = &d
        .repo
        .run(&["analytics", "demo", "--recursive", "--prices", path])["usage"];
    assert_eq!(usage["cost"]["priced"]["unpriced"], 0);
    let ranked: Vec<_> = usage["top"]["cost"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["work"].as_str().unwrap(), r["cost"].clone()))
        .collect();
    let cost = |reported: Option<&str>, priced: &str| {
        json!({"reported":reported.map(|a| json!({"amount":a,"currency":"USD"})),
            "priced":{"amount":priced,"currency":"USD"}})
    };
    assert_eq!(
        ranked,
        [
            ("implement", cost(Some("0.10"), "0.008625")),
            ("review", cost(Some("0.02"), "0.04045")),
            ("verify", cost(None, "0.01005")),
        ]
    );
    for (bad, error) in [
        ("currency = \"usd\"\n".to_owned(), "currency"),
        (
            "currency = \"USD\"\n[models.m]\ninput = \"1e3\"\n".into(),
            "price file: m.input: expected a decimal",
        ),
        (
            "currency = \"USD\"\nurl = \"https://example.invalid\"\n".into(),
            "unknown field",
        ),
        (
            "currency = \"USD\"\n[models.m]\ninput = \"1.00\"\nbatch = \"0.5\"\n".into(),
            "unknown field",
        ),
        (
            format!("currency = \"USD\"\n[models.\"{}\"]\n", "x".repeat(513)),
            "single-line",
        ),
    ] {
        fs::write(&prices, bad).unwrap();
        d.repo
            .fails(&["analytics", "demo", "--prices", path], error);
        d.repo.fails(
            &["analytics", "demo", "--recursive", "--prices", path],
            error,
        );
    }
}

#[test]
fn invalid_usage_rejects_the_reply_before_any_write() {
    let d = Driver::new("1", None);
    let start = d.start(PLAN);
    let implement = &start["requests"][0];
    let tree = Path::new(implement["worktree"].as_str().unwrap());
    fs::write(tree.join("README.md"), "usage").unwrap();
    let head = git(&d.repo.root, &["rev-parse", "HEAD"]);
    let task_head = git(tree, &["rev-parse", "HEAD"]);
    for (extra, error) in [
        (json!({"usage":{}}), "at least one"),
        (json!({"usage":{"tokens":5}}), "unknown field"),
        (json!({"usage":{"input_tokens":-1}}), "invalid value"),
        (json!({"usage":{"input_tokens":1.5}}), "floating point"),
        (
            json!({"usage":{"input_tokens":1_000_000_000_001_u64}}),
            "limited",
        ),
        (
            json!({"usage":{"cost":{"amount":"1e3","currency":"USD"}}}),
            "decimal",
        ),
        (
            json!({"usage":{"cost":{"amount":"0.5","currency":"usd"}}}),
            "currency",
        ),
        (json!({"usage":{"cost":{"amount":"0.5"}}}), "currency"),
        (json!({"model":" padded"}), "whitespace"),
        (json!({"model":""}), "single-line"),
        (json!({"model":"two\nlines"}), "single-line"),
        (json!({"model":"x".repeat(513)}), "single-line"),
    ] {
        d.reply(
            implement,
            with(json!({"result":"implemented"}), extra),
            Some(error),
        );
        assert_eq!(git(&d.repo.root, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(tree, &["rev-parse", "HEAD"]), task_head);
        assert!(git(tree, &["status", "--porcelain"]).contains("README.md"));
    }
}

#[test]
fn one_invalid_report_rejects_the_whole_batch() {
    let d = Driver::new("2", None);
    let start = d.start(&plan(&["README.md", "EXAMPLE"]));
    let reqs = [
        request(&start, "implement", "T1"),
        request(&start, "implement", "T2"),
    ];
    let trees: Vec<_> = reqs
        .iter()
        .map(|req| {
            let tree = Path::new(req["worktree"].as_str().unwrap()).to_owned();
            fs::write(tree.join(req["owns"][0].as_str().unwrap()), "usage").unwrap();
            (git(&tree, &["rev-parse", "HEAD"]), tree)
        })
        .collect();
    let head = git(&d.repo.root, &["rev-parse", "HEAD"]);
    let batch = |second: Value| {
        let replies = json!([
            {"request_id":reqs[0]["request_id"],"result":"implemented","model":MODEL_A,
                "usage":{"input_tokens":10}},
            with(json!({"request_id":reqs[1]["request_id"],"result":"implemented"}), second),
        ]);
        let path = d.repo.root.with_file_name("batch.json");
        fs::write(&path, replies.to_string()).unwrap();
        let mut args: Vec<String> = d.args.clone();
        args.extend(["--reply".into(), path.to_str().unwrap().into()]);
        args
    };
    let args = batch(json!({"usage":{}}));
    d.repo.fails(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        "at least one",
    );
    assert_eq!(git(&d.repo.root, &["rev-parse", "HEAD"]), head);
    for (task_head, tree) in &trees {
        assert_eq!(&git(tree, &["rev-parse", "HEAD"]), task_head);
        assert!(!git(tree, &["status", "--porcelain"]).is_empty());
    }
    assert!(actions(&d).iter().all(|a| a["type"] != "submitted"));
    let args = batch(json!({"model":MODEL_B}));
    let next = d
        .repo
        .run(&args.iter().map(String::as_str).collect::<Vec<_>>());
    request(&next, "verify", "T1");
    request(&next, "verify", "T2");
}

#[test]
fn split_and_handoff_replies_record_their_usage() {
    let d = Driver::new(
        "1",
        Some("[checks]\ndocs = ['git','diff','--check','HEAD']"),
    );
    let start = d.start(PLAN);
    let report = json!({"model":MODEL_A,"usage":{"input_tokens":70,"output_tokens":7}});
    d.reply(
        &start["requests"][0],
        with(
            json!({"result":"split","child":"sub","tasks":[
                {"id":"D1","title":"Child docs","kind":"docs","owns":["README.md"],
                    "verify":["docs"],"depends":[]}]}),
            report.clone(),
        ),
        None,
    );
    let delegated: Vec<_> = actions(&d)
        .into_iter()
        .filter(|a| a["type"] == "delegated")
        .collect();
    assert_eq!(delegated.len(), 1);
    assert_eq!(delegated[0]["model"], MODEL_A);
    assert_eq!(delegated[0]["usage"], report["usage"]);
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    assert_eq!(usage["top"]["input"][0]["work"], "split");

    let d = Driver::new("1", None);
    let next = handoff(&d);
    let report = json!({"model":MODEL_B,"usage":{"cache_read_tokens":900}});
    let done = d.reply(
        next["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["request"] == "handoff")
            .unwrap_or_else(|| panic!("no handoff request: {next}")),
        with(
            json!({"result":"handoff","by":"owner","pr":"https://example.invalid/pr/1"}),
            report.clone(),
        ),
        None,
    );
    assert_eq!(done["status"], "done");
    let handed: Vec<_> = actions(&d)
        .into_iter()
        .filter(|a| a["type"] == "handed_off")
        .collect();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0]["model"], MODEL_B);
    assert_eq!(handed[0]["usage"], report["usage"]);
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    let top = &usage["top"]["cache_read"][0];
    assert_eq!(
        (&top["work"], &top["task"]),
        (&json!("handoff"), &Value::Null)
    );
}

/// Run a one-task Markdown plan on its own branch up to the PR handoff.
fn handoff(d: &Driver) -> Value {
    let base = git(&d.repo.root, &["rev-parse", "HEAD"]);
    let input = d.repo.root.with_file_name("input.md");
    for (phase, raw) in [
        (
            "brainstorm",
            "# Brainstorm\n\n## Options\n\n### Option A: Small\n\n### Option B: Large\n",
        ),
        (
            "research",
            "# Research\n\n## Chosen direction\n\nA as selected by the owner.\n\n## Code map\n\n- `base` — entry point.\n",
        ),
        (
            "plan",
            "# Plan — demo\n\n## Summary\n\nWrite notes.\n\n## Tasks\n\n### T1: Write the notes\n\n- **Status**: pending\n- **Category**: docs\n- **Depends on**: none\n- **Files**: `notes`\n\nWrite the notes.\n\n## Execution batches\n\n| Batch | Tasks | Strategy | Notes |\n| ----- | ----- | -------- | ----- |\n| B1 | T1 | sequential | only |\n",
        ),
    ] {
        fs::write(&input, raw).unwrap();
        d.repo
            .run(&[phase, "demo", "--file", input.to_str().unwrap(), "--apply"]);
        commit(&d.repo.root);
    }
    let check = d.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok", "{check}");
    let digest = check["digest"].as_str().unwrap().to_owned();
    commit(&d.repo.root);
    d.repo.run(&[
        "approve", "demo", "--digest", &digest, "--base", &base, "--by", "owner",
    ]);
    commit(&d.repo.root);
    let start = d.run();
    let next = implement(d, request(&start, "implement", "T1"), json!({}));
    let next = verify(d, request(&next, "verify", "T1"), "pass");
    d.review(request(&next, "review", "T1"), "approve")
}

#[test]
fn per_completed_task_counts_only_completed_submissions_that_reported() {
    let d = Driver::new("1", None);
    let mut next = d.start(&plan(&["README.md", "EXAMPLE", "INDEX"]));
    for (task, extra) in [
        ("T1", json!({"model":MODEL_A,"usage":{"input_tokens":1000}})),
        // Completed without a report: it must not count as zero.
        ("T2", json!({"model":MODEL_A})),
    ] {
        let review = implement(&d, request(&next, "implement", task), extra);
        let review = verify(&d, request(&review, "verify", task), "pass");
        next = d.review(request(&review, "review", task), "approve");
    }
    // Still open: its usage counts in the totals but not per completed task.
    implement(
        &d,
        request(&next, "implement", "T3"),
        json!({"model":MODEL_A,"usage":{"input_tokens":1_000_000}}),
    );
    let t2 = actions(&d)
        .into_iter()
        .find(|a| a["type"] == "submitted" && a["task"] == "T2")
        .unwrap();
    assert_eq!(t2["model"], MODEL_A);
    assert!(t2.get("usage").is_none());
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    assert_eq!(
        usage["tokens"]["input"],
        json!({"sum":1_001_000,"reports":2})
    );
    let a = model(usage, MODEL_A);
    assert_eq!(a["submissions"], 3);
    assert_eq!(a["completed"], 2);
    let each = &a["per_completed_task"];
    assert_eq!(each["input"], json!({"mean":1000,"reports":1}));
    assert_eq!(each["output"], Value::Null);
    assert_eq!(each["cost"]["reported"], json!([]));
}

#[test]
fn sessions_without_reports_say_not_reported() {
    let d = Driver::new("1", None);
    let start = d.start(PLAN);
    d.implement(&start["requests"][0], "usage");
    let usage = &d.repo.run(&["analytics", "demo"])["usage"];
    assert_eq!(usage, &json!({"events":1,"reported":0}));
    assert!(text(&d, &["analytics", "demo"]).contains("Usage: not reported (1 work events)"));
    let all = actions(&d);
    let action = all.last().unwrap();
    assert_eq!(action["type"], "submitted");
    assert!(action.get("model").is_none() && action.get("usage").is_none());
}
