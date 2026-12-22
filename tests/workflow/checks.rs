use super::{Driver, PLAN, Path, TestRepo, Value, commit, fs, git, json};

fn fixture(raw: &str) -> TestRepo {
    let repo = TestRepo::new();
    fs::create_dir_all(repo.dir()).unwrap();
    fs::write(repo.dir().join("checks.md"), raw).unwrap();
    commit(&repo.root);
    repo
}

#[test]
fn preview_tracks_committed_fences_and_rejects_ambiguous_input() {
    let repo = fixture(
        "## Reference\n````text\n```bash\nexit 1\n```\n````\n\n### Run\n~~~python\nprint(42)\n~~~\n```json\n{}\n```\n",
    );
    let preview = repo.run(&["checks", "demo"]);
    assert_eq!(preview["blocks"].as_array().unwrap().len(), 3);
    assert_eq!(preview["blocks"][0]["selected"], false);
    let block = &preview["blocks"][1];
    assert_eq!(block["heading"], "Run");
    assert_eq!(block["line"], 9);
    assert_eq!(block["selected"], true);
    assert_eq!(
        block["sha256"],
        format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(b"print(42)\n")
        )
    );
    assert_eq!(preview["blocks"][2]["executable"], false);
    assert!(!repo.root.join(".git/forge-checks").exists());
    for (block, needle) in [
        ("1", "not executable"),
        ("2,2", "strictly"),
        ("4", "existing"),
        ("0", "existing"),
    ] {
        repo.fails(&["checks", "demo", "--block", block], needle);
    }
    let digest = preview["digest"].as_str().unwrap();
    fs::write(repo.dir().join("checks.md"), "```bash\nexit 1\n").unwrap();
    assert_eq!(repo.run(&["checks", "demo"])["digest"], digest);
    repo.fails(
        &["checks", "demo", "--apply", "--digest", digest],
        "dirty checkout",
    );
    commit(&repo.root);
    repo.fails(&["checks", "demo"], "unclosed fence");
}

#[test]
fn checks_pin_selection_share_shell_state_and_stop_on_first_failure() {
    let repo = fixture(
        r#"# Reproduce
```bash
values=(one two)
```
Keep the same shell.
```bash
[[ ${values[1]} == two && $REV == "$FORGE_REVISION" ]]
echo "shared"
```
```python
import os
assert os.getenv("FORGE_SESSION") == "demo"
print("python")
```
```text
not code
```
```sh
exit 19
```
```bash
touch ../unexpected
```
"#,
    );
    let full = repo.run(&["checks", "demo"]);
    let preview = repo.run(&["checks", "demo", "--block", "1,2,3"]);
    let digest = preview["digest"].as_str().unwrap();
    assert_ne!(digest, full["digest"]);
    repo.fails(
        &["checks", "demo", "--apply", "--digest", digest],
        "digest changed",
    );
    let applied = repo.run(&[
        "checks", "demo", "--block", "1,2,3", "--apply", "--digest", digest,
    ]);
    assert_eq!(applied["outcome"], "pass");
    assert!(applied.get("reply").is_none());
    assert_eq!(applied["runs"][0]["blocks"], json!([1, 2]));
    let logs = repo.root.join(".git/forge-checks");
    for (index, expected) in ["shared\n", "python\n"].into_iter().enumerate() {
        let hash = applied["runs"][index]["log"].as_str().unwrap();
        let raw = fs::read(logs.join(format!("{hash}.log"))).unwrap();
        assert_eq!(raw, expected.as_bytes());
        assert_eq!(blake3::hash(&raw).to_hex().as_str(), hash);
    }
    let key = applied["receipt"]
        .as_str()
        .unwrap()
        .rsplit(':')
        .next()
        .unwrap();
    let raw = fs::read(logs.join(format!("{key}.json"))).unwrap();
    assert_eq!(blake3::hash(&raw).to_hex().as_str(), key);
    let manifest: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(manifest["runs"], applied["runs"]);
    assert_eq!(manifest["selected"], json!([1, 2, 3]));
    let failed = repo.call(
        &[
            "checks",
            "demo",
            "--apply",
            "--digest",
            full["digest"].as_str().unwrap(),
        ],
        false,
    );
    assert_eq!(failed["outcome"], "fail");
    assert_eq!(failed["runs"][2]["exit"], 19);
    assert_eq!(failed["runs"].as_array().unwrap().len(), 3);
    assert!(!repo.root.with_file_name("unexpected").exists());
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
    fs::write(repo.root.join("base"), "change").unwrap();
    commit(&repo.root);
    repo.fails(
        &[
            "checks", "demo", "--block", "1,2,3", "--apply", "--digest", digest,
        ],
        "digest changed",
    );
}

#[test]
fn checks_preserve_unexpected_edits_and_discard_the_result() {
    let repo = fixture("```sh\necho keep > unrelated\n```\n");
    let preview = repo.run(&["checks", "demo"]);
    repo.fails(
        &[
            "checks",
            "demo",
            "--apply",
            "--digest",
            preview["digest"].as_str().unwrap(),
        ],
        "dirty checkout",
    );
    assert_eq!(
        fs::read_to_string(repo.root.join("unrelated")).unwrap(),
        "keep\n"
    );
}

/// A shell command that prints a token, but does not hold it.
fn leak() -> (String, String) {
    let body = "aB3dE5gH7jK9mN1p".repeat(3)[..36].to_owned();
    let token = format!("gh{}_{body}", 'p');
    (format!("printf 'one\\ngh%s_%s\\n' p {body}"), token)
}

#[test]
fn a_secret_in_the_log_of_a_check_is_reported_beside_its_result() {
    let (command, token) = leak();
    let config = format!(
        "[checks]\ndocs = ['sh', '-c', \"\"\"{}\"\"\"]",
        command.replace('\\', "\\\\")
    );
    let d = Driver::new("1", Some(&config));
    let first = d.start(PLAN);
    let run = d.implement(&first["requests"][0], "text");
    let step = run["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["check"] == "docs")
        .unwrap();
    let finding = &step["log_findings"][0];
    assert_eq!(finding["rule"], "github-token", "{step}");
    let (log, line) = finding["place"].as_str().unwrap().split_once(':').unwrap();
    assert_eq!(line, "2");
    let raw = fs::read_to_string(d.repo.root.join(".git/forge-checks").join(log)).unwrap();
    assert!(raw.contains(&token));
    // The check passed, so the review is next, and only the log has it.
    assert_eq!(run["requests"][0]["request"], "review");
    assert!(!run.to_string().contains(&token));
    let events = git(&d.repo.root, &["log", "-p", "--format=%B"]);
    assert!(!events.contains(&token) && !events.contains("log_findings"));
}

#[test]
fn a_finding_is_reported_when_a_later_check_cannot_run() {
    let (command, token) = leak();
    let config = format!(
        "[checks]\ndocs = ['sh', '-c', \"\"\"{}\"\"\"]\ntest = ['/missing/program']",
        command.replace('\\', "\\\\")
    );
    let d = Driver::new("1", Some(&config));
    let verify = "verify = [\"docs\"]";
    assert!(PLAN.contains(verify));
    let first = d.start(&PLAN.replace(verify, "verify = [\"docs\", \"test\"]"));
    let request = &first["requests"][0];
    let worktree = Path::new(request["worktree"].as_str().unwrap());
    fs::write(worktree.join(request["owns"][0].as_str().unwrap()), "text").unwrap();
    let reply = json!({"request_id": request["request_id"], "result": "implemented"});
    let file = d.repo.root.with_file_name("reply.json");
    fs::write(&file, reply.to_string()).unwrap();
    let mut args: Vec<&str> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", file.to_str().unwrap()]);
    let out = d.repo.invoke(&args);
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    // The result of the first check is recorded, so it does not run again.
    assert!(
        text.contains("check docs: ") && text.contains(".log:2\tgithub-token"),
        "{text}"
    );
    assert!(!text.contains(&token));
}

#[test]
fn a_long_list_is_cut_and_a_broken_deny_list_stops_the_check() {
    let (_, token) = leak();
    let start = &token[4..38];
    let repo = fixture(&format!(
        "```sh\nfor i in 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31\n\
         do printf 'gh%s_%s%s\\n' p {start} $i; done\ntouch \"$HOME/ran\"\n```\n"
    ));
    let preview = repo.run(&["checks", "demo"]);
    let digest = preview["digest"].as_str().unwrap();
    let args = ["checks", "demo", "--apply", "--digest", digest];
    let home = repo.root.with_file_name("test-home");
    let list = home.join(".forge/secrets.toml");
    fs::create_dir_all(list.parent().unwrap()).unwrap();
    fs::write(&list, "damaged").unwrap();
    repo.fails(&args, "secrets.toml");
    assert!(!home.join("ran").exists());
    fs::remove_file(&list).unwrap();
    let run = &repo.run(&args)["runs"][0];
    assert!(home.join("ran").exists());
    assert_eq!(run["log_findings"].as_array().unwrap().len(), 20);
    assert_eq!(run["log_findings_omitted"], 2);
}

#[test]
fn checks_list_findings_in_their_logs_outside_the_receipt() {
    let (command, token) = leak();
    let repo = fixture(&format!(
        "```sh\n{command}\n```\n\n```bash\nhead -c 9 /dev/zero\n```\n"
    ));
    let preview = repo.run(&["checks", "demo"]);
    let digest = preview["digest"].as_str().unwrap();
    let args = ["checks", "demo", "--apply", "--digest", digest];
    let applied = repo.run(&args);
    assert_eq!(applied["outcome"], "pass");
    let runs = &applied["runs"];
    assert_eq!(runs[0]["log_findings"][0]["rule"], "github-token");
    assert!(runs[0].get("log_unscanned").is_none());
    assert_eq!(runs[1]["log_unscanned"], "binary");
    assert!(!applied.to_string().contains(&token));
    let receipt = applied["receipt"].as_str().unwrap();
    let key = receipt.rsplit(':').next().unwrap();
    let logs = repo.root.join(".git/forge-checks");
    let manifest = fs::read_to_string(logs.join(format!("{key}.json"))).unwrap();
    assert!(!manifest.contains("log_"), "{manifest}");
    assert_eq!(repo.run(&args)["receipt"], receipt);
}
