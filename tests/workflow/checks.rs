use super::{TestRepo, Value, commit, fs, git, json};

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
