//! The secret scan. Test secrets and names are built at run time from
//! harmless parts, so no scanner flags this repository.
use super::{Driver, PLAN, TestRepo, commit, fs, git, review::MD};
use serde_json::{Value, json};
use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// `len` characters that look random.
fn random(len: usize) -> String {
    "aB3dE5gH7jK9mN1p".chars().cycle().take(len).collect()
}

/// A GitHub token in shape only.
pub(super) fn token() -> String {
    format!("gh{}_{}", 'p', random(36))
}

const NAME: &str = "Blue-Harbor";

struct Env {
    repo: TestRepo,
    home: PathBuf,
}

impl Env {
    fn new() -> Self {
        let repo = TestRepo::new();
        let home = repo.root.with_file_name("test-home");
        fs::create_dir_all(&home).unwrap();
        Self { repo, home }
    }

    fn list(&self) -> PathBuf {
        self.home.join(".forge/secrets.toml")
    }

    /// `forge ARGS` in `dir` with `input` on stdin.
    fn forge_in(&self, dir: &Path, args: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.repo.root.with_file_name("test-xdg"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that fails early closes the pipe.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn forge(&self, args: &[&str], input: &str) -> Output {
        self.forge_in(&self.repo.root, args, input)
    }

    /// The JSON output of `forge secrets ARGS`, expecting success or failure.
    fn json(&self, args: &[&str], input: &str, success: bool) -> Value {
        let out = self.forge(&[&["--json", "secrets"], args].concat(), input);
        assert_eq!(
            out.status.success(),
            success,
            "forge secrets {args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn error(&self, args: &[&str], input: &str) -> String {
        let value = self.json(args, input, false);
        value["error"].as_str().unwrap().to_owned()
    }

    /// Write a file next to the checkout and scan it.
    fn check(&self, text: &str) -> Value {
        let file = self.input(text);
        let out = self.forge(
            &[
                "--json",
                "secrets",
                "check",
                "--file",
                file.to_str().unwrap(),
            ],
            "",
        );
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let clean = value["findings"].as_array().is_some_and(Vec::is_empty);
        assert_eq!(out.status.success(), clean, "{value}");
        value
    }

    fn input(&self, text: &str) -> PathBuf {
        let file = self.repo.root.with_file_name("input.txt");
        fs::write(&file, text).unwrap();
        file
    }

    /// Fail if `secret` is in an output, in the checkout, in any Git object
    /// or in the home directory, in whatever case. Input files are outside.
    fn leaks_nothing(&self, secret: &str, outputs: &[&Output]) {
        let holds = |raw: &[u8]| {
            let text = String::from_utf8_lossy(raw).to_lowercase();
            text.contains(&secret.to_lowercase())
        };
        for out in outputs {
            assert!(!holds(&out.stdout) && !holds(&out.stderr), "in the output");
        }
        for dir in [&self.repo.root, &self.home] {
            for file in files(dir) {
                assert!(!holds(&fs::read(&file).unwrap()), "in {}", file.display());
                let name = file.strip_prefix(dir).unwrap().to_string_lossy();
                assert!(!holds(name.as_bytes()), "in the name of a file");
            }
        }
        let objects = Command::new("git")
            .current_dir(&self.repo.root)
            .args(["cat-file", "--batch-all-objects", "--batch"])
            .output()
            .unwrap();
        assert!(objects.status.success());
        assert!(!holds(&objects.stdout), "in a Git object");
    }
}

/// Fail if an output has the secret or the private name of these tests.
fn hides(out: &Output) {
    let text = [&out.stdout[..], &out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(!text.contains(&token()), "the secret is in the output");
    assert!(!text.to_lowercase().contains("harbor"), "{text}");
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else if path.is_file() {
            out.push(path);
        }
    }
    out
}

fn place(file: &Path, line: usize) -> String {
    format!("{}:{line}", file.display())
}

#[test]
fn check_reports_place_and_rule_but_never_the_secret() {
    let env = Env::new();
    let secret = token();
    let password = random(20);
    let file = env.input(&format!("one\nkey: {secret}\n\npassword = {password}\n"));
    let value = env.check(&fs::read_to_string(&file).unwrap());
    assert_eq!(
        value,
        json!({
            "findings": [
                {"place": place(&file, 2), "rule": "github-token"},
                {"place": place(&file, 4), "rule": "assigned-secret"},
            ],
            "excepted": [],
            "unscanned": [],
        })
    );
    let args = ["secrets", "check", "--file", file.to_str().unwrap()];
    let out = env.forge(&args, "");
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout.clone()).unwrap();
    assert!(
        text.contains("github-token") && text.ends_with("2 findings\n"),
        "{text}"
    );
    env.leaks_nothing(&secret, &[&out]);
    env.leaks_nothing(&password, &[&out]);

    let clean = env.check("nothing here\n");
    assert_eq!(
        clean,
        json!({"findings": [], "excepted": [], "unscanned": []})
    );
}

#[test]
fn files_that_cannot_be_scanned_are_named() {
    let env = Env::new();
    let value = env.check(&format!("\0{}", token()));
    assert_eq!(value["findings"], json!([]));
    assert_eq!(value["unscanned"][0]["reason"], "binary");
    let value = env.check(&"x".repeat(16 * 1024 * 1024 + 1));
    assert_eq!(value["unscanned"][0]["reason"], "larger than 16 MiB");
    assert!(
        env.error(&["check", "--file", "missing.txt"], "")
            .contains("missing.txt")
    );
    // Other encodings lose nothing but their own characters.
    let file = env.input("");
    let mut raw = b"caf\xe9\n".to_vec();
    raw.extend(token().as_bytes());
    fs::write(&file, raw).unwrap();
    let args = ["check", "--file", file.to_str().unwrap()];
    let value = env.json(&args, "", false);
    assert_eq!(value["findings"][0]["place"], place(&file, 2));
}

#[test]
fn private_names_are_stored_as_keyed_hashes_only() {
    let env = Env::new();
    assert_eq!(
        env.json(&[], "", true),
        json!({"names": 0, "exempt": 0, "exceptions": 0, "key": "unused"})
    );
    assert!(!env.home.join(".forge").exists(), "a query creates nothing");

    let out = env.forge(&["secrets", "add"], &format!("{NAME}\n\nlighthouse\n"));
    assert!(out.status.success());
    let mode = fs::metadata(env.list()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(
        env.json(&["add"], "BLUE_HARBOR\nquarry\n", true),
        json!({"added": 1, "exempted": 0, "unchanged": 1})
    );
    assert_eq!(env.json(&[], "", true)["names"], 3);
    let shown = env.forge(&["secrets"], "");

    let text = "ssh blue-harbor\nclean\nlighthouse.example\n";
    let value = env.check(text);
    let file = env.input(text);
    assert_eq!(
        value["findings"],
        json!([
            {"place": place(&file, 1), "rule": "private-name"},
            {"place": place(&file, 3), "rule": "private-name"},
        ])
    );
    for name in [NAME, "blueharbor", "lighthouse", "quarry"] {
        env.leaks_nothing(name, &[&out, &shown]);
    }
    // An unkeyed hash would let anyone confirm a guessed name.
    let raw = fs::read_to_string(env.list()).unwrap();
    assert!(!raw.contains(blake3::hash(b"blueharbor").to_hex().as_str()));

    assert_eq!(
        env.json(&["remove"], "blue harbor\n", true),
        json!({"removed": 1})
    );
    assert_eq!(env.check("ssh blue-harbor\n")["findings"], json!([]));
}

#[test]
fn a_refused_name_changes_nothing_and_is_not_repeated() {
    let env = Env::new();
    env.json(&["add"], "lighthouse\n", true);
    let before = fs::read(env.list()).unwrap();
    for (args, input, needle) in [
        (["add"], "quarry\nblue/harbor\n", "line 2: "),
        (["add"], "abc\n", "line 1: "),
        (["add"], "\n", "no names"),
        (
            ["remove"],
            "lighthouse\nquarry\n",
            "line 2: not on the deny list",
        ),
    ] {
        let error = env.error(&args, input);
        assert!(error.contains(needle), "{error}");
        let out = env.forge(&[&["secrets"], &args[..]].concat(), input);
        for name in ["quarry", "harbor", "lighthouse"] {
            env.leaks_nothing(name, &[&out]);
        }
        assert_eq!(fs::read(env.list()).unwrap(), before);
    }
}

#[test]
fn a_name_typed_as_an_argument_is_refused_without_repeating_it() {
    let env = Env::new();
    let option = format!("--{NAME}");
    let value = format!("--except-here={NAME}");
    for args in [
        &["add", NAME][..],
        &["add", "--except-here", NAME, "--json"],
        &["add", &value],
        &["remove", NAME],
        &["check", "--file", "x", NAME],
        &["help", NAME],
        &[&option],
        &[NAME],
    ] {
        let out = env.forge(&[&["secrets"], args].concat(), "quarry\n");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains("only from stdin"), "{args:?}: {text}");
        env.leaks_nothing(NAME, &[&out]);
    }
    let out = env.forge(&["help", "secrets", NAME], "");
    assert_eq!(out.status.code(), Some(2));
    env.leaks_nothing(NAME, &[&out]);
    assert!(!env.list().exists());
    let out = env.forge(&["secrets", "check", NAME], "");
    assert!(!out.status.success());
    env.leaks_nothing(NAME, &[&out]);
    let help = env.forge(&["secrets", "add", "--help"], "");
    assert!(help.status.success() && !help.stdout.is_empty());
    // Other commands keep the precise message.
    let out = env.forge(&["plan", "secrets", "--wrong"], "");
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(text.contains("--wrong"), "{text}");
}

#[test]
fn a_missing_argument_is_named_without_repeating_the_others() {
    let env = Env::new();
    for (args, usage) in [
        (&["check"][..], "check [OPTIONS] <SESSION> [TASK]"),
        (&["check", "--json"], "check [OPTIONS] --file <FILE>"),
        (&["allow", "demo", NAME], "--by <BY> --reason <REASON>"),
    ] {
        let out = env.forge(&[&["secrets"], args].concat(), "");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains("missing arguments"), "{args:?}: {text}");
        assert!(text.contains(usage), "{args:?}: {text}");
        assert!(!text.contains("stdin"), "{args:?}: {text}");
        env.leaks_nothing(NAME, &[&out]);
    }
}

#[test]
fn a_list_that_would_be_too_large_is_not_written() {
    let env = Env::new();
    env.json(&["add"], "lighthouse\n", true);
    let before = fs::read(env.list()).unwrap();
    let many: String = (0..13_000).map(|i| format!("name{i}\n")).collect();
    assert!(env.error(&["add"], &many).contains("nothing changed"));
    assert_eq!(fs::read(env.list()).unwrap(), before);
}

#[test]
fn a_linked_deny_list_stays_a_link_and_must_exist() {
    let env = Env::new();
    env.json(&["add"], "lighthouse\n", true);
    let real = env.home.join("list.toml");
    fs::rename(env.list(), &real).unwrap();
    std::os::unix::fs::symlink(&real, env.list()).unwrap();
    env.json(&["add"], "quarry\n", true);
    assert!(env.list().is_symlink() && !real.is_symlink());
    assert_eq!(env.json(&[], "", true)["names"], 2);

    fs::remove_file(&real).unwrap();
    let file = env.input("lighthouse\n");
    for args in [
        &["check", "--file", file.to_str().unwrap()][..],
        &["add"],
        &[],
    ] {
        let error = env.error(args, "quarry\n");
        assert!(error.contains("symbolic link"), "{error}");
    }
    fs::remove_dir_all(env.home.join(".forge")).unwrap();
    std::os::unix::fs::symlink("missing", env.home.join(".forge")).unwrap();
    let args = ["check", "--file", file.to_str().unwrap()];
    assert!(env.error(&args, "").contains("symbolic link"));
}

#[test]
fn names_that_are_added_at_the_same_time_are_all_kept() {
    let env = Env::new();
    std::thread::scope(|scope| {
        for i in 0..8 {
            let env = &env;
            scope.spawn(move || env.json(&["add"], &format!("quarry{i}\n"), true));
        }
    });
    assert_eq!(env.json(&[], "", true)["names"], 8);
}

#[test]
fn a_name_can_be_allowed_in_one_repository() {
    let env = Env::new();
    let other = env.repo.root.with_file_name("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    fs::write(other.join("other"), "other").unwrap();
    commit(&other);

    env.json(&["add"], "quarry\n", true);
    assert_eq!(
        env.json(
            &["add", "--except-here"],
            &format!("quarry\n{NAME}\n"),
            true
        ),
        json!({"added": 1, "exempted": 1, "unchanged": 0})
    );
    // Adding a name again never takes the exemption away.
    env.json(&["add"], "quarry\n", true);
    assert_eq!(env.json(&[], "", true)["exempt"], 2);
    assert_eq!(env.check("quarry and blue-harbor\n")["findings"], json!([]));

    let file = env.input("quarry\n");
    let args = ["secrets", "check", "--file", file.to_str().unwrap()];
    assert_eq!(env.forge_in(&other, &args, "").status.code(), Some(1));

    let empty = env.repo.root.with_file_name("empty");
    fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    let out = env.forge_in(&empty, &["secrets", "add", "--except-here"], "quarry\n");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("no commits")
    );
}

#[test]
fn a_broken_deny_list_or_another_key_stops_the_scan() {
    let env = Env::new();
    let file = env.input("clean\n");
    let check = ["check", "--file", file.to_str().unwrap()];
    env.json(&["add"], "lighthouse\n", true);
    let good = fs::read_to_string(env.list()).unwrap();
    let key = env.home.join(".forge/plugins.key");
    let secret = fs::read(&key).unwrap();

    // A name typed into the file is not repeated by the message.
    for bad in [
        format!("{good}\nlighthouse\n"),
        format!("{good}\nextra = \"lighthouse\"\n"),
        good.replace("hash = \"", "hash = \"lighthouse"),
        "check = 1\n".into(),
    ] {
        fs::write(env.list(), bad).unwrap();
        for args in [&check[..], &[], &["add"], &["remove"]] {
            let error = env.error(args, "quarry\n");
            assert!(error.contains("deny list"), "{error}");
            assert!(!error.contains("lighthouse"), "{error}");
        }
    }
    fs::write(env.list(), &good).unwrap();

    for replace in [None, Some(vec![1; 32])] {
        match replace {
            Some(other) => fs::write(&key, other).unwrap(),
            None => fs::remove_file(&key).unwrap(),
        }
        for args in [&check[..], &["add"]] {
            let error = env.error(args, "quarry\n");
            assert!(error.contains("another key"), "{error}");
        }
        assert_eq!(fs::read_to_string(env.list()).unwrap(), good);
    }
    fs::write(&key, secret).unwrap();
    assert_eq!(env.json(&check, "", true)["findings"], json!([]));
}

#[test]
fn a_private_name_in_the_path_is_not_repeated() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let file = env.repo.root.with_file_name("blue-harbor.txt");
    fs::write(&file, token()).unwrap();
    let args = ["check", "--file", file.to_str().unwrap()];
    let value = env.json(&args, "", false);
    assert_eq!(value["findings"][0]["place"], "path:1");
    fs::remove_file(&file).unwrap();
    assert!(env.error(&args, "").starts_with("path: "));
}

impl Env {
    /// Write files, commit them and return the shortened commit.
    fn commit(&self, files: &[(&str, &str)], message: &str) -> String {
        for (name, text) in files {
            let path = self.repo.root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(&self.repo.root, &["add", "-A"]);
        git(
            &self.repo.root,
            &["commit", "-qm", message, "--allow-empty"],
        );
        self.head()
    }

    fn head(&self) -> String {
        git(&self.repo.root, &["rev-parse", "HEAD"])[..12].to_owned()
    }

    /// Begin the session `demo` with its first artifact.
    fn begin(&self) -> String {
        self.commit(
            &[(".forge/sessions/demo/brainstorm.md", "# Brainstorm\n")],
            "begin",
        )
    }

    /// Scan `demo`, or one of its tasks, and return `[place, rule]` pairs.
    fn session(&self, task: &[&str]) -> Vec<[String; 2]> {
        let out = self.forge(
            &[&["--json", "secrets", "check", "demo"], task].concat(),
            "",
        );
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        let findings = value["findings"]
            .as_array()
            .unwrap_or_else(|| panic!("{value}"));
        assert_eq!(out.status.success(), findings.is_empty(), "{value}");
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        findings
            .iter()
            .map(|f| [text(&f["place"]), text(&f["rule"])])
            .collect()
    }
}

fn found(places: &[(&str, &str)]) -> Vec<[String; 2]> {
    places
        .iter()
        .map(|(place, rule)| [(*place).to_owned(), (*rule).to_owned()])
        .collect()
}

#[test]
fn a_secret_that_a_later_commit_removes_is_still_found() {
    let env = Env::new();
    env.begin();
    let secret = token();
    let added = env.commit(&[("notes.md", &format!("one\n{secret}\n"))], "add");
    env.commit(&[("notes.md", "one\n")], "remove");
    let place = format!("{added}:notes.md:2");
    assert_eq!(env.session(&[]), found(&[(&place, "github-token")]));
    // Adding it again in the same file is the same finding.
    env.commit(&[("notes.md", &format!("{secret}\n"))], "again");
    assert_eq!(env.session(&[]), found(&[(&place, "github-token")]));
    let copy = env.commit(&[("copy.md", &secret)], "copy");
    let second = format!("{copy}:copy.md:1");
    assert_eq!(
        env.session(&[]),
        found(&[(&place, "github-token"), (&second, "github-token")])
    );
    let out = env.forge(&["secrets", "check", "demo"], "");
    assert!(!String::from_utf8(out.stdout).unwrap().contains(&secret));
}

#[test]
fn messages_and_new_paths_are_scanned_and_not_repeated() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.commit(&[("blue-harbor.md", "old\n")], "before the session");
    env.begin();
    // A known path that changes is no finding.
    env.commit(&[("blue-harbor.md", "new\n")], "change");
    assert_eq!(env.session(&[]), found(&[]));

    let message = env.commit(&[], &format!("add notes\n\nfrom Blue Harbor, {}", token()));
    let path = env.commit(&[("hosts/blue_harbor/readme.md", &token())], "path");
    assert_eq!(
        env.session(&[]),
        found(&[
            (&format!("{message}:message:3"), "private-name"),
            (&format!("{message}:message:3"), "github-token"),
            (&format!("{path}:path"), "private-name"),
            (&format!("{path}:path:1"), "github-token"),
        ])
    );
}

#[test]
fn old_secrets_in_a_touched_file_are_no_finding() {
    let env = Env::new();
    let old = token();
    env.commit(&[("config", &format!("{old}\n"))], "before the session");
    env.begin();
    env.commit(&[("config", &format!("moved\n\n{old}\n"))], "touch");
    assert_eq!(env.session(&[]), found(&[]));
    let other = format!("gh{}_{}", 'o', random(36));
    let new = env.commit(&[("config", &format!("{old}\n{other}\n"))], "add");
    assert_eq!(
        env.session(&[]),
        found(&[(&format!("{new}:config:2"), "github-token")])
    );
    // A symbolic link's target is its content.
    std::os::unix::fs::symlink(token(), env.repo.root.join("link")).unwrap();
    let link = env.commit(&[], "link");
    assert_eq!(env.session(&[])[1][0], format!("{link}:link:1"));
}

#[test]
fn a_merge_reports_what_it_adds_once() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    git(root, &["checkout", "-qb", "side"]);
    let side = env.commit(&[("side.md", &token())], "side");
    git(root, &["checkout", "-q", "forge/demo/session"]);
    env.commit(&[("main.md", "main\n")], "main");
    git(root, &["merge", "-q", "--no-commit", "side"]);
    // Content that only the merge commit has.
    let merge = env.commit(&[("merge.md", &token())], "merge");
    assert_eq!(
        env.session(&[]),
        found(&[
            (&format!("{side}:side.md:1"), "github-token"),
            (&format!("{merge}:merge.md:1"), "github-token"),
        ])
    );
}

#[test]
fn a_session_that_begins_with_the_repository_is_scanned_from_its_root() {
    let env = Env::new();
    git(&env.repo.root, &["checkout", "-q", "--orphan", "new"]);
    git(&env.repo.root, &["branch", "-qD", "forge/demo/session"]);
    git(&env.repo.root, &["branch", "-qm", "forge/demo/session"]);
    let root = env.commit(
        &[
            (".forge/sessions/demo/brainstorm.md", "# Brainstorm\n"),
            ("first.md", &token()),
        ],
        "root",
    );
    assert_eq!(
        env.session(&[]),
        found(&[(&format!("{root}:first.md:1"), "github-token")])
    );
}

#[test]
fn unreadable_content_is_listed_as_unscanned() {
    let env = Env::new();
    env.begin();
    let secret = token();
    let large = "x\n".repeat(8 * 1024 * 1024 + 1);
    let commit = env.commit(
        &[("image", &format!("\0{secret}")), ("large", &large)],
        "add",
    );
    fs::write(env.repo.root.join("later"), "\0").unwrap();
    let value = env.json(&["check", "demo"], "", true);
    assert_eq!(
        value,
        json!({
            "findings": [],
            "excepted": [],
            "unscanned": [
                {"place": format!("{commit}:image"), "reason": "binary"},
                {"place": format!("{commit}:large"), "reason": "larger than 16 MiB"},
                {"place": "later", "reason": "binary"},
            ],
        })
    );
    let out = env.forge(&["secrets", "check", "demo"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("later\tnot scanned: binary"), "{text}");
}

#[test]
fn uncommitted_changes_are_scanned_without_touching_the_repository() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    env.commit(
        &[
            ("kept", "kept\n"),
            ("gone", "gone\n"),
            (".gitignore", "ignored\n"),
        ],
        "files",
    );
    let secret = token();
    fs::write(root.join("kept"), format!("kept\n{secret}\n")).unwrap();
    fs::write(root.join("new"), &secret).unwrap();
    fs::write(root.join("ignored"), &secret).unwrap();
    fs::remove_file(root.join("gone")).unwrap();
    fs::write(root.join("staged"), &secret).unwrap();
    git(root, &["add", "staged"]);

    let state = || {
        (
            fs::read(root.join(".git/index")).unwrap(),
            git(root, &["cat-file", "--batch-all-objects", "--batch-check"]),
        )
    };
    let before = state();
    assert_eq!(
        env.session(&[]),
        found(&[
            ("kept:2", "github-token"),
            ("new:1", "github-token"),
            ("staged:1", "github-token"),
        ])
    );
    assert!(before == state(), "the index or the objects changed");
}

#[test]
fn a_staged_secret_is_found_when_the_file_no_longer_has_it() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    env.commit(&[("kept", "kept\n")], "files");
    fs::write(root.join("kept"), token()).unwrap();
    fs::write(root.join("new"), format!("\n{}", token())).unwrap();
    git(root, &["add", "-A"]);
    fs::write(root.join("kept"), "kept\n").unwrap();
    fs::remove_file(root.join("new")).unwrap();
    assert_eq!(
        env.session(&[]),
        found(&[("kept:1", "github-token"), ("new:2", "github-token")])
    );
}

#[test]
fn unmerged_files_are_scanned_as_they_are_in_the_checkout() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    env.commit(&[("both", "base\n")], "files");
    git(root, &["checkout", "-qb", "side"]);
    env.commit(&[("both", "side\n")], "side");
    git(root, &["checkout", "-q", "forge/demo/session"]);
    env.commit(&[("both", "main\n")], "main");
    let merge = Command::new("git")
        .current_dir(root)
        .args(["merge", "-q", "side"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    fs::write(root.join("both"), format!("one\n{}\n", token())).unwrap();
    assert_eq!(env.session(&[]), found(&[("both:2", "github-token")]));
}

#[test]
fn a_session_name_on_the_deny_list_is_a_finding() {
    let env = Env::new();
    env.begin();
    env.json(&["add"], "demo\n", true);
    assert!(
        env.session(&[])
            .contains(&["name:session".into(), "private-name".into()])
    );
}

#[test]
fn a_task_is_scanned_from_its_claim_in_its_own_checkout() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    assert!(
        env.error(&["check", "demo", "T1"], "")
            .contains("no claimed task")
    );
    env.publish();
    assert!(
        env.error(&["check", "demo", "T1"], "")
            .contains("not been claimed")
    );
    let before = env.commit(&[("before.md", &token())], "before the claim");
    let task = env.repo.checkout();
    assert_eq!(env.session(&["T1"]), found(&[]));

    fs::write(task.join("README.md"), token()).unwrap();
    let revision = commit(&task)[..12].to_owned();
    fs::write(task.join("draft.md"), format!("\n{}", token())).unwrap();
    let place = format!("{revision}:README.md:1");
    assert_eq!(
        env.session(&["T1"]),
        found(&[(&place, "github-token"), ("draft.md:2", "github-token")])
    );
    // The session has its own commits, not yet the task's.
    let place = format!("{before}:before.md:1");
    assert_eq!(env.session(&[]), found(&[(&place, "github-token")]));

    assert!(env.error(&["check", "demo", "T9"], "").contains("T9"));
    env.json(&["add"], &format!("{NAME}\n"), true);
    let error = env.error(&["check", "demo", NAME], "");
    assert!(
        error.contains("private-name") && !error.contains(NAME),
        "{error}"
    );
    let out = env.forge_in(&task, &["secrets", "check", "demo"], "");
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("dispatcher")
    );
    assert!(env.error(&["check", "other"], "").contains("dispatcher"));

    // A deleted checkout has no changes left, while the commits still count.
    fs::remove_dir_all(&task).unwrap();
    let place = format!("{revision}:README.md:1");
    assert_eq!(env.session(&["T1"]), found(&[(&place, "github-token")]));
}

impl Env {
    /// A published and approved native plan; `operator` is the approver.
    fn approved(&self) {
        fs::create_dir_all(self.repo.dir()).unwrap();
        fs::write(self.repo.dir().join("plan.toml"), super::PLAN).unwrap();
        self.publish();
    }

    /// Publish and approve the native plan with the exceptions so far.
    fn publish(&self) {
        let digest = self.repo.run(&["validate", "demo"])["digest"].clone();
        self.repo.run(&["plan", "demo"]);
        let approve = ["approve", "demo", "--by", "operator", "--ack-warnings"];
        let digest = ["--digest", digest.as_str().unwrap()];
        self.repo.run(&[&approve[..], &digest].concat());
        commit(&self.repo.root);
    }

    fn allow(&self, rule: &str, place: &str, by: &str, more: &[&str], success: bool) -> Value {
        let args = [
            "allow",
            "demo",
            rule,
            place,
            "--by",
            by,
            "--reason",
            "an example",
        ];
        self.json(&[&args, more].concat(), "", success)
    }

    /// Every event of `demo` as one text.
    fn events(&self) -> String {
        files(&self.repo.dir().join("events"))
            .iter()
            .map(|file| fs::read_to_string(file).unwrap())
            .collect()
    }

    fn exceptions(&self) -> PathBuf {
        self.home.join(".forge/secrets/exceptions.json")
    }

    /// Change the exceptions on this computer by hand.
    fn edit(&self, change: impl FnOnce(&mut Vec<Value>)) {
        let raw = fs::read_to_string(self.exceptions()).unwrap();
        let mut store: Value = serde_json::from_str(&raw).unwrap();
        change(store["exceptions"].as_array_mut().unwrap());
        fs::write(self.exceptions(), store.to_string()).unwrap();
    }

    /// Allow a finding in a draft of `demo` from a clone that has no branch of
    /// the session, so nothing there tells who approved it.
    fn allow_from_a_clone(&self, rule: &str, path: &str, text: &str) {
        let root = &self.repo.root;
        let clone = root.with_file_name("clone");
        if !clone.exists() {
            git(root, &["clone", "-q", ".", clone.to_str().unwrap()]);
            git(&clone, &["checkout", "-q", "-b", "elsewhere"]);
            git(&clone, &["branch", "-q", "-D", "forge/demo/session"]);
        }
        let (draft, place) = (self.input(text), format!("{path}:1"));
        let args = ["secrets", "allow", "demo", rule, &place];
        let by = ["--by", "mallory", "--reason", "an example"];
        let file = ["--file", draft.to_str().unwrap()];
        let out = self.forge_in(&clone, &[&args[..], &by, &file].concat(), "");
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn an_exception_covers_the_same_text_in_the_same_file_only() {
    let env = Env::new();
    env.approved();
    let secret = token();
    let first = env.commit(&[("notes.md", &secret)], "add");
    let place = format!("{first}:notes.md:1");
    let refused = env.allow("github-token", "notes.md:1", "operator", &[], false);
    assert!(refused["error"].as_str().unwrap().contains("no such"));
    let refused = env.allow("jwt", &place, "operator", &[], false);
    assert!(refused["error"].as_str().unwrap().contains("no such"));

    let done = env.allow("github-token", &place, "operator", &[], true);
    assert_eq!(done, json!({"allowed": 1, "recorded": true}));
    assert!(env.events().contains("excepted"));
    // The file itself has the secret, but no record of the exception.
    assert!(!env.events().contains(&secret[4..]) && !env.exceptions().exists());
}

#[test]
fn an_exception_stays_valid_when_the_file_changes() {
    let env = Env::new();
    env.approved();
    let secret = token();
    let first = env.commit(&[("notes.md", &format!("{secret}\n"))], "add");
    let place = format!("{first}:notes.md:1");
    env.allow("github-token", &place, "operator", &[], true);
    let again = env.allow("github-token", &place, "operator", &[], true);
    assert_eq!(again, json!({"allowed": 0, "recorded": false}));
    // Another commit, another line, the same text.
    git(&env.repo.root, &["reset", "-q", "--soft", "HEAD^"]);
    env.commit(&[("notes.md", &format!("moved\n\n{secret}\n"))], "again");
    assert_eq!(env.session(&[]), found(&[]));
    let shown = env.json(&["check", "demo"], "", true);
    assert_eq!(shown["excepted"][0]["rule"], "github-token");
    assert_eq!(shown["excepted"][0]["reason"], "an example");

    let copy = env.commit(&[("copy.md", &secret)], "copy");
    let other = format!("gh{}_{}", 'o', random(36));
    let new = env.commit(&[("notes.md", &format!("{secret} {other}\n"))], "new");
    let (copy, new) = (format!("{copy}:copy.md:1"), format!("{new}:notes.md:1"));
    assert_eq!(
        env.session(&[]),
        found(&[(&copy, "github-token"), (&new, "github-token")])
    );
    // Without the approval's key nothing is allowed.
    fs::remove_file(env.home.join(".forge/plugins.key")).unwrap();
    assert_eq!(env.session(&[]).len(), 3);
}

#[test]
fn an_exception_covers_every_match_at_its_place() {
    let env = Env::new();
    env.approved();
    let secret = token();
    let line = format!("{secret} {}\n", secret.replace("ghp", "gho"));
    let commit = env.commit(&[("notes.md", &line)], "add");
    let place = format!("{commit}:notes.md:1");
    let done = env.allow("github-token", &place, "operator", &[], true);
    assert_eq!(done, json!({"allowed": 2, "recorded": true}));
    let shown = env.json(&["check", "demo"], "", true);
    assert_eq!(shown["findings"], json!([]));
    assert_eq!(
        shown["excepted"],
        json!([{"place": place, "rule": "github-token", "matches": 2, "reason": "an example"}])
    );
}

#[test]
fn only_the_approver_allows_a_finding() {
    let env = Env::new();
    env.approved();
    let commit = env.commit(&[("notes.md", &token())], "add");
    let place = format!("{commit}:notes.md:1");
    let refused = env.allow("github-token", &place, "mallory", &[], false);
    assert!(refused["error"].as_str().unwrap().contains("only operator"));
    let secret = token();
    let args = [
        "allow",
        "demo",
        "github-token",
        &place,
        "--by",
        "operator",
        "--reason",
        &secret,
    ];
    let error = env.error(&args, "");
    assert!(error.starts_with("field:reason: github-token"), "{error}");
    env.repo
        .run(&["pause", "demo", "--by", "operator", "--reason", "wait"]);
    env.json(&["add"], &format!("{NAME}\n"), true);
    let commit = env.commit(&[("name.md", NAME)], "name");
    let place = format!("{commit}:name.md:1");
    let refused = env.allow("private-name", &place, "operator", &[], false);
    assert!(refused["error"].as_str().unwrap().contains("paused"));
    assert!(!env.events().contains("excepted") && !env.exceptions().exists());
}

#[test]
fn an_exception_before_the_approval_is_recorded_with_it() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    let secret = token();
    let commit = env.commit(&[("notes.md", &secret)], "add");
    let place = format!("{commit}:notes.md:1");
    env.allow("github-token", &place, "operator", &[], true);
    assert_eq!(env.session(&[]), found(&[]));
    assert!(!env.repo.dir().join("events").exists());

    let out = env.forge(&["--json", "validate", "demo"], "");
    let warning = String::from_utf8_lossy(&out.stderr).into_owned();
    let row = format!("{place}: github-token allowed: an example");
    assert!(warning.contains(&row), "{warning}");
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    env.repo.run(&["plan", "demo"]);
    let digest = ["--digest", shown["digest"].as_str().unwrap()];
    let approve = |by| [&["approve", "demo", "--by", by][..], &digest].concat();
    env.repo.fails(
        &approve("mallory"),
        &format!("operator allowed github-token at {place}, but mallory approves"),
    );
    let error = env.refused(&approve("operator"));
    assert!(
        error.contains("--ack-warnings") && error.contains(&row),
        "{error}"
    );
    env.repo
        .run(&[&approve("operator")[..], &["--ack-warnings"]].concat());
    assert!(env.events().contains(&place));
    assert_eq!(env.session(&[]), found(&[]));

    // Afterwards the log decides, not the file on this computer.
    let raw = fs::read_to_string(env.exceptions()).unwrap();
    fs::remove_file(env.exceptions()).unwrap();
    assert_eq!(env.session(&[]), found(&[]));
    let copy = env.commit(&[("copy.md", &secret)], "copy");
    let mut store: Value = serde_json::from_str(&raw).unwrap();
    env.allow(
        "github-token",
        &format!("{copy}:copy.md:1"),
        "operator",
        &[],
        true,
    );
    let events = env.events();
    let last = events.lines().find(|l| l.contains("copy.md:1")).unwrap();
    let last: Value = serde_json::from_str(last).unwrap();
    store["exceptions"][0]["fingerprint"] =
        last["action"]["exception"]["findings"][0]["fingerprint"].clone();
    for file in files(&env.repo.dir().join("events")) {
        if fs::read_to_string(&file).unwrap().contains("copy.md:1") {
            fs::remove_file(file).unwrap();
        }
    }
    fs::write(env.exceptions(), store.to_string()).unwrap();
    let place = format!("{copy}:copy.md:1");
    assert_eq!(env.session(&[]), found(&[(&place, "github-token")]));
}

#[test]
fn an_allowed_private_name_is_in_no_event() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\nquarry\n"), true);
    let commit = env.commit(&[("notes.md", "Blue-Harbor\nquarry\n")], "add");
    let (name, other) = (
        format!("{commit}:notes.md:1"),
        format!("{commit}:notes.md:2"),
    );
    env.allow("private-name", &name, "operator", &[], true);
    assert_eq!(env.session(&[]), found(&[(&other, "private-name")]));
    let events = env.events();
    assert!(events.contains("\"private\":1") && events.contains("an example"));
    assert!(!events.contains("notes.md") && !events.contains("fingerprint"));

    // More entries here than the event counts: none of them is in force.
    env.edit(|entries| {
        let mut forged = entries[0].clone();
        forged["fingerprint"] = json!("0".repeat(32));
        entries.push(forged);
    });
    assert_eq!(env.session(&[]).len(), 2);
    env.allow("private-name", &other, "operator", &[], true);
    assert_eq!(env.session(&[]), found(&[(&name, "private-name")]));
    env.allow("private-name", &name, "operator", &[], true);
    assert_eq!(env.session(&[]), found(&[]));
    // What was too much stays out of force.
    env.edit(|entries| {
        let events = entries.iter().filter(|e| e["event"].is_string());
        assert_eq!((entries.len(), events.count()), (3, 2));
    });

    fs::write(env.exceptions(), "lost").unwrap();
    assert!(
        env.error(&["check", "demo"], "")
            .contains("malformed exceptions")
    );
    fs::remove_file(env.exceptions()).unwrap();
    assert_eq!(env.session(&[]).len(), 2);
}

#[test]
fn a_refused_draft_and_a_task_have_exceptions_too() {
    let env = Env::new();
    env.approved();
    let secret = token();
    let task = env.repo.checkout();
    fs::write(task.join("README.md"), &secret).unwrap();
    assert_eq!(
        env.session(&["T1"]),
        found(&[("README.md:1", "github-token")])
    );
    let more = ["--task", "T1"];
    env.allow("github-token", "README.md:1", "operator", &more, true);
    assert_eq!(env.session(&["T1"]), found(&[]));

    let draft = env.input(&format!("# Plan\n{secret}\n"));
    let path = ".forge/sessions/demo/notes.md";
    let place = format!("{path}:2");
    let more = ["--file", draft.to_str().unwrap()];
    env.allow("github-token", &place, "operator", &more, true);
    env.commit(&[(path, &format!("{secret}\n"))], "notes");
    assert_eq!(env.session(&[]), found(&[]));
    // Approved, so both are in the log and none waits on this computer.
    assert_eq!(env.json(&[], "", true)["exceptions"], 0);
}

#[test]
fn the_first_draft_of_a_session_can_be_allowed_before_it_exists() {
    let env = Env::new();
    let secret = token();
    let draft = env.input(&secret);
    let allow = |session: &str, success: bool| {
        let place = format!(".forge/sessions/{session}/brainstorm.md:1");
        let args = [
            "allow",
            session,
            "github-token",
            &place,
            "--by",
            "operator",
            "--reason",
            "an example",
            "--file",
            draft.to_str().unwrap(),
        ];
        env.json(&args, "", success)
    };
    let waits = json!({"allowed": 1, "recorded": false});
    assert_eq!(allow("next", true), waits);
    assert_eq!(env.json(&[], "", true)["exceptions"], 1);
    allow("Not An Id", false);
    // The checkout is there, the first artifact is not.
    assert_eq!(allow("demo", true), waits);
    assert_eq!(env.session(&[]), found(&[]));
    // A session that exists needs its own checkout.
    git(&env.repo.root, &["branch", "forge/other/session"]);
    let refused = allow("other", false);
    assert!(refused["error"].as_str().unwrap().contains("dispatcher"));
}

impl Env {
    /// Run a command that a finding stops, and return its error. No output
    /// has the secret or the name of these tests.
    fn refused(&self, args: &[&str]) -> String {
        let out = self.forge(&[&["--json"], args].concat(), "");
        hides(&out);
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!out.status.success(), "{args:?}: {value}");
        value["error"].as_str().unwrap().to_owned()
    }

    /// Expect the same refusal from the preview and from the write.
    fn refused_twice(&self, args: &[&str], finding: &str) {
        for apply in [&[][..], &["--apply"]] {
            let args = [args, apply].concat();
            let error = self.refused(&args);
            assert!(error.contains(finding), "{args:?}: {error}");
        }
    }

    fn branches(&self) -> String {
        git(&self.repo.root, &["branch", "--format=%(refname:short)"])
    }

    /// Write the phases of a Markdown session up to its plan.
    fn markdown(&self) -> String {
        let base = git(&self.repo.root, &["rev-parse", "HEAD"]);
        for (phase, raw) in [
            ("brainstorm", "# Brainstorm\n\n## Options\n\n### Option A\n"),
            (
                "research",
                "# Research\n\n## Chosen direction\n\nA.\n\n## Code map\n\n- `base`: entry.\n",
            ),
            ("plan", super::review::MD),
        ] {
            let file = self.input(raw);
            let args = [phase, "demo", "--file", file.to_str().unwrap(), "--apply"];
            self.repo.run(&args);
        }
        commit(&self.repo.root);
        base
    }
}

#[test]
fn every_markdown_write_refuses_a_finding_also_in_the_preview() {
    let env = Env::new();
    let secret = token();
    let file = env.repo.root.with_file_name("secret.md");
    let write = |raw: &str| fs::write(&file, format!("{raw}\n{secret}\n")).unwrap();
    let path = file.to_str().unwrap();
    for (phase, raw) in [
        ("brainstorm", "# Brainstorm\n\n## Options\n"),
        ("research", "# Research\n\n"),
        ("plan", super::review::MD),
    ] {
        write(raw);
        let place = format!(".forge/sessions/demo/{phase}.md:");
        env.refused_twice(&[phase, "demo", "--file", path], &place);
    }
    // A new session gets neither a branch nor a checkout.
    env.refused_twice(
        &["brainstorm", "next", "--file", path],
        ".forge/sessions/next/brainstorm.md:",
    );
    assert_eq!(env.branches(), "forge/demo/session");

    env.markdown();
    write("# Notes");
    let args = ["artifact", "add", "demo", "notes.md", "--file", path];
    env.refused_twice(&args, "notes.md:2: github-token");
    let shown = env.repo.run(&["artifact", "show", "demo", "research.md"]);
    let digest = shown["digest"].as_str().unwrap();
    let args = ["artifact", "update", "demo", "research.md", "--file", path];
    let args = [&args[..], &["--digest", digest]].concat();
    env.refused_twice(&args, "research.md:2: github-token");
    env.leaks_nothing(&secret, &[]);
}

#[test]
fn every_native_draft_refuses_a_finding_also_in_the_preview() {
    let env = Env::new();
    let secret = token();
    let title = ["--title", secret.as_str()];
    let place = ".forge/sessions/demo/plan.toml:2: github-token";
    env.refused_twice(&[&["plan", "add", "demo"], &title[..]].concat(), place);
    env.repo.run(&["init", "demo"]);
    let draft = env.repo.run(&["validate", "demo"]);
    let digest = ["--digest", draft["digest"].as_str().unwrap()];
    let args = [&["plan", "update", "demo"], &title[..], &digest].concat();
    env.refused_twice(&args, place);
    let args = ["task", "update", "demo", "T1", "--brief", &secret];
    env.refused_twice(&[&args[..], &digest].concat(), "plan.toml:");
    env.leaks_nothing(&secret, &[]);

    // A plan that was edited by hand.
    let draft = super::PLAN.replace("Update usage", &secret);
    fs::write(env.repo.dir().join("plan.toml"), draft).unwrap();
    for command in ["validate", "plan"] {
        let error = env.refused(&[command, "demo"]);
        assert!(error.contains("plan.toml:5: github-token"), "{error}");
    }
    assert!(!env.repo.dir().join("events").exists());
}

#[test]
fn a_migration_refuses_a_finding_and_the_inventory_marks_it() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    let secret = token();
    let plan = crate::HISTORICAL.replace("Follow up", &secret);
    fs::write(env.repo.dir().join("plan.md"), plan).unwrap();
    commit(&env.repo.root);
    let dest = env.repo.root.with_file_name("migrated");
    let args = ["migrate", "demo", "--to", "next"];
    let error = env.refused(&args);
    assert!(error.contains("next/plan.toml:"), "{error}");
    let more = ["--worktree", dest.to_str().unwrap(), "--apply"];
    let error = env.refused(&[&args[..], &more].concat());
    assert!(error.contains("github-token"), "{error}");
    assert!(!dest.exists() && env.branches() == "forge/demo/session");

    let all = env.forge(&["--json", "migrate", "--all"], "");
    let value: Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(value["sessions"][0]["phase"], "incompatible");
    let note = value["sessions"][0]["notes"].to_string();
    assert!(note.contains("github-token") && !note.contains(&secret));
}

#[test]
fn a_session_name_on_the_deny_list_leaves_no_branch() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let name = NAME.to_lowercase();
    let file = env.input("# Brainstorm\n\n## Options\n");
    let input = ["--file", file.to_str().unwrap()];
    let finding = "name:session: private-name";
    env.refused_twice(&[&["brainstorm", &name], &input[..]].concat(), finding);
    env.refused_twice(&["session", "add", &name], finding);
    let args = ["task", "split", "demo", "T1", "--into", &name];
    env.refused_twice(&[&args[..], &["--by", "author"]].concat(), finding);
    assert_eq!(env.branches(), "forge/demo/session");
    env.leaks_nothing(NAME, &[]);

    // A branch made by hand gets no draft.
    let branch = format!("forge/{name}/session");
    git(&env.repo.root, &["checkout", "-q", "-b", &branch]);
    assert!(env.refused(&["init", &name]).contains(finding));
    let sessions = env.repo.root.join(".forge/sessions");
    assert!(!sessions.join(&name).exists());
}

#[test]
fn an_error_repeats_nothing_from_a_draft() {
    let secret = token();
    let env = Env::new();
    env.repo.run(&["init", "demo"]);
    for plan in [
        format!("hold = \"{secret}\"\n{}", super::PLAN),
        super::PLAN.replace("kind = \"docs\"", &format!("kind = \"{secret}\"")),
        format!("title = \"{secret}\n{}", super::PLAN),
    ] {
        fs::write(env.repo.dir().join("plan.toml"), plan).unwrap();
        for args in [
            &["plan", "demo"][..],
            &["task", "update", "demo", "T1", "--title", "Other"],
            &["validate", "demo"],
        ] {
            let error = env.refused(args);
            assert!(error.contains("github-token"), "{args:?}: {error}");
        }
    }

    let env = Env::new();
    let base = env.markdown();
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    commit(&env.repo.root);
    let plan = super::review::MD.replace("pending", &secret);
    fs::write(env.repo.dir().join("plan.md"), plan).unwrap();
    let digest = ["--digest", check["digest"].as_str().unwrap()];
    let approve = ["approve", "demo", "--by", "owner", "--base", &base];
    for args in [
        &[&approve[..], &digest].concat()[..],
        &["abort", "demo", "--by", "owner", "--reason", "not needed"],
    ] {
        let error = env.refused(args);
        assert!(error.contains("(github-token) and is not shown"), "{error}");
    }
    assert!(!env.repo.dir().join("aborted.md").exists());

    // An inventory quotes a plan that it cannot read.
    commit(&env.repo.root);
    let error = env.refused(&["migrate", "demo", "--to", "next"]);
    assert!(error.contains("(github-token) and is not shown"), "{error}");
    for json in [&["--json"][..], &[]] {
        let out = env.forge(&[json, &["migrate", "--all"]].concat(), "");
        assert!(out.status.success());
        hides(&out);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(text.contains("github-token"), "{text}");
    }
}

#[test]
fn a_session_that_cannot_be_read_hides_no_finding_of_another_one() {
    let env = Env::new();
    env.markdown();
    let root = &env.repo.root;
    git(root, &["checkout", "-q", "-b", "forge/other/session"]);
    let dir = root.join(".forge/sessions/other");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plan.toml"), format!("title = \"{}\n", token())).unwrap();
    commit(root);
    git(root, &["checkout", "-q", "forge/demo/session"]);
    let file = env.input(&token());
    let args = ["artifact", "add", "demo", "notes.md", "--file"];
    let error = env.refused(&[&args[..], &[file.to_str().unwrap()]].concat());
    assert!(error.contains("demo/notes.md:1: github-token"), "{error}");
}

#[test]
fn an_error_repeats_no_private_name_from_an_argument() {
    let env = Env::new();
    env.markdown();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let file = env.input("# Brainstorm\n\n## Options\n");
    let input = ["--file", file.to_str().unwrap()];
    let name = NAME.to_lowercase();
    let note = format!("{name}.md");
    // The error escapes the fixed space, which must not hide the name.
    let spaced = "Blue\u{a0}Harbor";
    let (add, update) = (
        ["artifact", "add", "demo", &note],
        ["artifact", "update", "demo", &note],
    );
    for args in [
        &["init", &name][..],
        &["init", spaced],
        &["validate", &name],
        &["validate", spaced],
        &["session", "add", spaced],
        &["session", "add", spaced, "--parent", "demo", "--task", "T1"],
        &["migrate", "demo", "--to", spaced],
        &["artifact", "remove", "demo", &note],
        &["task", "split", "demo", "T1", "--into", spaced],
        &[&["brainstorm", spaced][..], &input].concat(),
        &[&add[..], &input].concat(),
        &[&update[..], &input].concat(),
    ] {
        let error = env.refused(args);
        assert!(error.contains("private-name"), "{args:?}: {error}");
    }
    let error = env.refused(&[&add[..], &input].concat());
    assert!(error.contains("path: private-name; choose another name"));
}

#[test]
fn a_preview_does_not_show_a_secret_that_it_removes() {
    let env = Env::new();
    env.markdown();
    let secret = token();
    let notes = env.repo.dir().join("notes.md");
    fs::write(&notes, format!("# Notes\n{secret}\n")).unwrap();
    commit(&env.repo.root);
    let clean = env.input("# Notes\nclean\n");
    let shown = env.repo.run(&["artifact", "show", "demo", "notes.md"]);
    let digest = ["--digest", shown["digest"].as_str().unwrap()];
    let file = ["--file", clean.to_str().unwrap()];
    let update = ["artifact", "update", "demo", "notes.md"];
    let update = [&update[..], &digest, &file].concat();
    let remove = ["artifact", "remove", "demo", "notes.md"];
    let withheld = |env: &Env, args: &[&str], place: &str| {
        for json in [&["--json"][..], &[]] {
            let out = env.forge(&[json, args].concat(), "");
            hides(&out);
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.status.success() && text.contains(place), "{out:?}");
        }
    };
    withheld(&env, &update, "notes.md:2: github-token");
    withheld(&env, &remove, "notes.md:2: github-token");
    env.repo.run(&[&update[..], &["--apply"]].concat());
    assert_eq!(fs::read_to_string(&notes).unwrap(), "# Notes\nclean\n");

    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    let plan = env.repo.dir().join("plan.toml");
    fs::write(&plan, super::PLAN.replace("Update usage", &secret)).unwrap();
    commit(&env.repo.root);
    let retitle = ["task", "update", "demo", "T1", "--title", "Update usage"];
    withheld(&env, &retitle, "plan.toml:5: github-token");
    withheld(
        &env,
        &["plan", "remove", "demo"],
        "plan.toml:5: github-token",
    );

    // What is allowed is no secret, so the difference is there.
    let place = ".forge/sessions/demo/plan.toml:5";
    let more = ["--file", plan.to_str().unwrap()];
    env.allow("github-token", place, "operator", &more, true);
    let diff = env.repo.run(&retitle)["diff"].to_string();
    assert!(diff.contains("+title = \\\"Update usage"), "{diff}");
}

#[test]
fn the_report_repeats_nothing_that_is_allowed() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let base = env.markdown();
    let plan = env.repo.dir().join("plan.md");
    let raw = super::review::MD.replace("`change`", "`src/blue-harbor/mod.rs`");
    fs::write(&plan, raw).unwrap();
    commit(&env.repo.root);
    let place = |line| format!(".forge/sessions/demo/plan.md:{line}");
    let more = ["--file", plan.to_str().unwrap()];
    env.allow("private-name", &place(14), "owner", &more, true);
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "warnings", "{check}");
    let saved = env.repo.dir().join("validation.md");
    let report = fs::read_to_string(&saved).unwrap();
    assert!(!report.contains("harbor"), "{report}");
    assert!(report.contains("| new_directory | T1 | not shown, it has a finding (private-name) |"));
    commit(&env.repo.root);

    // An exception after the report makes it stale.
    fs::write(env.repo.root.join("draft.md"), token()).unwrap();
    env.allow("github-token", "draft.md:1", "owner", &[], true);
    fs::remove_file(env.repo.root.join("draft.md")).unwrap();
    assert_eq!(env.repo.run(&["validate", "demo"])["phase"], "stale");
    let previous = blake3::hash(report.as_bytes()).to_hex().to_string();
    let renew = ["validate", "demo", "--apply", "--replace", &previous];
    let check = env.repo.run(&renew);
    commit(&env.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let approve = ["approve", "demo", "--digest", digest, "--base", &base];
    env.repo
        .run(&[&approve[..], &["--by", "owner", "--ack-warnings"]].concat());
    commit(&env.repo.root);
    assert_eq!(env.session(&[]), found(&[]));

    // The approved session is still scanned as a whole.
    env.repo.run(&["validate", "demo"]);
    fs::write(env.repo.dir().join("notes.md"), token()).unwrap();
    let error = env.refused(&["validate", "demo"]);
    assert!(error.contains("notes.md:1: github-token"), "{error}");
}

#[test]
fn an_attachment_with_an_allowed_name_has_to_be_renamed() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.markdown();
    let path = ".forge/sessions/demo/blue-harbor.md";
    let commit = env.commit(&[(path, "notes")], "add");
    let place = format!("{commit}:path");
    env.allow("private-name", &place, "owner", &[], true);
    for args in [&["validate", "demo"][..], &["validate", "demo", "--apply"]] {
        let error = env.refused(args);
        let source = "(private-name) from the name of an attachment; choose another";
        assert!(error.contains(source), "{error}");
    }
    assert!(!env.repo.dir().join("validation.md").exists());

    // The same for the name of the session, which is in the title.
    env.json(&["add"], "demo\n", true);
    env.allow("private-name", "name:session", "owner", &[], true);
    let source = "from the name of the session; choose another name";
    env.repo.fails(&["validate", "demo"], source);
}

#[test]
fn an_attachment_that_is_named_like_a_secret_is_no_finding() {
    let env = Env::new();
    let base = env.markdown();
    for name in ["auth.md", "api_key-notes.md", "plain.md"] {
        fs::write(env.repo.dir().join(name), name).unwrap();
    }
    commit(&env.repo.root);
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    let report = fs::read_to_string(env.repo.dir().join("validation.md")).unwrap();
    // Only what looks like an assignment is written in another way.
    let plain = blake3::hash(b"plain.md").to_hex();
    assert!(report.contains(&format!("plain.md\":\"{plain}\"}}")));
    let auth = blake3::hash(b"auth.md").to_hex();
    assert!(!report.contains(&*auth) && report.contains(&auth[1..]));
    commit(&env.repo.root);
    let again = env.repo.run(&["validate", "demo"]);
    assert_eq!(again["phase"], "validated", "{again}");
    assert_eq!(again["digest"], check["digest"]);
    assert_eq!(
        again["attachments"][".forge/sessions/demo/auth.md"],
        auth.as_str()
    );
    // An older release writes it plainly, which the approval does not accept.
    let first = auth.as_bytes()[0];
    let older = report.replace(&format!("\\u00{first:02x}"), &auth[..1]);
    assert!(older.contains(&*auth));
    fs::write(env.repo.dir().join("validation.md"), older).unwrap();
    assert_eq!(env.repo.run(&["validate", "demo"])["phase"], "stale");
    fs::write(env.repo.dir().join("validation.md"), report).unwrap();

    let digest = check["digest"].as_str().unwrap();
    let approve = ["approve", "demo", "--digest", digest, "--base", &base];
    env.repo.run(&[&approve[..], &["--by", "owner"]].concat());
    commit(&env.repo.root);
    assert_eq!(env.session(&[]), found(&[]));
    fs::write(env.repo.dir().join("auth.md"), "changed").unwrap();
    commit(&env.repo.root);
    let execute = env.forge(&["execute", "demo"], "");
    let text = [&execute.stdout[..], &execute.stderr].concat();
    assert!(String::from_utf8_lossy(&text).contains("auth.md"));
}

#[test]
fn a_report_from_before_the_recorded_ones_is_not_stale() {
    let env = Env::new();
    env.markdown();
    fs::write(env.repo.dir().join("notes.md"), "notes").unwrap();
    let report = "# Validation\n\nVerdict: **ok**\n";
    fs::write(env.repo.dir().join("validation.md"), report).unwrap();
    commit(&env.repo.root);
    let check = env.repo.run(&["validate", "demo"]);
    assert_eq!(check["phase"], "validated", "{check}");
}

#[test]
fn the_report_repeats_no_private_name_of_the_review_policy() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.markdown();
    let policy = format!("[families]\n{} = \"claude\"\n", NAME.to_lowercase());
    fs::write(env.repo.root.join(".forge/review.toml"), policy).unwrap();
    commit(&env.repo.root);
    for args in [&["validate", "demo"][..], &["validate", "demo", "--apply"]] {
        let error = env.refused(args);
        let source = "(private-name) from .forge/review.toml; choose another name";
        assert!(error.contains(source), "{error}");
        assert!(error.contains("`forge secrets add --except-here`"));
    }
    assert!(!env.repo.dir().join("validation.md").exists());
    env.json(&["add", "--except-here"], &format!("{NAME}\n"), true);
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok", "{check}");
}

#[test]
fn a_review_policy_with_a_name_like_a_secret_is_no_finding() {
    // The file is in the base, so the session does not add it.
    let policy = |family: &str| {
        let env = Env::new();
        let file = env.repo.root.join(".forge/review.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, format!("[families]\nauth-agent = \"{family}\"\n")).unwrap();
        commit(&env.repo.root);
        let base = env.markdown();
        (env, base)
    };
    let family = "model-4-5-20260102-aB3";
    let (env, base) = policy(family);
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    let families = json!({"auth-agent": family.to_lowercase()});
    assert_eq!(check["review"]["families"], families);
    commit(&env.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let approve = ["approve", "demo", "--digest", digest, "--base", &base];
    env.repo.run(&[&approve[..], &["--by", "owner"]].concat());
    commit(&env.repo.root);
    assert_eq!(env.session(&[]), found(&[]));

    // A real token stays one.
    let (env, _) = policy(&token());
    let error = env.refused(&["validate", "demo", "--apply"]);
    assert!(
        error.contains("(github-token) from .forge/review.toml"),
        "{error}"
    );
}

#[test]
fn a_name_in_the_reason_of_an_exception_is_not_shown() {
    let env = Env::new();
    env.markdown();
    let commit = env.commit(&[(".forge/sessions/demo/notes.md", &token())], "add");
    let place = format!("{commit}:.forge/sessions/demo/notes.md:1");
    let allow = |reason: &str| {
        let args = ["allow", "demo", "github-token", &place, "--by", "operator"];
        env.json(&[&args[..], &["--reason", reason]].concat(), "", true);
    };
    allow(&format!("a sample for {NAME}"));
    env.json(&["add"], &format!("{NAME}\n"), true);
    for args in [&["validate", "demo"][..], &["validate", "demo", "--apply"]] {
        let error = env.refused(args);
        let source = "(private-name) from an exception; allow that finding again";
        assert!(error.contains(source), "{error}");
    }
    allow("a sample");
    env.repo.run(&["validate", "demo", "--apply"]);

    // The same for a native session, which has no report.
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    let place = format!(
        "{}:notes.md:1",
        env.commit(&[("notes.md", &token())], "add")
    );
    let args = ["allow", "demo", "github-token", &place, "--by", "operator"];
    let reason = format!("a sample for {NAME}");
    env.json(&[&args[..], &["--reason", &reason]].concat(), "", true);
    env.json(&["add"], &format!("{NAME}\n"), true);
    let error = env.refused(&["validate", "demo"]);
    assert!(error.contains("from an exception"), "{error}");
}

#[test]
fn a_native_session_is_validated_and_split_without_findings() {
    let env = Env::new();
    let secret = token();
    fs::create_dir_all(env.repo.dir()).unwrap();
    let plan = env.repo.dir().join("plan.toml");
    fs::write(&plan, super::PLAN.replace("Update usage", &secret)).unwrap();
    let place = ".forge/sessions/demo/plan.toml:5";
    let more = ["--file", plan.to_str().unwrap()];
    env.allow("github-token", place, "operator", &more, true);
    let notes = env.repo.dir().join("notes.md");
    fs::write(&notes, &secret).unwrap();
    let error = env.refused(&["validate", "demo"]);
    assert!(error.contains("notes.md:1: github-token"), "{error}");
    fs::remove_file(&notes).unwrap();
    commit(&env.repo.root);
    env.publish();
    // The approval took the exception over, seen from here and from outside.
    git(&env.repo.root, &["branch", "aside"]);
    for branch in ["forge/demo/session", "aside"] {
        git(&env.repo.root, &["checkout", "-q", branch]);
        let out = env.forge(&["validate", "demo"], "");
        assert!(out.status.success(), "{out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
    }
    git(&env.repo.root, &["checkout", "-q", "forge/demo/session"]);
    git(&env.repo.root, &["branch", "-D", "aside"]);

    // The child is another session, so the exception does not cover it.
    let split = ["task", "split", "demo", "T1", "--into", "child"];
    env.refused_twice(
        &[&split[..], &["--by", "author"]].concat(),
        ".forge/sessions/child/plan.toml:",
    );
    assert_eq!(env.branches(), "forge/demo/session");
}

#[test]
fn an_abort_before_the_approval_refuses_a_finding_in_the_reason() {
    let env = Env::new();
    env.markdown();
    let secret = token();
    let args = ["abort", "demo", "--by", "operator", "--reason"];
    let error = env.refused(&[&args[..], &[&secret]].concat());
    assert!(error.starts_with("field:reason: github-token"), "{error}");
    assert!(!env.repo.dir().join("aborted.md").exists());
    env.repo.run(&[&args[..], &["not needed"]].concat());
    env.leaks_nothing(&secret, &[]);
}

#[test]
fn an_artifact_with_a_finding_is_not_validated_or_approved() {
    let env = Env::new();
    let base = env.markdown();
    let secret = token();
    let notes = env.repo.dir().join("notes.md");
    fs::write(&notes, format!("# Notes\n{secret}\n")).unwrap();
    commit(&env.repo.root);
    let shown = env.repo.run(&["validate", "demo"]);
    assert_eq!(shown["verdict"], "errors");
    let row = &shown["findings"][0];
    assert_eq!(row["code"], "secret");
    assert_eq!(row["file"], ".forge/sessions/demo/notes.md:2");
    assert!(!shown.to_string().contains(&secret));
    fs::write(
        &notes,
        format!("# Notes\n{secret} {}\n", secret.replace("ghp", "gho")),
    )
    .unwrap();
    let shown = env.repo.run(&["validate", "demo"]);
    let message = shown["findings"][0]["message"].as_str().unwrap();
    assert!(message.contains("github-token (2 matches)"), "{message}");
    let error = env.refused(&["validate", "demo", "--apply"]);
    assert!(error.contains("report is not written"), "{error}");
    assert!(!env.repo.dir().join("validation.md").exists());

    // The next commit has a clean file, but the session keeps its history.
    fs::write(&notes, "# Notes\n").unwrap();
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "ok");
    commit(&env.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let approve = ["approve", "demo", "--digest", digest, "--by", "owner"];
    let approve = [&approve[..], &["--base", &base]].concat();
    let error = env.refused(&approve);
    assert!(error.contains("notes.md:2: github-token"), "{error}");
    assert!(!error.contains(&secret));
    assert!(!env.repo.dir().join("events").exists());
}

#[test]
fn an_approval_acknowledges_the_exceptions_it_takes_over() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let base = env.markdown();
    let secret = token();
    let notes = env.repo.dir().join("notes.md");
    fs::write(&notes, format!("{secret}\n{NAME}\n")).unwrap();
    commit(&env.repo.root);
    for (rule, line) in [("github-token", 1), ("private-name", 2)] {
        let place = format!(".forge/sessions/demo/notes.md:{line}");
        let more = ["--file", notes.to_str().unwrap()];
        env.allow(rule, &place, "owner", &more, true);
    }
    let check = env.repo.run(&["validate", "demo", "--apply"]);
    assert_eq!(check["verdict"], "warnings");
    let report = fs::read_to_string(env.repo.dir().join("validation.md")).unwrap();
    assert!(report.contains("github-token allowed: an example"));
    assert!(report.contains("1 private name allowed: an example"));
    assert!(!report.contains(&secret) && !report.contains("notes.md:2"));
    commit(&env.repo.root);
    let digest = check["digest"].as_str().unwrap();
    let approve = ["approve", "demo", "--digest", digest, "--base", &base];
    let by = |name, more: &[&'static str]| [&approve[..], &["--by", name], more].concat();
    let error = env.refused(&by("owner", &[]));
    assert!(error.contains("warnings"), "{error}");
    let error = env.refused(&by("mallory", &["--ack-warnings"]));
    assert!(
        error.starts_with("owner allowed github-token at"),
        "{error}"
    );
    env.repo.run(&by("owner", &["--ack-warnings"]));
    commit(&env.repo.root);
    assert_eq!(env.session(&[]), found(&[]));
    let events = env.events();
    assert!(events.contains("notes.md:1") && !events.contains("notes.md:2"));
}

#[test]
fn matches_that_share_a_place_are_counted() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.begin();
    let other = |c: char| format!("gh{c}_{}", random(36));
    let (dir, line) = (
        "hosts/blue-harbor",
        format!("{} {}\n", other('p'), other('o')),
    );
    let first = env.commit(
        &[
            (&format!("{dir}/a"), &other('p')),
            (&format!("{dir}/b"), &other('o')),
            ("line", &line),
            ("message", &other('p')),
        ],
        &other('p'),
    );
    let second = env.commit(&[(&format!("{dir}/c"), "")], "another file");
    let value = env.json(&["check", "demo"], "", false);
    assert_eq!(
        value["findings"],
        json!([
            {"place": format!("{first}:message:1"), "rule": "github-token", "matches": 2},
            {"place": format!("{first}:path"), "rule": "private-name", "matches": 2},
            {"place": format!("{first}:path:1"), "rule": "github-token", "matches": 2},
            {"place": format!("{first}:line:1"), "rule": "github-token", "matches": 2},
            {"place": format!("{second}:path"), "rule": "private-name"},
        ])
    );
    let out = env.forge(&["secrets", "check", "demo"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    let row = format!("{first}:line:1\tgithub-token\t2 matches\n");
    assert!(text.contains(&row), "{text}");
}

#[test]
fn the_path_of_a_nested_repository_is_scanned() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.begin();
    let nested = env.repo.root.join("blue-harbor");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    let inside = |message: &str| {
        let author = ["-c", "user.name=a", "-c", "user.email=a@example.org"];
        let args = ["commit", "-q", "--allow-empty", "-m", message];
        git(&nested, &[&author[..], &args].concat());
    };
    inside("one");
    assert_eq!(env.session(&[]), found(&[("path", "private-name")]));
    let added = env.commit(&[], "add");
    let place = format!("{added}:path");
    assert_eq!(env.session(&[]), found(&[(&place, "private-name")]));
    // Another commit of it is no new path.
    inside("two");
    env.commit(&[], "update");
    assert_eq!(env.session(&[]), found(&[(&place, "private-name")]));
}

#[test]
fn a_change_as_old_as_the_index_is_found() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    // Only the times tell Git that a file of the same size has changed.
    git(root, &["config", "core.trustctime", "false"]);
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let put = |name: &str, text: &str| {
        let mut file = fs::File::create(root.join(name)).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.set_modified(time).unwrap();
    };
    let secret = token();
    put("conf", &"x".repeat(secret.len()));
    git(root, &["add", "conf"]);
    let index = fs::File::open(root.join(".git/index")).unwrap();
    index.set_modified(time).unwrap();
    put("conf", &secret);
    assert_eq!(env.session(&[]), found(&[("conf:1", "github-token")]));
}

#[test]
fn records_that_git_ignores_are_scanned() {
    let env = Env::new();
    env.commit(&[(".gitignore", ".forge/\n")], "ignore");
    git(&env.repo.root, &["config", "core.splitIndex", "true"]);
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("brainstorm.md"), token()).unwrap();
    let place = ".forge/sessions/demo/brainstorm.md:1";
    let git_dir = env.repo.root.join(".git");
    let before = files(&git_dir);
    assert_eq!(env.session(&[]), found(&[(place, "github-token")]));
    // With a split index, Git would leave a part of the scan's index there.
    assert_eq!(files(&git_dir), before);
}

#[test]
fn commits_before_a_late_base_are_scanned() {
    let d = Driver::new("1", None);
    d.draft_md(MD);
    let home = d.repo.root.with_file_name("test-home");
    fs::create_dir_all(&home).unwrap();
    let env = Env { repo: d.repo, home };
    let research = env.repo.dir().join("research.md");
    let clean = fs::read_to_string(&research).unwrap();
    fs::write(&research, format!("{clean}\n{NAME}\n")).unwrap();
    let added = env.commit(&[], "add");
    fs::write(&research, clean).unwrap();
    env.commit(&[("image", "\0")], "remove");
    // One that does not touch the session's directory.
    let code = env.commit(&[("code", NAME)], "code");
    fs::remove_file(env.repo.root.join("code")).unwrap();
    env.commit(&[], "remove");
    let name = format!("{NAME}\n");
    env.json(&["add"], &name, true);
    let expected = env.session(&[]);
    assert_eq!(expected.len(), 2);
    assert!(expected[0][0].starts_with(&format!("{added}:.forge/")));
    assert_eq!(expected[1][0], format!("{code}:code:1"));

    let check = env.repo.run(&["validate", "demo", "--apply"]);
    env.commit(&[], "validate");
    let base = git(&env.repo.root, &["rev-parse", "HEAD"]);
    let digest = check["digest"].as_str().unwrap();
    let approve = [
        "approve", "demo", "--digest", digest, "--base", &base, "--by", "owner",
    ];
    let error = env.refused(&approve);
    assert!(error.contains(&expected[0][0]), "{error}");
    // The name comes on the list after the approval.
    env.json(&["remove"], &name, true);
    env.repo.run(&approve);
    env.json(&["add"], &name, true);
    assert_eq!(env.session(&[]), expected);
    env.commit(&[], "approve");
    assert_eq!(env.session(&[]), expected);
    let shown = env.json(&["check", "demo"], "", false);
    assert_eq!(shown["unscanned"].as_array().unwrap().len(), 1);
}

#[test]
fn hidden_commits_are_found_or_named() {
    let env = Env::new();
    env.begin();
    let root = &env.repo.root;
    let added = env.commit(&[("notes.md", &token())], "add");
    env.commit(&[("notes.md", "")], "remove");
    let last = env.commit(&[("other.md", "")], "last");
    // A graft that skips the commit with the secret.
    let info = root.join(".git/info");
    fs::create_dir_all(&info).unwrap();
    let graft = git(root, &["rev-parse", "HEAD", "HEAD~3"]).replace('\n', " ");
    fs::write(info.join("grafts"), graft).unwrap();
    let place = format!("{added}:notes.md:1");
    assert_eq!(env.session(&[]), found(&[(&place, "github-token")]));
    fs::remove_file(info.join("grafts")).unwrap();

    // A shallow clone does not have it.
    let clone = root.with_file_name("clone");
    let url = format!("file://{}", root.display());
    let to = clone.to_str().unwrap();
    git(root, &["clone", "-q", "--depth", "1", &url, to]);
    let out = env.forge_in(&clone, &["--json", "secrets", "check", "demo"], "");
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        value["unscanned"],
        json!([{"place": format!("{last}:history"), "reason": "shallow clone without the parents"}])
    );
}

const TOKEN_RULE: &str = "github-token";

/// The checkout of a request, and its last commit.
fn checkout(req: &Value) -> (PathBuf, String) {
    let tree = PathBuf::from(req["worktree"].as_str().unwrap());
    let head = git(&tree, &["rev-parse", "HEAD"]);
    (tree, head)
}

impl Driver {
    /// Reply to an implement request with a file that the scan refuses, then
    /// with a clean one. Return the run after that.
    fn refused_then_fixed(&self, req: &Value) -> Value {
        let (tree, head) = checkout(req);
        let owned = req["owns"][0].as_str().unwrap();
        let secret = token();
        fs::write(tree.join(owned), format!("one\n{secret}\n")).unwrap();
        let task = req["task"].as_str().unwrap();
        let done = json!({"result": "implemented"});
        for expected in [
            format!("found {owned}:2: {TOKEN_RULE};"),
            format!("`forge secrets allow --task {task}`"),
        ] {
            self.reply(req, done.clone(), Some(&expected));
        }
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&tree, &["diff", "--cached", "--name-only"]), "");
        let objects = ["cat-file", "--batch-all-objects", "--batch-check"];
        let ids = git(&tree, &objects);
        let id = git(&tree, &["hash-object", owned]);
        assert!(!ids.contains(&id), "the refused content is stored");
        // The same request is still open.
        self.implement(req, "clean")
    }

    fn verified(&self, req: &Value, receipt: &str, error: Option<&str>) -> Value {
        assert_eq!(req["request"], "verify", "{req}");
        let result = json!({"result": "verified", "outcome": "pass", "receipt": receipt});
        self.reply(req, result, error)
    }
}

#[test]
fn a_refused_implement_reply_leaves_no_commit() {
    let d = Driver::new("1", None);
    let first = d.start(PLAN);
    let run = d.refused_then_fixed(&first["requests"][0]);
    assert_eq!(run["requests"][0]["request"], "verify", "{run}");
}

#[test]
fn a_finding_in_a_field_is_refused_before_git_changes() {
    let d = Driver::new("2", None);
    let second = r#"[[task]]
id = "T2"
title = "Update notes"
kind = "docs"
owns = ["NOTES.md"]
depends = []
verify = ["docs"]
"#;
    let first = d.start(&format!("{PLAN}{second}"));
    let requests = first["requests"].as_array().unwrap();
    let refs = || git(&d.repo.root, &["for-each-ref"]);
    let before = refs();
    let mut good = json!({"result": "implemented"});
    for req in requests {
        let (tree, _) = checkout(req);
        fs::write(tree.join(req["owns"][0].as_str().unwrap()), "text").unwrap();
    }
    for field in ["model", "family"] {
        let mut bad = good.clone();
        bad[field] = json!(token());
        let expected = format!("field:{field}: {TOKEN_RULE}; reword it");
        d.reply(&requests[0], bad.clone(), Some(&expected));
        // One such reply refuses the batch, and the error says which one.
        good["request_id"] = requests[0]["request_id"].clone();
        bad["request_id"] = requests[1]["request_id"].clone();
        let id = requests[1]["request_id"].as_str().unwrap();
        let expected = format!("reply {id}: {expected}");
        let file = d.repo.root.with_file_name("batch.json");
        fs::write(&file, json!([good, bad]).to_string()).unwrap();
        let mut args: Vec<&str> = d.args.iter().map(String::as_str).collect();
        args.extend(["--reply", file.to_str().unwrap()]);
        d.repo.fails(&args, &expected);
    }
    assert_eq!(refs(), before);

    let (tree, _) = checkout(&requests[0]);
    fs::remove_file(tree.join("README.md")).unwrap();
    let mut split = json!({"result": "split", "child": "sub", "tasks": [
        {"id": "D1", "title": "Child docs", "kind": "docs", "owns": ["README.md"],
         "verify": ["docs"], "depends": []}
    ]});
    split["model"] = json!(token());
    let expected = format!("field:model: {TOKEN_RULE}; reword it");
    d.reply(&requests[0], split.clone(), Some(&expected));
    assert_eq!(refs(), before);
    split["model"] = json!("a-model");
    let run = d.reply(&requests[0], split, None);
    assert!(run["blockers"]["sub"].as_str().unwrap().contains("draft"));
}

#[test]
fn a_blocker_repeats_no_path_with_a_finding() {
    let d = Driver::new("1", None);
    let (tree, _) = checkout(&d.start(PLAN)["requests"][0]);
    let expected = format!("this error has a finding ({TOKEN_RULE}) and is not shown");
    let name = format!("{}.md", token());
    fs::write(tree.join(&name), "text").unwrap();
    let other = Driver::new("1", None);
    other.approve_md(MD);
    fs::write(other.repo.root.join(&name), "text").unwrap();
    commit(&other.repo.root);
    for (d, key) in [(&d, "demo/T1"), (&other, "demo")] {
        let run = d.run();
        let reason = run["blockers"][key].as_str().unwrap();
        assert!(reason.starts_with(&expected), "{key}: {reason}");
        assert!(!run.to_string().contains(&name), "{run}");
        assert_eq!(run["status"], "blocked");
    }
}

#[test]
fn a_stale_reply_repeats_no_name_from_the_blockers() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let Driver { args, .. } = Driver::new("1", None);
    let d = Driver {
        repo: env.repo,
        args,
    };
    let first = d.start(PLAN);
    let (tree, _) = checkout(&first["requests"][0]);
    // The blocker quotes the path, and the error quotes the blocker.
    fs::write(tree.join("Blue\u{a0}Harbor.md"), "text").unwrap();
    let file = d.repo.root.with_file_name("reply.json");
    let reply = json!({"request_id": "old", "result": "implemented"});
    fs::write(&file, reply.to_string()).unwrap();
    let mut args: Vec<&str> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", file.to_str().unwrap()]);
    let error = d.repo.call(&args, false)["error"].clone();
    let expected = "this error has a finding (private-name) and is not shown";
    assert!(error.as_str().unwrap().starts_with(expected), "{error}");
}

#[test]
fn a_commit_message_does_not_repeat_a_name_from_the_plan() {
    let Driver { repo, args } = Driver::new("1", None);
    let home = repo.root.with_file_name("test-home");
    fs::create_dir_all(&home).unwrap();
    let env = Env { repo, home };
    let title = "title = \"Update usage\"";
    assert!(PLAN.contains(title));
    let plan = PLAN.replace(title, &format!("title = \"Describe {NAME}\""));
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), plan).unwrap();
    env.repo.publish();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let d = Driver {
        repo: env.repo,
        args,
    };
    let first = d.run();
    let (tree, _) = checkout(&first["requests"][0]);
    d.implement(&first["requests"][0], "text");
    let message = git(&tree, &["log", "-1", "--format=%s"]);
    assert_eq!(message, "docs: complete T1 (forge: demo/T1)");
}

#[test]
fn a_sequential_task_and_the_handoff_are_scanned() {
    let d = Driver::new("1", None);
    let first = d.approve_md(MD);
    let req = &first["requests"][0];
    assert_eq!(req["worktree"], d.repo.root.to_str().unwrap());
    let run = d.refused_then_fixed(req);
    let run = d.verified(&run["requests"][0], "test:passed", None);
    let run = d.review(&run["requests"][0], "approve");
    let old = &run["requests"][0];
    assert_eq!(old["request"], "handoff", "{run}");

    // A commit made by hand on the dispatcher, outside every task.
    let (root, secret) = (&d.repo.root, token());
    let notes = d.repo.dir().join("notes.md");
    fs::write(&notes, format!("# Notes\n{secret}\n")).unwrap();
    let added = commit(root)[..12].to_owned();
    fs::remove_file(notes).unwrap();
    commit(root);
    let blocked = d.run();
    assert_eq!(blocked["requests"], json!([]));
    assert_eq!(blocked["status"], "blocked");
    let reason = blocked["blockers"]["demo"].as_str().unwrap();
    let place = format!("{added}:.forge/sessions/demo/notes.md:2");
    assert!(
        reason.contains(&format!("{place}: {TOKEN_RULE}")),
        "{reason}"
    );
    assert!(!blocked.to_string().contains(&secret));

    let allow = ["secrets", "allow", "demo", TOKEN_RULE, &place, "--by"];
    let allow = [&allow[..], &["owner", "--reason", "an example"]].concat();
    d.repo.run(&allow);
    commit(root);
    let bypass = json!({"result": "handoff", "by": "owner", "bypass": "none"});
    d.reply(old, bypass, Some("stale"));
    let open = d.run();
    assert_eq!(open["requests"][0]["request"], "handoff", "{open}");
    let handoff = |pr: &str, error| {
        let result = json!({"result": "handoff", "by": "owner", "pr": pr});
        d.reply(&open["requests"][0], result, error)
    };
    let url = format!("https://user:{}@example.invalid/pr/1", random(20));
    handoff(&url, Some("field:pr: url-password; reword it"));
    let done = handoff("https://example.invalid/pr/1", None);
    assert_eq!(done["status"], "done", "{done}");
}

#[test]
fn what_a_git_hook_adds_to_a_commit_is_not_submitted() {
    let d = Driver::new("1", None);
    let first = d.start(PLAN);
    let req = &first["requests"][0];
    let hook = d.repo.root.join(".git/hooks/commit-msg");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    // The hook holds its token in two parts.
    let body = random(36);
    let script = format!("#!/bin/sh\nprintf '\\ngh%s_%s\\n' p {body} >> \"$1\"\n");
    fs::write(&hook, script).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let (tree, before) = checkout(req);
    fs::write(tree.join("README.md"), "changed").unwrap();
    d.reply(req, json!({"result": "implemented"}), Some(":message:"));
    fs::remove_file(hook).unwrap();
    // The commit is there, but no event names it.
    let made = git(&tree, &["rev-parse", "HEAD"]);
    assert_ne!(made, before);
    let events = d.repo.dir().join("events");
    let mut names = files(&events).into_iter();
    assert!(names.all(|f| !fs::read_to_string(f).unwrap().contains(&made)));
    let run = d.run();
    let again = json!({"result": "implemented"});
    d.reply(&run["requests"][0], again, Some(":message:"));
}

#[test]
fn a_manual_submission_and_review_are_scanned() {
    let env = Env::new();
    env.approved();
    let task = env.repo.checkout();
    fs::write(task.join("README.md"), token()).unwrap();
    let added = commit(&task)[..12].to_owned();
    fs::write(task.join("README.md"), "clean").unwrap();
    let revision = commit(&task);
    let submit = ["submit", "demo", "T1", "--by", "author"];
    let error = env.refused(&submit);
    let place = format!("{added}:README.md:1");
    assert!(error.contains(&format!("{place}: {TOKEN_RULE}")), "{error}");
    env.allow(TOKEN_RULE, &place, "operator", &["--task", "T1"], true);
    env.repo.run(&submit);

    let note = |text: &str| {
        let args = ["review", "demo", "T1", "approve", "--by", "reviewer"];
        let rest = ["--revision", &revision, "--note", text];
        [&args[..], &rest]
            .concat()
            .iter()
            .map(|a| (*a).to_owned())
            .collect::<Vec<_>>()
    };
    let run = |args: &[String], ok: bool| {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        if ok {
            env.repo.run(&args).to_string()
        } else {
            env.refused(&args)
        }
    };
    let secret = token();
    for command in ["pause", "abort"] {
        let error = env.refused(&[command, "demo", "--by", "operator", "--reason", &secret]);
        assert_eq!(error, format!("field:reason: {TOKEN_RULE}; reword it"));
    }
    let error = run(&note(&format!("remove {secret}")), false);
    assert_eq!(error, format!("field:note: {TOKEN_RULE}; reword it"));
    run(&note("checked"), true);
    assert!(!env.events().contains(&secret));
}

#[test]
fn an_approval_records_no_reason_with_a_finding() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), PLAN).unwrap();
    let place = format!(
        "{}:notes.md:1",
        env.commit(&[("notes.md", &token())], "add")
    );
    let args = ["allow", "demo", TOKEN_RULE, &place, "--by", "operator"];
    let reason = format!("a sample for {NAME}");
    env.json(&[&args[..], &["--reason", &reason]].concat(), "", true);
    let digest = env.repo.run(&["validate", "demo"])["digest"].clone();
    env.repo.run(&["plan", "demo"]);
    env.json(&["add"], &format!("{NAME}\n"), true);
    let approve = ["approve", "demo", "--by", "operator", "--ack-warnings"];
    let digest = ["--digest", digest.as_str().unwrap()];
    let error = env.refused(&[&approve[..], &digest].concat());
    assert_eq!(error, "field:reason: private-name; reword it");
    env.json(&[&args[..], &["--reason", "a sample"]].concat(), "", true);
    env.repo.run(&[&approve[..], &digest].concat());
}

#[test]
fn a_split_by_a_listed_name_creates_no_child() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let refs = || git(&env.repo.root, &["for-each-ref"]);
    let before = refs();
    let split = ["task", "split", "demo", "T1", "--into", "child", "--by"];
    let named = [&split[..], &[NAME]].concat();
    env.refused_twice(&named, "field:by: private-name; reword it");
    assert_eq!(refs(), before);
    // The same child name is still free.
    env.repo.run(&[&split[..], &["author", "--apply"]].concat());
}

#[test]
fn a_delegated_task_is_refused_for_what_it_is() {
    let env = Env::new();
    env.approved();
    let split = ["task", "split", "demo", "T1", "--into", "child"];
    env.repo
        .run(&[&split[..], &["--by", "author", "--apply"]].concat());
    commit(&env.repo.root);
    let submit = ["submit", "demo", "T1", "--by", "author"];
    env.repo
        .fails(&submit, "delegated task: integrate its completed child");
}

#[test]
fn replies_with_a_finding_are_refused_before_they_are_recorded() {
    let d = Driver::new("1", None);
    let first = d.start(PLAN);
    let run = d.implement(&first["requests"][0], "text");
    let verify = &run["requests"][0];
    let count = || files(&d.repo.dir().join("events")).len();
    let before = count();
    let receipt = format!("ci:{}", token());
    d.verified(verify, &receipt, Some("field:receipt: github-token"));
    let model =
        json!({"result": "verified", "outcome": "pass", "receipt": "ci:1", "model": token()});
    d.reply(verify, model, Some("field:model: github-token"));
    assert_eq!(count(), before);
    let run = d.verified(verify, "ci:1", None);
    let mut result = json!({"result": "reviewed", "decision": "approve", "by": "reviewer"});
    result["note"] = json!(format!("the key is {}", token()));
    let review = &run["requests"][0];
    d.reply(review, result, Some("field:note: github-token"));

    // A native session ends with its archive, which the same finding stops.
    let notes = d.repo.root.join("notes.md");
    fs::write(&notes, token()).unwrap();
    commit(&d.repo.root);
    let run = d.run();
    let blocked = d.review(&run["requests"][0], "approve");
    assert_eq!(blocked["status"], "blocked", "{blocked}");
    assert!(
        blocked["blockers"]["demo"]
            .as_str()
            .unwrap()
            .contains("notes.md:1")
    );
    let args = ["archive", "demo"];
    d.repo.fails(&args, "notes.md:1: github-token");
}

#[test]
fn a_finding_in_a_log_is_reported_before_the_next_check() {
    let body = random(36);
    // The first check holds its token in two parts, and the second one stops
    // FORGE.
    let config = format!(
        "[checks]\ndocs = ['sh', '-c', 'echo gh$0_{body}', 'p']\n\
         test = ['sh', '-c', 'kill -9 $PPID']\n"
    );
    let d = Driver::new("1", Some(&config));
    let verify = "verify = [\"docs\"]";
    assert!(PLAN.contains(verify));
    let first = d.start(&PLAN.replace(verify, "verify = [\"docs\", \"test\"]"));
    let req = &first["requests"][0];
    let (tree, _) = checkout(req);
    fs::write(tree.join(req["owns"][0].as_str().unwrap()), "text").unwrap();
    let reply = json!({"request_id": req["request_id"], "result": "implemented"});
    let file = d.repo.root.with_file_name("reply.json");
    fs::write(&file, reply.to_string()).unwrap();
    let mut args: Vec<&str> = d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", file.to_str().unwrap()]);
    let out = d.repo.invoke(&args);
    let text = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), None, "{text}");
    assert!(out.stdout.is_empty());
    let found = format!(".log:1\t{TOKEN_RULE}\n");
    assert!(
        text.starts_with("check docs: ") && text.contains(&found),
        "{text}"
    );
    assert!(!text.contains(&body));
}

#[test]
fn an_error_of_a_run_repeats_no_private_name() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.approved();
    for args in [
        &["execute", "Blue\u{a0}Harbor"][..],
        &["execute", "demo", "--by", "Blue\u{a0}Harbor", "--apply"],
        &["submit", "demo", NAME, "--by", "author"],
    ] {
        let error = env.refused(args);
        assert!(error.contains("private-name"), "{args:?}: {error}");
    }
}

#[test]
fn another_person_cannot_fill_a_place_that_the_log_counts() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\nquarry\n"), true);
    let path = ".forge/sessions/demo/notes.md";
    let commit = env.commit(&[(path, "quarry\nBlue-Harbor\n")], "add");
    let (other, name) = (format!("{commit}:{path}:1"), format!("{commit}:{path}:2"));
    let left = found(&[(&other, "private-name")]);

    // The log counts two after the file was lost, and this computer has one.
    env.allow("private-name", &name, "operator", &[], true);
    fs::remove_file(env.exceptions()).unwrap();
    env.allow("private-name", &name, "operator", &[], true);
    env.allow_from_a_clone("private-name", path, "quarry\n");
    assert_eq!(env.session(&[]), left);
    // Nor does it take the place of the one that is allowed.
    env.edit(|entries| entries.retain(|e| e["by"] == "mallory"));
    assert_eq!(env.session(&[]).len(), 2);
    env.allow("private-name", &name, "operator", &[], true);
    assert_eq!(env.session(&[]), left);

    // An event is written only when the details can be saved. Root ignores
    // the permissions, as in many containers, so nothing would fail there.
    let dir = env.home.join(".forge/secrets");
    let events = env.events();
    let mode = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    if tempfile::NamedTempFile::new_in(&dir).is_err() {
        env.allow("private-name", &other, "operator", &[], false);
    }
    mode(0o700);
    assert_eq!(env.events(), events);
    env.allow("private-name", &other, "operator", &[], true);
    assert_eq!(env.session(&[]), found(&[]));
}

#[test]
fn a_discarded_exception_stays_out_of_force() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\nquarry\n"), true);
    let commit = env.commit(&[("notes.md", "Blue-Harbor\nquarry\n")], "add");
    let place = |line| format!("{commit}:notes.md:{line}");
    let (first, second) = (place(1), place(2));
    let events = env.repo.dir().join("events");
    let written = || files(&events).into_iter().max().unwrap();
    env.allow("private-name", &first, "operator", &[], true);
    let discarded = written();
    fs::remove_file(&discarded).unwrap();
    assert_eq!(env.session(&[]).len(), 2);
    // The same person and reason: the new event equals the old one.
    env.allow("private-name", &second, "operator", &[], true);
    assert_eq!(written(), discarded);
    let left = found(&[(&first, "private-name")]);
    assert_eq!(env.session(&[]), left);
    let again = env.allow("private-name", &second, "operator", &[], true);
    assert_eq!(again["allowed"], 0);
    assert_eq!(env.session(&[]), left);
}

#[test]
fn an_approval_counts_private_names_by_reason() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    env.json(&["add"], &format!("{NAME}\nquarry\n"), true);
    let commit = env.commit(&[("notes.md", "Blue-Harbor\nquarry\n")], "add");
    for (line, reason) in [(1, "a public host"), (2, "a word")] {
        let place = format!("{commit}:notes.md:{line}");
        let args = ["allow", "demo", "private-name", &place, "--by", "operator"];
        env.json(&[&args[..], &["--reason", reason]].concat(), "", true);
    }
    env.publish();
    assert_eq!(env.events().matches("\"private\":1").count(), 2);
    assert_eq!(env.session(&[]), found(&[]));
}

#[test]
fn a_private_name_in_the_file_hides_no_other_rule() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let (path, secret) = (".forge/sessions/demo/notes.md", token());
    let commit = env.commit(&[(path, &format!("{secret}\n{NAME}\n"))], "add");
    let name = format!("{commit}:{path}:2");
    env.allow("private-name", &name, "operator", &[], true);
    env.allow_from_a_clone("github-token", path, &secret);
    assert_eq!(env.session(&[]).len(), 1);
    // The entry of the name gets the fingerprint of the secret.
    env.edit(|entries| {
        let other = entries.pop().unwrap();
        assert_eq!(other["rule"], "github-token");
        entries[0]["fingerprint"] = other["fingerprint"].clone();
    });
    assert_eq!(env.session(&[]).len(), 2);
}

#[test]
fn the_approver_takes_over_what_another_person_allowed() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let text = format!("{}\n{NAME}\n", token());
    let commit = env.commit(&[("notes.md", &text)], "add");
    let (secret, name) = (
        format!("{commit}:notes.md:1"),
        format!("{commit}:notes.md:2"),
    );
    env.allow("github-token", &secret, "claude", &[], true);
    env.allow("private-name", &name, "claude", &[], true);
    // One whose finding is gone is no obstacle.
    fs::write(env.repo.root.join("draft.md"), token()).unwrap();
    env.allow("github-token", "draft.md:1", "claude", &[], true);
    fs::remove_file(env.repo.root.join("draft.md")).unwrap();

    let digest = env.repo.run(&["validate", "demo"])["digest"].clone();
    let approve = [
        "approve",
        "demo",
        "--by",
        "operator",
        "--digest",
        digest.as_str().unwrap(),
        "--ack-warnings",
    ];
    env.repo.run(&["plan", "demo"]);
    env.repo.fails(&approve, "claude allowed github-token at");
    let own = env.allow("github-token", &secret, "operator", &[], true);
    assert_eq!(own["allowed"], 1);
    env.repo.fails(&approve, "claude allowed private-name at");
    env.allow("private-name", &name, "operator", &[], true);
    env.repo.run(&approve);
    let events = env.events();
    assert!(events.contains(&secret) && events.contains("\"private\":1"));
    assert!(!events.contains(&name) && !events.contains("draft.md"));
    assert_eq!(env.session(&[]), found(&[]));
}

#[test]
fn an_exception_holds_for_one_session_repository_and_kind() {
    let env = Env::new();
    env.json(&["add"], &format!("{NAME}\n"), true);
    env.begin();
    let secret = token();
    let path = format!("{NAME}.md");
    let files = [("notes.md", &*secret), (&*path, NAME)];
    let commit = env.commit(&files, "add");
    let notes = format!("{commit}:notes.md:1");
    let left = found(&[
        (&format!("{commit}:path:1"), "private-name"),
        (&notes, "github-token"),
    ]);
    // The name of the file and the same text in it are two findings.
    env.allow(
        "private-name",
        &format!("{commit}:path"),
        "operator",
        &[],
        true,
    );
    assert_eq!(env.session(&[]), left);
    env.allow("github-token", &notes, "operator", &[], true);
    assert_eq!(env.session(&[]).len(), 1);

    // The same text at the same path in another session.
    let root = &env.repo.root;
    git(
        root,
        &["checkout", "-q", "-b", "forge/other/session", "HEAD~2"],
    );
    env.commit(&[(".forge/sessions/other/brainstorm.md", "# B\n")], "other");
    env.commit(&files[..1], "again");
    let shown = env.json(&["check", "other"], "", false);
    assert_eq!(shown["findings"].as_array().unwrap().len(), 1);
    assert_eq!(shown["excepted"], json!([]));

    // Another repository of the same user, with its own root commit.
    let repo = TestRepo::new();
    git(&repo.root, &["commit", "-q", "--amend", "-m", "another"]);
    let there = Env {
        repo,
        home: env.home.clone(),
    };
    assert_eq!(there.json(&[], "", true)["exceptions"], 0);
    let home = there.repo.root.with_file_name("test-home");
    std::os::unix::fs::symlink(&env.home, home).unwrap();
    there.approved();
    assert!(!there.events().contains("exceptions"));
}

#[test]
fn the_exceptions_of_a_damaged_session_are_not_in_force() {
    let env = Env::new();
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), super::PLAN).unwrap();
    let commit = env.commit(&[("notes.md", &token())], "add");
    let place = format!("{commit}:notes.md:1");
    env.allow("github-token", &place, "operator", &[], true);
    env.publish();
    env.commit(&[], "approve");
    fs::remove_dir_all(env.repo.dir().join("events")).unwrap();
    env.error(&["check", "demo"], "");
}

#[test]
fn an_exception_for_a_draft_needs_a_place_in_the_session() {
    let env = Env::new();
    env.begin();
    let draft = env.input(&token());
    let more = ["--file", draft.to_str().unwrap()];
    let refused = |place: &str| {
        let value = env.allow("github-token", place, "operator", &more, false);
        assert!(value["error"].as_str().unwrap().contains("with --file"));
    };
    let dir = ".forge/sessions/demo";
    refused("notes.md:1");
    refused("path:1");
    refused(":1");
    refused(&format!("/{dir}/notes.md:1"));
    refused(&format!("{dir}/../other/notes.md:1"));
    refused(&format!("{dir}/./notes.md:1"));
    refused(".forge/sessions/other/notes.md:1");
    assert!(!env.exceptions().exists());
    // An invalid ID is not repeated: quoting it would hide the name.
    env.json(&["add"], &format!("{NAME}\n"), true);
    let id = NAME.replace('-', "\u{a0}");
    let args = [
        "allow", &id, "jwt", "x:1", "--by", "operator", "--reason", "x",
    ];
    let error = env.error(&[&args[..], &more].concat(), "");
    assert!(error.starts_with("a session ID has only"), "{error}");
    let args = ["allow", "demo", "jwt", "x:1", "--by", &id, "--reason", "x"];
    let error = env.error(&args, "");
    assert_eq!(error, "field:by: private-name; reword it");
}

#[test]
fn linked_exceptions_stay_a_link_and_must_exist() {
    let env = Env::new();
    env.approved();
    env.json(&["add"], &format!("{NAME}\n"), true);
    let commit = env.commit(&[("notes.md", NAME)], "add");
    let target = env.home.join("volume.json");
    fs::write(&target, r#"{"exceptions": []}"#).unwrap();
    fs::create_dir_all(env.home.join(".forge/secrets")).unwrap();
    std::os::unix::fs::symlink(&target, env.exceptions()).unwrap();
    let place = format!("{commit}:notes.md:1");
    env.allow("private-name", &place, "operator", &[], true);
    assert!(env.exceptions().is_symlink());
    assert_eq!(env.session(&[]), found(&[]));
    fs::remove_file(target).unwrap();
    let error = env.error(&["check", "demo"], "");
    assert!(
        error.contains("a symbolic link to a missing place"),
        "{error}"
    );
}
