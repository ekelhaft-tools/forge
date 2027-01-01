//! Plugin commands and context providers, with shell scripts on a temporary
//! `PATH` and the per-test home directory.
use super::{Driver, TestRepo, commit, fs, git, secrets::token};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

const ANSWER: &str = r#"{"protocol":1,"version":"1.0.0","tasks":{}}"#;

struct Env {
    repo: TestRepo,
    /// First on `PATH`.
    bin: PathBuf,
    /// Second on `PATH`, for a command the first directory shadows.
    later: PathBuf,
    home: PathBuf,
}

impl Env {
    fn new() -> Self {
        let repo = TestRepo::new();
        let bin = repo.root.with_file_name("bin");
        let later = repo.root.with_file_name("later");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&later).unwrap();
        // The home directory `TestRepo::invoke` uses.
        let home = repo.root.with_file_name("test-home");
        Self {
            repo,
            bin,
            later,
            home,
        }
    }

    /// An executable shell script in `dir`.
    fn script_in(&self, dir: &Path, name: &str, body: &str) -> PathBuf {
        script(dir, name, body)
    }

    fn script(&self, name: &str, body: &str) -> PathBuf {
        self.script_in(&self.bin, name, body)
    }

    /// FORGE with the environment of `TestRepo::invoke` and the temporary
    /// directories in front of `PATH`, without an implicit `--json`.
    fn forge_with(&self, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let path = format!(
            "{}:{}:{}",
            self.bin.display(),
            self.later.display(),
            std::env::var("PATH").unwrap()
        );
        Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.repo.root.with_file_name("test-xdg"))
            .env("GIT_AUTHOR_NAME", "Forge Test")
            .env("GIT_COMMITTER_NAME", "Forge Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", path)
            .envs(env.iter().copied())
            .args(args)
            .output()
            .unwrap()
    }

    fn forge(&self, args: &[&str]) -> Output {
        self.forge_with(&self.repo.root, args, &[])
    }

    /// `forge --json ARGS` in `dir`, expecting success or failure.
    fn json_in(&self, dir: &Path, args: &[&str], success: bool) -> Value {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        let out = self.forge_with(dir, &full, &[]);
        assert_eq!(
            out.status.success(),
            success,
            "forge {args:?}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn json(&self, args: &[&str], success: bool) -> Value {
        self.json_in(&self.repo.root, args, success)
    }

    fn registry(&self, body: &str) {
        registry(&self.home, body);
    }

    fn roots(&self) -> Vec<String> {
        roots(&self.repo.root)
    }

    /// A registry entry for a provider in this repository's scope.
    fn scoped(&self, name: &str, script: &Path, extra: &str) -> String {
        scoped(&self.repo.root, name, script, extra)
    }
}

/// An executable shell script in `dir`.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Write `~/.forge/plugins.toml` below the per-test home directory.
fn registry(home: &Path, body: &str) {
    let dir = home.join(".forge");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plugins.toml"), body).unwrap();
}

/// A registry entry for a provider in the scope of the repository at `root`.
fn scoped(root: &Path, name: &str, script: &Path, extra: &str) -> String {
    format!(
        "[context.{name}]\ncommand = [{:?}]\nrepos = {:?}\n{extra}\n",
        script.to_str().unwrap(),
        roots(root)
    )
}

fn roots(dir: &Path) -> Vec<String> {
    git(dir, &["rev-list", "--max-parents=0", "HEAD"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn by_name<'a>(rows: &'a Value, name: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing in {rows}"))
}

#[test]
fn plugin_commands_run_from_path_with_arguments_and_environment() {
    let env = Env::new();
    env.script(
        "forge-hello",
        "for arg in \"$@\"; do printf 'arg=%s\\n' \"$arg\"; done\n\
         printf 'bin=%s\\njson=%s\\ngit=%s\\ncwd=%s\\n' \"$FORGE_BIN\" \"${FORGE_JSON-unset}\" \"${GIT_DIR-unset}\" \"$(pwd -P)\"",
    );
    let exe = Path::new(env!("CARGO_BIN_EXE_forge"))
        .canonicalize()
        .unwrap();
    let root = env.repo.root.display().to_string();
    let bogus = ("GIT_DIR", "/nonexistent/.git");
    let out = env.forge_with(&env.repo.root, &["hello", "a", "--b", "c d"], &[bogus]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[..3], ["arg=a", "arg=--b", "arg=c d"]);
    let bin = lines[3].strip_prefix("bin=").unwrap();
    assert_eq!(Path::new(bin).canonicalize().unwrap(), exe);
    assert_eq!(
        lines[4..],
        ["json=unset", "git=unset", &format!("cwd={root}")]
    );

    // Global options count before the name, and pass through after it.
    let sub = env.repo.root.join("sub");
    fs::create_dir(&sub).unwrap();
    let out = env.forge(&["--json", "-C", "sub", "hello", "x"]);
    let text = stdout(&out);
    assert!(text.starts_with("arg=x\n"), "{text}");
    assert!(text.contains("json=1\n"), "{text}");
    assert!(text.contains(&format!("cwd={root}/sub\n")), "{text}");
    let text = stdout(&env.forge(&["hello", "--json", "x"]));
    assert!(text.starts_with("arg=--json\narg=x\n"), "{text}");
    assert!(text.contains("json=unset\n"), "{text}");

    // Exit codes pass through; a death by signal fails.
    env.script("forge-three", "exit 3");
    assert_eq!(env.forge(&["three"]).status.code(), Some(3));
    env.script("forge-killed", "kill -9 $$");
    assert_eq!(env.forge(&["killed"]).status.code(), Some(1));

    // Missing, not executable and invalid names.
    let out = env.forge(&["nothere", "x"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("no forge command or plugin named nothere (forge-nothere not found on PATH)"),
        "{out:?}"
    );
    let error = env.json(&["nothere"], false);
    assert_eq!(
        error["error"],
        "no forge command or plugin named nothere (forge-nothere not found on PATH)"
    );
    let quiet = env.script("forge-quiet", "echo ran");
    fs::set_permissions(&quiet, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        env.json(&["quiet"], false)["error"]
            .as_str()
            .unwrap()
            .contains("forge-quiet not found on PATH")
    );
    env.script("forge-Hello", "echo ran");
    for name in ["Hello", "hello_x", "9lives"] {
        let error = env.json(&[name], false);
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .starts_with(&format!("invalid command or plugin name \"{name}\"")),
            "{error}"
        );
    }
}

#[test]
fn plugins_shows_resolved_commands_shadowed_names_and_root_commits() {
    let env = Env::new();
    let hello = env.script("forge-hello", "echo first");
    env.script_in(&env.later, "forge-hello", "echo second");
    let late = env.script_in(&env.later, "forge-late", "echo late");
    let status = env.script("forge-status", "echo plugin status");
    let help = env.script("forge-help", "echo plugin help");

    let view = env.json(&["plugins"], true);
    assert_eq!(view["roots"], json!(env.roots()));
    assert_eq!(view["roots"].as_array().unwrap().len(), 1);
    assert_eq!(view["repo"], env.repo.root.to_str().unwrap());
    assert_eq!(view["providers"], json!([]));
    assert_eq!(view["registry"]["present"], false);
    assert_eq!(view["registry"]["valid"], true);
    let commands = &view["commands"];
    for (name, path, shadowed) in [
        ("hello", &hello, false),
        ("late", &late, false),
        ("status", &status, true),
        ("help", &help, true),
    ] {
        assert_eq!(
            by_name(commands, name),
            &json!({"name": name, "path": path, "shadowed": shadowed}),
        );
    }

    // The resolved path is the one that runs; built-in commands win.
    assert_eq!(stdout(&env.forge(&["hello"])), "first\n");
    let built_in = env.json(&["status"], true);
    assert!(built_in.is_object(), "{built_in}");

    let text = stdout(&env.forge(&["plugins"]));
    assert!(
        text.contains(&format!("Root commits: {}", env.roots()[0])),
        "{text}"
    );
    assert!(
        text.contains(&format!("  hello · {}\n", hello.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "  status · {} · shadowed by the built-in command",
            status.display()
        )),
        "{text}"
    );
}

#[test]
fn check_calls_providers_in_scope_and_reports_each_error() {
    let env = Env::new();
    let notes = env.script(
        "notes",
        &format!(
            "cat > \"$0.request\"\npwd -P > \"$0.cwd\"\nprintf '%s' \"$FORGE_BIN\" > \"$0.bin\"\nprintf '%s' '{ANSWER}'"
        ),
    );
    let unscoped = env.script(
        "unscoped",
        &format!("touch \"$0.called\"\nprintf '%s' '{ANSWER}'"),
    );
    let elsewhere = env.script(
        "elsewhere",
        &format!("touch \"$0.called\"\nprintf '%s' '{ANSWER}'"),
    );
    // The shell is killed at the timeout, while its `sleep` keeps the pipes
    // open far longer than any slow machine needs for the whole check.
    let slow = env.script("slow", "sleep 30");
    let crash = env.script(
        "crash",
        "echo 'boom happened' >&2\necho 'second line' >&2\nexit 2",
    );
    let big = env.script("big", "dd if=/dev/zero bs=1024 count=300 2>/dev/null");
    let garbage = env.script("garbage", "printf 'not json'");
    let unversioned = env.script("unversioned", "printf '%s' '{\"protocol\":1,\"tasks\":{}}'");
    let stranger = env.script(
        "stranger",
        "printf '%s' '{\"protocol\":1,\"version\":\"1\",\"tasks\":{\"demo/T1\":[]}}'",
    );
    let mut registry = String::new();
    for (name, script) in [
        ("notes", &notes),
        ("crash", &crash),
        ("big", &big),
        ("garbage", &garbage),
        ("unversioned", &unversioned),
        ("stranger", &stranger),
    ] {
        registry.push_str(&env.scoped(name, script, ""));
    }
    registry.push_str(&env.scoped("slow", &slow, "timeout = 1"));
    registry.push_str(&format!(
        "[context.unscoped]\ncommand = [{:?}]\n[context.elsewhere]\ncommand = [{:?}]\nrepos = [\"{}\"]\n",
        unscoped.to_str().unwrap(),
        elsewhere.to_str().unwrap(),
        "f".repeat(40)
    ));
    env.registry(&registry);

    let view = env.json(&["plugins"], true);
    assert_eq!(view["registry"]["present"], true);
    assert_eq!(view["providers"].as_array().unwrap().len(), 9);
    let row = by_name(&view["providers"], "notes");
    assert_eq!(row["program"], notes.to_str().unwrap());
    assert_eq!(row["args"], json!([]));
    assert_eq!(row["timeout"], 10);
    assert_eq!(row["budget"], 8192);
    assert_eq!(row["executable"], true);
    assert_eq!(row["in_scope"], true);
    assert_eq!(row["status"], Value::Null);
    assert_eq!(by_name(&view["providers"], "slow")["timeout"], 1);
    assert_eq!(by_name(&view["providers"], "unscoped")["in_scope"], false);
    assert_eq!(by_name(&view["providers"], "elsewhere")["in_scope"], false);

    let started = Instant::now();
    let check = env.json(&["plugins", "--check"], false);
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(check["ok"], false);
    assert_eq!(check["skipped"], json!(["elsewhere", "unscoped"]));
    let checks = &check["checks"];
    assert_eq!(checks.as_array().unwrap().len(), 7);
    assert_eq!(
        by_name(checks, "notes"),
        &json!({"name":"notes","ok":true,"version":"1.0.0"})
    );
    let error = |name: &str| by_name(checks, name)["error"].clone();
    assert_eq!(
        error("slow"),
        json!({"kind":"timeout","message":"no answer within 1 s"})
    );
    assert_eq!(
        error("crash"),
        json!({"kind":"exit","message":"exit code 2 (stderr: boom happened)"})
    );
    assert_eq!(
        error("big"),
        json!({"kind":"oversized","message":"stdout exceeds 256 KiB"})
    );
    assert_eq!(error("garbage")["kind"], "invalid");
    assert_eq!(error("unversioned")["kind"], "protocol");
    assert!(
        error("unversioned")["message"]
            .as_str()
            .unwrap()
            .contains("version"),
        "{checks}"
    );
    assert_eq!(
        error("stranger"),
        json!({"kind":"protocol","message":"unknown task \"demo/T1\""})
    );

    // The request, the working directory and FORGE_BIN.
    let request: Value =
        serde_json::from_str(&fs::read_to_string(notes.with_extension("request")).unwrap())
            .unwrap();
    let head = git(&env.repo.root, &["rev-parse", "HEAD"]);
    assert_eq!(
        request,
        json!({"protocol":1,"command":"check","repo":env.repo.root,"head":head,"tasks":[]})
    );
    let cwd = fs::read_to_string(notes.with_extension("cwd")).unwrap();
    assert_eq!(cwd.trim_end(), env.repo.root.to_str().unwrap());
    let bin = fs::read_to_string(notes.with_extension("bin")).unwrap();
    assert_eq!(
        Path::new(&bin).canonicalize().unwrap(),
        Path::new(env!("CARGO_BIN_EXE_forge"))
            .canonicalize()
            .unwrap()
    );
    // Providers outside the repository's scope never run.
    assert!(!unscoped.with_extension("called").exists());
    assert!(!elsewhere.with_extension("called").exists());
}

#[test]
fn status_shows_failure_streaks_until_a_success() {
    let env = Env::new();
    let flaky = env.script("flaky", "echo 'not ready' >&2\nexit 1");
    let steady = env.script("steady", &format!("printf '%s' '{ANSWER}'"));
    env.registry(&format!(
        "{}{}[context.unscoped]\ncommand = [{:?}]\n",
        env.scoped("flaky", &flaky, ""),
        env.scoped("steady", &steady, ""),
        steady.to_str().unwrap()
    ));
    let status =
        |name: &str| by_name(&env.json(&["plugins"], true)["providers"], name)["status"].clone();
    assert_eq!(status("flaky"), Value::Null);

    env.json(&["plugins", "--check"], false);
    let first = status("flaky");
    assert_eq!(first["failures"], 1);
    assert_eq!(
        first["last_error"],
        json!({"kind":"exit","message":"exit code 1 (stderr: not ready)"})
    );
    let since = first["failing_since"].clone();
    assert!(since.is_string(), "{first}");
    assert_eq!(first["last_call"], since);
    assert_eq!(first["last_success"], Value::Null);
    let ok = status("steady");
    assert_eq!(ok["failures"], 0);
    assert!(ok["last_success"].is_string(), "{ok}");
    assert_eq!(ok["failing_since"], Value::Null);
    let text = stdout(&env.forge(&["plugins"]));
    assert!(text.contains("failing since "), "{text}");
    assert!(
        text.contains("1 failure in a row, last exit: exit code 1 (stderr: not ready)"),
        "{text}"
    );

    let out = env.forge(&["plugins", "--check"]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(text.contains("steady: ok, version 1.0.0\n"), "{text}");
    assert!(
        text.contains("flaky: exit: exit code 1 (stderr: not ready)\n"),
        "{text}"
    );
    assert!(text.contains("Not in scope here: unscoped"), "{text}");
    let second = status("flaky");
    assert_eq!(second["failures"], 2);
    assert_eq!(second["failing_since"], since);

    env.script("flaky", &format!("printf '%s' '{ANSWER}'"));
    let check = env.json(&["plugins", "--check"], true);
    assert_eq!(check["ok"], true);
    let fixed = status("flaky");
    assert_eq!(fixed["failures"], 0);
    assert_eq!(fixed["failing_since"], Value::Null);
    assert_eq!(fixed["last_error"], Value::Null);
    assert_eq!(fixed["last_success"], fixed["last_call"]);
    let file = env.home.join(".forge/plugins/status.json");
    let saved: Value = serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(saved["providers"]["flaky"], fixed);
}

#[test]
fn fingerprints_are_keyed_per_repository() {
    let env = Env::new();
    let note = env.repo.root.with_file_name("note.json");
    fs::write(&note, "{\n  \"text\": \"hello\",\n  \"tags\": [1, 2]\n}\n").unwrap();
    let note = note.to_str().unwrap();
    let print = |dir: &Path, file: &str| -> String {
        let out = env.json_in(dir, &["plugins", "fingerprint", file], true);
        assert_eq!(out["roots"], json!(roots(dir)));
        out["fingerprint"].as_str().unwrap().to_owned()
    };
    let first = print(&env.repo.root, note);
    assert_eq!(first.len(), 32);
    assert!(first.bytes().all(|c| c.is_ascii_hexdigit()), "{first}");
    assert_eq!(print(&env.repo.root, note), first);
    let text = stdout(&env.forge(&["plugins", "fingerprint", note]));
    assert_eq!(text, format!("{first}\n"));

    // The secret is created once, readable only by its owner.
    let key = env.home.join(".forge/plugins.key");
    let meta = fs::metadata(&key).unwrap();
    assert_eq!(meta.len(), 32);
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    let secret = fs::read(&key).unwrap();
    print(&env.repo.root, note);
    assert_eq!(fs::read(&key).unwrap(), secret);

    // Compact JSON: whitespace does not matter, content does.
    let compact = env.repo.root.with_file_name("compact.json");
    fs::write(&compact, r#"{"text":"hello","tags":[1,2]}"#).unwrap();
    assert_eq!(print(&env.repo.root, compact.to_str().unwrap()), first);
    let other_note = env.repo.root.with_file_name("other.json");
    fs::write(&other_note, r#"{"text":"hello!","tags":[1,2]}"#).unwrap();
    assert_ne!(print(&env.repo.root, other_note.to_str().unwrap()), first);

    // A clone shares the root commits and so the key; another repository
    // does not.
    let clone = env.repo.root.with_file_name("clone");
    git(
        env.repo.root.parent().unwrap(),
        &[
            "clone",
            "-q",
            env.repo.root.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    assert_eq!(print(&clone, note), first);
    let other = env.repo.root.with_file_name("other");
    fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q"]);
    fs::write(other.join("different"), "different").unwrap();
    commit(&other);
    assert_ne!(roots(&other), env.roots());
    assert_ne!(print(&other, note), first);

    // Without commits there is no identity: no fingerprint, no scope.
    let empty = env.repo.root.with_file_name("empty");
    fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    let error = env.json_in(&empty, &["plugins", "fingerprint", note], false);
    assert!(
        error["error"].as_str().unwrap().contains("no commits"),
        "{error}"
    );
    assert_eq!(env.json_in(&empty, &["plugins"], true)["roots"], json!([]));

    let bad = env.repo.root.with_file_name("bad.json");
    fs::write(&bad, "not json").unwrap();
    let error = env.json(&["plugins", "fingerprint", bad.to_str().unwrap()], false);
    assert!(
        error["error"].as_str().unwrap().contains("not JSON"),
        "{error}"
    );
}

#[test]
fn registries_come_only_from_the_home_directory() {
    let env = Env::new();
    let notes = env.script(
        "notes",
        &format!("touch \"$0.called\"\nprintf '%s' '{ANSWER}'"),
    );

    // A registry committed to the repository is never read.
    let committed = env.repo.root.join(".forge/plugins.toml");
    fs::create_dir_all(committed.parent().unwrap()).unwrap();
    fs::write(&committed, env.scoped("notes", &notes, "")).unwrap();
    commit(&env.repo.root);
    let view = env.json(&["plugins"], true);
    assert_eq!(view["registry"]["present"], false);
    assert_eq!(view["providers"], json!([]));
    let check = env.json(&["plugins", "--check"], true);
    assert_eq!(check["checks"], json!([]));
    assert!(!notes.with_extension("called").exists());

    // A malformed registry is shown, runs nothing, and fails the check.
    env.registry(&format!(
        "[context.notes]\ncommand = [\"notes\"]\nrepos = {:?}\n",
        env.roots()
    ));
    let view = env.json(&["plugins"], true);
    assert_eq!(view["registry"]["present"], true);
    assert_eq!(view["registry"]["valid"], false);
    let message = view["registry"]["error"].as_str().unwrap();
    assert!(message.contains("context.notes"), "{message}");
    assert!(message.contains("absolute"), "{message}");
    let check = env.json(&["plugins", "--check"], false);
    assert_eq!(check["ok"], false);
    assert_eq!(check["checks"], json!([]));
    assert_eq!(check["registry"]["valid"], false);
    let text = stdout(&env.forge(&["plugins"]));
    assert!(text.contains(": invalid: "), "{text}");
    assert!(!notes.with_extension("called").exists());
}

#[test]
fn check_reports_results_when_the_status_cannot_be_saved() {
    let env = Env::new();
    let steady = env.script("steady", &format!("printf '%s' '{ANSWER}'"));
    env.registry(&env.scoped("steady", &steady, ""));
    // The status directory is taken by a file.
    fs::write(env.home.join(".forge/plugins"), "not a directory").unwrap();

    let check = env.json(&["plugins", "--check"], true);
    assert_eq!(check["ok"], true);
    assert_eq!(
        by_name(&check["checks"], "steady"),
        &json!({"name":"steady","ok":true,"version":"1.0.0"})
    );
    let error = check["status_error"].as_str().unwrap();
    assert!(error.contains(".forge/plugins"), "{error}");
    let out = env.forge(&["plugins", "--check"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(text.contains("steady: ok, version 1.0.0\n"), "{text}");
    assert!(text.contains("Status not saved: "), "{text}");
    let view = env.json(&["plugins"], true);
    assert_eq!(by_name(&view["providers"], "steady")["status"], Value::Null);

    // A status that can be saved reports no error.
    fs::remove_file(env.home.join(".forge/plugins")).unwrap();
    let check = env.json(&["plugins", "--check"], true);
    assert_eq!(check["status_error"], Value::Null);
}

/// One task, for a plan that awaits approval.
const ONE: &str = r#"version = 1
title = "Deliver notes"
[[task]]
id = "T1"
title = "Write the page"
kind = "docs"
owns = ["one.md"]
depends = []
verify = ["docs"]
"#;

#[test]
fn inbox_lists_provider_failures_and_broken_plugin_files_last() {
    let env = Env::new();
    // A published plan that awaits approval: an item of another kind.
    fs::create_dir_all(env.repo.dir()).unwrap();
    fs::write(env.repo.dir().join("plan.toml"), ONE).unwrap();
    env.repo.run(&["validate", "demo"]);
    env.repo.run(&["plan", "demo"]);
    commit(&env.repo.root);
    let inbox = || env.json(&["inbox", "--only"], true);
    let text = || stdout(&env.forge(&["inbox", "--only"]));
    let (plain, plain_text) = (inbox(), text());
    assert_eq!(plain["kinds"], json!({"approve": 1}), "{plain}");
    let items_text = plain_text
        .strip_suffix("1 waiting · 1 repository\n")
        .unwrap_or_else(|| panic!("{plain_text}"));

    // A registered provider without a failure adds nothing.
    let flaky = env.script("flaky", "echo 'not ready' >&2\nexit 1");
    env.registry(&env.scoped("flaky", &flaky, ""));
    assert_eq!(inbox(), plain);
    assert_eq!(text(), plain_text);

    // A failure streak is one local item, after every other kind.
    env.json(&["plugins", "--check"], false);
    env.json(&["plugins", "--check"], false);
    let status = by_name(&env.json(&["plugins"], true)["providers"], "flaky")["status"].clone();
    let since = status["failing_since"].as_str().unwrap();
    let message = "exit code 1 (stderr: not ready)";
    let reason = format!("failing since {since}, 2 failures in a row, last exit: {message}");
    let failing = inbox();
    assert_eq!(failing["total"], 2);
    assert_eq!(failing["kinds"], json!({"approve": 1, "plugin": 1}));
    assert_eq!(failing["items"][0], plain["items"][0]);
    assert_eq!(
        failing["items"][1],
        json!({"kind": "plugin", "repository": null, "session": null, "revision": null,
               "updated": status["last_call"], "reason": reason, "checkout": null,
               "args": ["plugins", "--check"], "provider": "flaky", "repos": env.roots(),
               "failing_since": since, "failures": 2,
               "error": {"kind": "exit", "message": message}})
    );
    let date = &status["last_call"].as_str().unwrap()[..10];
    let item = format!("plugin · provider flaky · {date} · {reason}\n  forge plugins --check\n");
    let hint = "  run it in a repository the provider applies to; elsewhere the item stays\n";
    assert_eq!(
        text(),
        format!("{items_text}{item}{hint}2 waiting · 1 repository\n")
    );

    // A provider that applies nowhere any more is never called again, so the
    // item says what else helps.
    let program = flaky.to_str().unwrap();
    env.registry(&format!("[context.flaky]\ncommand = [{program:?}]\n"));
    env.json(&["plugins", "--check"], true);
    let mut nowhere = failing.clone();
    nowhere["items"][1]["repos"] = json!([]);
    assert_eq!(inbox(), nowhere);
    let hint = "  no call can clear it: the provider's repos are empty; \
                add a root commit or remove the provider\n";
    assert_eq!(
        text(),
        format!("{items_text}{item}{hint}2 waiting · 1 repository\n")
    );
    env.registry(&env.scoped("flaky", &flaky, ""));

    // Messages are escaped in text, whatever the status file holds.
    let file = env.home.join(".forge/plugins/status.json");
    let saved = fs::read_to_string(&file).unwrap();
    let mut crafted: Value = serde_json::from_str(&saved).unwrap();
    crafted["providers"]["flaky"]["last_error"]["message"] = json!("one\ntwo \u{1b}[31m");
    fs::write(&file, crafted.to_string()).unwrap();
    let shown = text();
    assert!(
        shown.contains(", last exit: one\\ntwo \\u{1b}[31m\n  forge plugins --check\n"),
        "{shown}"
    );
    assert!(!shown.contains('\u{1b}'), "{shown}");
    assert_eq!(
        inbox()["items"][1]["error"]["message"],
        "one\ntwo \u{1b}[31m"
    );

    // Up to 1 MiB the status file is read; what it holds is unchanged.
    let limit = 1024 * 1024;
    let padded = |size: usize| format!("{saved}{}", " ".repeat(size - saved.len()));
    fs::write(&file, padded(limit)).unwrap();
    assert_eq!(inbox(), failing);

    // A status file that cannot be read is a local item too and hides no
    // other item. A FIFO would block a reader that opens it.
    let irregular = "not a regular file";
    for (damage, problem) in [
        ("damaged", "key must be a string at line 1 column 2"),
        ("oversized", "larger than 1024 KiB"),
        ("fifo", irregular),
        ("directory", irregular),
    ] {
        fs::remove_file(&file).unwrap();
        match damage {
            "damaged" => fs::write(&file, "{damaged").unwrap(),
            "oversized" => fs::write(&file, padded(limit + 1)).unwrap(),
            "fifo" => assert!(
                Command::new("mkfifo")
                    .arg(&file)
                    .status()
                    .unwrap()
                    .success()
            ),
            _ => fs::create_dir(&file).unwrap(),
        }
        let damaged = inbox();
        assert_eq!(damaged["kinds"], json!({"approve": 1, "plugin": 1}));
        assert_eq!(damaged["items"][0], plain["items"][0]);
        let message = format!("~/.forge/plugins/status.json: {problem}");
        let reason = format!("cannot show provider failures: {message}");
        assert_eq!(
            damaged["items"][1],
            json!({"kind": "plugin", "repository": null, "session": null, "revision": null,
                   "updated": null, "reason": reason, "checkout": null,
                   "args": ["plugins", "--check"], "provider": null,
                   "error": {"kind": "status", "message": message}})
        );
        assert_eq!(
            text(),
            format!(
                "{items_text}plugin · status file · {reason}\n  \
                 forge plugins --check\n  \
                 run it in a repository a provider applies to; elsewhere the item stays\n\
                 2 waiting · 1 repository\n"
            )
        );
        // Without a registry the status file is not read.
        let registry = env.home.join(".forge/plugins.toml");
        let entry = fs::read_to_string(&registry).unwrap();
        fs::remove_file(&registry).unwrap();
        assert_eq!(inbox(), plain);
        assert_eq!(text(), plain_text);
        env.registry(&entry);
    }
    fs::remove_dir(&file).unwrap();
    fs::write(&file, &saved).unwrap();

    // A provider no longer registered leaves no item; inbox writes nothing.
    let steady = env.script("steady", &format!("printf '%s' '{ANSWER}'"));
    env.registry(&env.scoped("steady", &steady, ""));
    assert_eq!(inbox(), plain);
    assert_eq!(text(), plain_text);
    assert_eq!(fs::read_to_string(&file).unwrap(), saved);

    // A malformed registry is one item, named without an absolute path.
    env.registry("[context.flaky]\ncommand = [\"flaky\"]\n");
    let message =
        "~/.forge/plugins.toml: context.flaky: the program \"flaky\" is not an absolute path";
    let malformed = inbox();
    assert_eq!(malformed["kinds"], json!({"approve": 1, "plugin": 1}));
    assert_eq!(
        malformed["items"][1],
        json!({"kind": "plugin", "repository": null, "session": null, "revision": null,
               "updated": null, "reason": format!("malformed: {message}"), "checkout": null,
               "args": ["plugins"], "provider": null,
               "error": {"kind": "registry", "message": message}})
    );
    let shown = text();
    assert_eq!(
        shown,
        format!(
            "{items_text}plugin · registry · malformed: {message}\n  forge plugins\n\
             2 waiting · 1 repository\n"
        )
    );
    assert!(!shown.contains(env.home.to_str().unwrap()), "{shown}");

    // A successful call ends the streak and clears the item.
    env.registry(&env.scoped("flaky", &flaky, ""));
    assert_eq!(inbox()["kinds"]["plugin"], 1);
    env.script("flaky", &format!("printf '%s' '{ANSWER}'"));
    env.json(&["plugins", "--check"], true);
    assert_eq!(inbox(), plain);
    assert_eq!(text(), plain_text);
}

/// Two independent tasks, so one execute pass can hold an implement and a
/// review request.
const TWO: &str = r#"version = 1
title = "Deliver notes"
[[task]]
id = "T1"
title = "Write the first page"
kind = "docs"
owns = ["one.md"]
depends = []
verify = ["docs"]
[[task]]
id = "T2"
title = "Write the second page"
kind = "docs"
owns = ["two.md"]
depends = []
verify = ["docs"]
"#;

/// A provider that appends each request to `$0.requests`, one line per call,
/// and answers the notes in `$0.SESSION.TASK` for each task it was asked
/// about.
const RECORDER: &str = r#"request=$(cat)
printf '%s\n' "$request" >> "$0.requests"
out=''
for file in "$0".*.*; do
  [ -f "$file" ] || continue
  key=${file#"$0".}
  session=${key%%.*}
  task=${key#*.}
  case "$request" in
    *"\"session\":\"$session\",\"task\":\"$task\""*)
      out="$out${out:+,}\"$session/$task\":$(cat "$file")";;
  esac
done
printf '{"protocol":1,"version":"2.0.0","tasks":{%s}}' "$out""#;

const FIELDS: [&str; 4] = [
    "plugins",
    "plugins_truncated",
    "plugins_withheld",
    "plugin_errors",
];

/// A native session driven by `execute`, with providers registered in the
/// per-test home directory.
struct Session {
    d: Driver,
    bin: PathBuf,
    home: PathBuf,
}

impl Session {
    fn new() -> Self {
        let d = Driver::new("2", Some("[checks]\ndocs = ['true']"));
        let bin = d.repo.root.with_file_name("bin");
        fs::create_dir(&bin).unwrap();
        let home = d.repo.root.with_file_name("test-home");
        Self { d, bin, home }
    }

    fn recorder(&self, name: &str) -> PathBuf {
        script(&self.bin, name, RECORDER)
    }

    fn notes(&self, provider: &Path, task: &str, notes: Value) {
        self.notes_in(provider, "demo", task, notes);
    }

    fn notes_in(&self, provider: &Path, session: &str, task: &str, notes: Value) {
        let file = provider.with_extension(format!("{session}.{task}"));
        fs::write(file, notes.to_string()).unwrap();
    }

    /// The requests a recorder received, in order.
    fn calls(&self, provider: &Path) -> Vec<Value> {
        fs::read_to_string(provider.with_extension("requests"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn register(&self, body: &str) {
        registry(&self.home, body);
    }

    fn scoped(&self, name: &str, script: &Path, extra: &str) -> String {
        scoped(&self.d.repo.root, name, script, extra)
    }

    fn head(&self) -> String {
        git(&self.d.repo.root, &["rev-parse", "forge/demo/session"])
    }

    fn handoff(&self, task: &str, role: &str) -> Value {
        let out = self.d.repo.run(&["handoff", "demo", task, "--role", role]);
        out["tasks"][0].clone()
    }

    /// This repository's delivery log, and its entries without their times.
    /// Files named `elsewhere-*` stand for other repositories' logs.
    fn log(&self) -> (PathBuf, Vec<Value>) {
        let logs: Vec<PathBuf> = fs::read_dir(self.home.join(".forge/deliveries"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
            .filter(|path| !path.to_str().unwrap().contains("/elsewhere-"))
            .collect();
        assert_eq!(logs.len(), 1, "{logs:?}");
        let entries = fs::read_to_string(&logs[0])
            .unwrap()
            .lines()
            .map(|line| {
                let mut entry: Value = serde_json::from_str(line).unwrap();
                assert!(entry["at"].is_u64(), "{entry}");
                entry.as_object_mut().unwrap().shift_remove("at");
                entry
            })
            .collect();
        (logs[0].clone(), entries)
    }

    /// The session's events, in order.
    fn events(&self) -> Vec<String> {
        events_in(&self.d.repo.dir())
    }

    /// The `context` of the last `kind` event of `task`, `null` without one.
    fn context(&self, kind: &str, task: &str) -> Value {
        context_in(&self.d.repo.dir(), kind, task)
    }

    /// `forge plugins fingerprint` of `note` in this repository.
    fn fingerprint(&self, note: &Value) -> String {
        let file = self.d.repo.root.with_file_name("note.json");
        fs::write(&file, note.to_string()).unwrap();
        let out = self
            .d
            .repo
            .run(&["plugins", "fingerprint", file.to_str().unwrap()]);
        out["fingerprint"].as_str().unwrap().to_owned()
    }

    /// The record of `provider` delivering `notes` whole.
    fn record(&self, provider: &str, notes: &[Value]) -> Value {
        json!({"provider": provider, "version": "2.0.0",
               "bytes": notes.iter().map(|n| n.to_string().len()).sum::<usize>(),
               "kept": notes.len(), "dropped": 0,
               "fingerprints": notes.iter().map(|n| self.fingerprint(n)).collect::<Vec<_>>()})
    }

    /// Run a command that must succeed; return its output and warnings.
    fn forge(&self, args: &[&str]) -> (Value, String) {
        let out = self.d.repo.invoke(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (serde_json::from_slice(&out.stdout).unwrap(), stderr)
    }

    /// The text output of a command that must succeed.
    fn text(&self, args: &[&str]) -> String {
        let root = &self.d.repo.root;
        let out = Command::new(env!("CARGO_BIN_EXE_forge"))
            .current_dir(root)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", root.with_file_name("test-xdg"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        stdout(&out)
    }

    /// Run the execute command and return its output, which may warn.
    fn execute(&self) -> (Value, String) {
        let args: Vec<&str> = self.d.args.iter().map(String::as_str).collect();
        self.forge(&args)
    }

    /// Dispatch every task to `alice`; return each task's worktree.
    fn dispatch(&self) -> Vec<PathBuf> {
        let (wave, _) = self.forge(&["dispatch", "demo", "--by", "alice", "--apply"]);
        commit(&self.d.repo.root);
        ["T1", "T2"]
            .iter()
            .map(|task| {
                let rows = wave["tasks"].as_array().unwrap();
                let row = rows.iter().find(|t| t["task"] == *task || t["id"] == *task);
                PathBuf::from(
                    row.unwrap_or_else(|| panic!("{wave}"))["path"]
                        .as_str()
                        .unwrap(),
                )
            })
            .collect()
    }

    /// Record a manual submission and commit it; return the warnings.
    fn submit(&self, task: &str, by: &str) -> String {
        let (_, stderr) = self.forge(&["submit", "demo", task, "--by", by]);
        commit(&self.d.repo.root);
        stderr
    }

    /// Record a manual review and commit it; return the warnings.
    fn review(&self, task: &str, rev: &str, decision: &str, by: &str) -> String {
        let args = [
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
        let (_, stderr) = self.forge(&args);
        commit(&self.d.repo.root);
        stderr
    }

    /// Publish the plan without running execute.
    fn publish(&self, plan: &str) {
        fs::create_dir_all(self.d.repo.dir()).unwrap();
        fs::write(self.d.repo.dir().join("plan.toml"), plan).unwrap();
        self.d.repo.publish();
    }
}

fn by_task<'a>(requests: &'a Value, task: &str) -> &'a Value {
    requests
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == task)
        .unwrap_or_else(|| panic!("{task} missing in {requests}"))
}

fn task(id: &str, role: &str, owns: &str) -> Value {
    json!({"session":"demo","task":id,"role":role,"owns":[owns]})
}

fn without_plugins(packet: &Value) -> Value {
    let mut packet = packet.clone();
    for field in FIELDS {
        packet.as_object_mut().unwrap().remove(field);
    }
    packet
}

/// A note whose compact JSON is exactly `bytes` long.
fn sized(tag: char, bytes: usize) -> Value {
    let note = json!(format!("{tag}{}", "x".repeat(bytes - 3)));
    assert_eq!(note.to_string().len(), bytes);
    note
}

#[test]
fn execute_and_handoff_packets_carry_notes_outside_request_id() {
    let s = Session::new();
    let notes = s.recorder("notes");
    let elsewhere = s.recorder("elsewhere");
    let unscoped = s.recorder("unscoped");
    s.notes(&notes, "T1", json!([{"text": "one"}]));
    s.notes(&notes, "T2", json!(["two", {"n": 2}]));

    // Without providers the packets carry no plugin fields.
    let plain = s.d.start(TWO);
    let plain = &plain["requests"];
    assert_eq!(plain.as_array().unwrap().len(), 2, "{plain}");
    for request in plain.as_array().unwrap() {
        assert_eq!(&without_plugins(request), request);
    }

    s.register(&format!(
        "{}[context.elsewhere]\ncommand = [{:?}]\nrepos = [\"{}\"]\n\
         [context.unscoped]\ncommand = [{:?}]\n",
        s.scoped("notes", &notes, ""),
        elsewhere.to_str().unwrap(),
        "f".repeat(40),
        unscoped.to_str().unwrap()
    ));
    let first = s.d.run();
    assert_eq!(first["steps"], json!([]), "{first}");
    let requests = &first["requests"];
    let implement = by_task(requests, "T1");
    assert_eq!(implement["request"], "implement");
    assert_eq!(implement["plugins"], json!({"notes": [{"text": "one"}]}));
    assert_eq!(
        by_task(requests, "T2")["plugins"],
        json!({"notes": ["two", {"n": 2}]})
    );
    for task in ["T1", "T2"] {
        let request = by_task(requests, task);
        assert!(request.get("plugins_truncated").is_none(), "{request}");
        assert!(request.get("plugin_errors").is_none(), "{request}");
        // The same request_id and packet as without a provider.
        assert_eq!(&without_plugins(request), by_task(plain, task));
    }

    // One call for the whole command, with every task, role and owns.
    let calls = s.calls(&notes);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(
        calls[0],
        json!({"protocol":1,"command":"execute","repo":s.d.repo.root,"head":s.head(),
               "tasks":[task("T1","implementer","one.md"),task("T2","implementer","two.md")]})
    );

    // A handoff row gets the same notes from its own call.
    let row = s.handoff("T1", "implementer");
    assert_eq!(row["plugins"], implement["plugins"], "{row}");
    let calls = s.calls(&notes);
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[1],
        json!({"protocol":1,"command":"handoff","repo":s.d.repo.root,"head":s.head(),
               "tasks":[task("T1","implementer","one.md")]})
    );

    // `next` calls nothing, adds nothing and leaves the status alone.
    let log = fs::read(notes.with_extension("requests")).unwrap();
    let status_file = s.home.join(".forge/plugins/status.json");
    let status = fs::read(&status_file).unwrap();
    for args in [
        &["next", "demo"][..],
        &["next", "demo", "--task", "T1"],
        &["next", "demo", "--recursive"],
    ] {
        let next = s.d.repo.run(args);
        let raw = next.to_string();
        assert!(raw.contains("\"T1\""), "{next}");
        for field in FIELDS {
            assert!(!raw.contains(&format!("\"{field}\"")), "{args:?}: {next}");
        }
    }
    assert_eq!(fs::read(notes.with_extension("requests")).unwrap(), log);
    assert_eq!(fs::read(&status_file).unwrap(), status);

    // Notes that change between the preview and the reply do not make the
    // pending request stale.
    let preview = s.d.repo.run(&["execute", "demo"]);
    let previewed = by_task(&preview["requests"], "T1");
    assert_eq!(previewed["request_id"], implement["request_id"]);
    assert_eq!(previewed["plugins"], implement["plugins"]);
    s.notes(&notes, "T1", json!([{"text": "changed"}]));
    let after = s.d.implement(previewed, "first page");
    let review = by_task(&after["requests"], "T1");
    assert_eq!(review["request"], "review", "{after}");
    assert_eq!(review["plugins"], json!({"notes": [{"text": "changed"}]}));
    assert_eq!(by_task(&after["requests"], "T2")["request"], "implement");
    let calls = s.calls(&notes);
    // The preview called once, and so did the reply with all its steps.
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert_eq!(calls[2]["command"], "execute");
    assert_eq!(calls[3]["head"], s.head());
    assert_eq!(
        calls[3]["tasks"],
        json!([
            task("T1", "reviewer", "one.md"),
            task("T2", "implementer", "two.md")
        ])
    );
    let row = s.handoff("T1", "reviewer");
    assert_eq!(row["plugins"], review["plugins"], "{row}");
    assert_eq!(
        s.calls(&notes)[4]["tasks"],
        json!([task("T1", "reviewer", "one.md")])
    );

    // Providers outside this repository's scope never run.
    assert!(s.calls(&elsewhere).is_empty());
    assert!(s.calls(&unscoped).is_empty());
}

#[test]
fn notes_are_trimmed_to_both_budgets_with_marks() {
    let s = Session::new();
    // The packet budget is committed and read at the dispatcher revision.
    let budget = s.d.repo.root.join(".forge/budget.toml");
    fs::create_dir_all(budget.parent().unwrap()).unwrap();
    fs::write(&budget, "plugin_bytes = 380\n").unwrap();
    commit(&s.d.repo.root);
    let alpha = s.recorder("alpha");
    let beta = s.recorder("beta");
    let (a, b, c) = (sized('a', 100), sized('b', 100), sized('c', 100));
    let (d, e) = (sized('d', 150), sized('e', 50));
    s.notes(&alpha, "T1", json!([a, b, c]));
    s.notes(&beta, "T1", json!([d, e]));
    s.notes(&beta, "T2", json!([sized('f', 500)]));
    s.register(&format!(
        "{}{}",
        s.scoped("beta", &beta, ""),
        s.scoped("alpha", &alpha, "budget = 256")
    ));

    let first = s.d.start(TWO);
    // alpha keeps 200 of its 256 bytes; then beta, after alpha by name,
    // fits one more note into the packet's 380 bytes.
    let t1 = by_task(&first["requests"], "T1");
    assert_eq!(t1["plugins"], json!({"alpha": [a, b], "beta": [d]}), "{t1}");
    assert_eq!(
        t1["plugins_truncated"],
        json!({"alpha": {"kept": 2, "dropped": 1}, "beta": {"kept": 1, "dropped": 1}})
    );
    // A note larger than the packet leaves only the mark.
    let t2 = by_task(&first["requests"], "T2");
    assert!(t2.get("plugins").is_none(), "{t2}");
    assert_eq!(
        t2["plugins_truncated"],
        json!({"beta": {"kept": 0, "dropped": 1}})
    );
    assert!(t1.get("plugin_errors").is_none(), "{t1}");

    // Handoff applies the same budgets.
    let row = s.handoff("T1", "implementer");
    assert_eq!(row["plugins"], t1["plugins"]);
    assert_eq!(row["plugins_truncated"], t1["plugins_truncated"]);
}

#[test]
fn the_default_packet_budget_applies_without_a_budget_file() {
    let s = Session::new();
    let wide = s.recorder("wide");
    let large = sized('a', 17 * 1024);
    s.notes(&wide, "T1", json!([sized('b', 100), large]));
    s.register(&s.scoped("wide", &wide, "budget = 65536"));
    let first = s.d.start(TWO);
    let t1 = by_task(&first["requests"], "T1");
    assert_eq!(t1["plugins"], json!({"wide": [sized('b', 100)]}));
    assert_eq!(
        t1["plugins_truncated"],
        json!({"wide": {"kept": 1, "dropped": 1}})
    );

    // Text output escapes what JSON leaves raw, and each line still parses.
    let note = json!("\u{9b}31m\u{202e}\u{7f}note");
    s.notes(&wide, "T1", json!([note]));
    let text = s.text(&["execute", "demo"]);
    assert!(text.contains(r"\u009b31m\u202e\u007fnote"), "{text}");
    assert!(!text.contains(['\u{9b}', '\u{202e}', '\u{7f}']), "{text:?}");
    let packet = text.lines().find(|l| l.contains("u009b")).unwrap();
    let packet: Value = serde_json::from_str(packet).unwrap();
    assert_eq!(packet["plugins"]["wide"], json!([note]));
}

#[test]
fn failing_providers_and_malformed_registries_never_block_execute() {
    let s = Session::new();
    let notes = s.recorder("notes");
    s.notes(&notes, "T1", json!(["kept"]));
    let broken = script(&s.bin, "broken", "echo 'not today' >&2\nexit 1");
    s.register(&format!(
        "{}{}",
        s.scoped("notes", &notes, ""),
        s.scoped("broken", &broken, "")
    ));

    // A failing provider marks every task of its call; the others deliver.
    let first = s.d.start(TWO);
    let failed = json!({"broken": {"kind": "exit", "message": "exit code 1 (stderr: not today)"}});
    for task in ["T1", "T2"] {
        let request = by_task(&first["requests"], task);
        assert_eq!(request["request"], "implement");
        assert_eq!(request["plugin_errors"], failed, "{request}");
    }
    assert_eq!(
        by_task(&first["requests"], "T1")["plugins"],
        json!({"notes": ["kept"]})
    );
    assert!(by_task(&first["requests"], "T2").get("plugins").is_none());
    let status: Value = serde_json::from_str(
        &fs::read_to_string(s.home.join(".forge/plugins/status.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(status["providers"]["broken"]["failures"], 1);
    assert_eq!(status["providers"]["notes"]["failures"], 0);
    assert_eq!(s.handoff("T2", "implementer")["plugin_errors"], failed);

    // A malformed registry runs nothing and says so on every packet.
    let calls = s.calls(&notes).len();
    s.register("[context.notes]\ncommand = [\"notes\"]\n");
    let run = s.d.run();
    for task in ["T1", "T2"] {
        let request = by_task(&run["requests"], task);
        assert!(request.get("plugins").is_none(), "{request}");
        let errors = request["plugin_errors"].as_object().unwrap();
        assert_eq!(errors.len(), 1, "{request}");
        assert_eq!(errors["registry"]["kind"], "registry");
        let message = errors["registry"]["message"].as_str().unwrap();
        assert!(message.contains("context.notes"), "{message}");
        assert!(message.contains("absolute"), "{message}");
    }
    let row = s.handoff("T1", "implementer");
    assert_eq!(row["plugin_errors"]["registry"]["kind"], "registry");
    assert_eq!(s.calls(&notes).len(), calls);

    // A status that cannot be saved is a warning, never a failure.
    s.register(&s.scoped("notes", &notes, ""));
    let plugins = s.home.join(".forge/plugins");
    fs::remove_dir_all(&plugins).unwrap();
    fs::write(&plugins, "not a directory").unwrap();
    let args: Vec<&str> = s.d.args.iter().map(String::as_str).collect();
    let out = s.d.repo.invoke(&args);
    assert!(out.status.success(), "{out:?}");
    let run: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        by_task(&run["requests"], "T1")["plugins"],
        json!({"notes": ["kept"]})
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("plugin status not saved"), "{stderr}");
    assert_eq!(s.calls(&notes).len(), calls + 1);
}

/// Write `content` to `file` in a task worktree and commit it there.
fn change(worktree: &Path, file: &str, content: &str) -> String {
    fs::write(worktree.join(file), content).unwrap();
    commit(worktree)
}

/// A session's events in its directory `dir`, in order.
fn events_in(dir: &Path) -> Vec<String> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir.join("events"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
        .iter()
        .map(|file| fs::read_to_string(file).unwrap())
        .collect()
}

/// The `context` of the last `kind` event of `task` in the session directory
/// `dir`, `null` without one.
fn context_in(dir: &Path, kind: &str, task: &str) -> Value {
    events_in(dir)
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw).unwrap()["action"].clone())
        .rfind(|action| action["type"] == kind && action["task"] == task)
        .unwrap_or_else(|| panic!("no {kind} event for {task}"))["context"]
        .clone()
}

/// The same records in any order.
fn same_records(context: &Value, expected: &[Value]) {
    let mut found: Vec<String> = context
        .as_array()
        .unwrap_or_else(|| panic!("no context: {context}"))
        .iter()
        .map(Value::to_string)
        .collect();
    let mut wanted: Vec<String> = expected.iter().map(Value::to_string).collect();
    found.sort();
    wanted.sort();
    assert_eq!(found, wanted);
}

#[test]
fn execute_replies_and_manual_commands_record_what_was_delivered() {
    let s = Session::new();
    let notes = s.recorder("notes");
    let broken = script(&s.bin, "broken", "echo 'hidden reason' >&2\nexit 1");
    let one = json!({"text": "private detail one"});
    s.notes(&notes, "T1", json!([one]));
    s.notes(&notes, "T2", json!(["two"]));
    s.register(&format!(
        "{}{}",
        s.scoped("notes", &notes, ""),
        s.scoped("broken", &broken, "")
    ));
    let first = s.d.start(TWO);
    let t1 = by_task(&first["requests"], "T1").clone();
    let failed = json!({"provider":"broken","bytes":0,"kept":0,"dropped":0,"error":"exit"});
    let delivered = s.record("notes", std::slice::from_ref(&one));
    assert_eq!(delivered["fingerprints"][0].as_str().unwrap().len(), 32);

    // The log is named by the repository key of the worktrees, readable
    // only by its owner, and holds no note or error message.
    let (path, entries) = s.log();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let key = path.file_stem().unwrap();
    let worktree = PathBuf::from(t1["worktree"].as_str().unwrap());
    assert!(
        worktree.components().any(|c| c.as_os_str() == key),
        "{key:?} not in {worktree:?}"
    );
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("private detail"), "{raw}");
    assert!(!raw.contains("hidden reason"), "{raw}");
    assert_eq!(
        entries.iter().find(|e| e["task"] == "T1").unwrap(),
        &json!({"command":"execute","request_id":t1["request_id"],"session":"demo",
                "task":"T1","role":"implementer","round":0,
                "records":[failed, delivered]})
    );

    // Emitting the same delivery again adds nothing; other notes for the
    // same request are a second delivery, and so is a handoff row in the
    // same round.
    s.d.run();
    s.notes(&notes, "T2", json!(["two, changed"]));
    s.d.run();
    s.notes(&notes, "T2", json!(["three"]));
    s.handoff("T2", "implementer");
    let (_, entries) = s.log();
    // T1 once, T2 for two execute emissions and one handoff row.
    assert_eq!(entries.len(), 4, "{entries:#?}");

    // A damaged line in the log is skipped.
    let mut damaged = fs::read_to_string(&path).unwrap();
    damaged.push_str("{damaged\n");
    fs::write(&path, damaged).unwrap();

    // An execute reply records its own request.
    let after = s.d.implement(&t1, "first page");
    assert_eq!(
        s.context("submitted", "T1"),
        json!([failed, delivered]),
        "{after}"
    );
    assert!(!fs::read_to_string(&path).unwrap().contains("{damaged"));

    // A manual submission records every delivery of its round, also the
    // packets execute emitted.
    let t2 = PathBuf::from(
        by_task(&after["requests"], "T2")["worktree"]
            .as_str()
            .unwrap(),
    );
    change(&t2, "two.md", "second page");
    s.submit("T2", "author");
    same_records(
        &s.context("submitted", "T2"),
        &[
            failed.clone(),
            s.record("notes", &[json!("two")]),
            s.record("notes", &[json!("two, changed")]),
            s.record("notes", &[json!("three")]),
        ],
    );

    // A review reply records its own request and the reviewer rows handed
    // off in its round.
    let run = s.d.run();
    let review = by_task(&run["requests"], "T1").clone();
    assert_eq!(review["request"], "review");
    s.notes(&notes, "T1", json!(["for the reviewer"]));
    s.handoff("T1", "reviewer");
    s.d.review(&review, "approve");
    same_records(
        &s.context("reviewed", "T1"),
        &[
            failed.clone(),
            delivered.clone(),
            s.record("notes", &[json!("for the reviewer")]),
        ],
    );
    for raw in s.events() {
        assert!(!raw.contains("private detail"), "{raw}");
        assert!(!raw.contains("hidden reason"), "{raw}");
    }
}

#[test]
fn manual_submissions_and_reviews_record_the_deliveries_of_their_round() {
    let s = Session::new();
    let notes = s.recorder("notes");
    let registered = s.scoped("notes", &notes, "");
    s.register(&registered);
    s.publish(TWO);
    let paths = s.dispatch();

    // Round one: two implementer rows with different notes.
    for text in ["a", "b"] {
        s.notes(&notes, "T1", json!([text]));
        s.handoff("T1", "implementer");
    }
    let first = change(&paths[0], "one.md", "first");
    s.submit("T1", "alice");
    assert_eq!(
        s.context("submitted", "T1"),
        json!([
            s.record("notes", &[json!("a")]),
            s.record("notes", &[json!("b")])
        ])
    );
    s.notes(&notes, "T1", json!(["c"]));
    s.handoff("T1", "reviewer");
    s.review("T1", &first, "changes", "bob");
    assert_eq!(
        s.context("reviewed", "T1"),
        json!([s.record("notes", &[json!("c")])])
    );

    // Round two records only its own deliveries, also when they repeat an
    // earlier round's; the reviewer row of round one is not an implementer's.
    // A provider removed after its delivery is still recorded.
    s.notes(&notes, "T1", json!(["d"]));
    s.handoff("T1", "implementer");
    s.register("");
    let second = change(&paths[0], "one.md", "second");
    s.submit("T1", "alice");
    assert_eq!(
        s.context("submitted", "T1"),
        json!([s.record("notes", &[json!("d")])])
    );
    s.register(&registered);
    s.notes(&notes, "T1", json!(["c"]));
    s.handoff("T1", "reviewer");
    s.review("T1", &second, "approve", "bob");
    assert_eq!(
        s.context("reviewed", "T1"),
        json!([s.record("notes", &[json!("c")])])
    );
    let (_, entries) = s.log();
    let rounds: Vec<&Value> = entries.iter().map(|e| &e["round"]).collect();
    assert_eq!(rounds, [0, 0, 1, 1, 2]);
    assert!(entries.iter().all(|e| e["command"] == "handoff"));

    // A submission without a delivery records nothing.
    change(&paths[1], "two.md", "two");
    s.submit("T2", "alice");
    assert_eq!(s.context("submitted", "T2"), Value::Null);
}

#[test]
fn repositories_without_providers_ignore_other_logs_and_keys_differ() {
    // Other repositories' logs, one of them damaged, in the same home.
    let plain = Session::new();
    let logs = plain.home.join(".forge/deliveries");
    fs::create_dir_all(&logs).unwrap();
    let elsewhere = json!({"at": 1, "command": "handoff", "session": "other", "task": "T1",
        "role": "implementer", "round": 0,
        "records": [{"provider": "notes", "bytes": 0, "kept": 0, "dropped": 0, "error": "exit"}]});
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut recent = elsewhere.clone();
    recent["at"] = json!(now);
    fs::write(
        logs.join("elsewhere-1.jsonl"),
        format!("{elsewhere}\n{recent}\n"),
    )
    .unwrap();
    fs::write(logs.join("elsewhere-2.jsonl"), "{damaged\n").unwrap();
    let listing = || -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(&logs)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        files
    };
    let before = listing();

    // A manual session without providers: no warning, no log, no context.
    plain.publish(TWO);
    let paths = plain.dispatch();
    let rev = change(&paths[0], "one.md", "first page");
    assert_eq!(plain.submit("T1", "alice"), "");
    assert_eq!(plain.review("T1", &rev, "approve", "bob"), "");
    assert_eq!(listing(), before);
    let history = plain.events();
    assert!(history.iter().all(|raw| !raw.contains("context")));
    let status = plain.d.repo.run(&["status", "demo"]);
    let analytics = plain.d.repo.run(&["analytics", "demo"]);
    // Analytics always has a context section, as it has a usage section.
    assert_eq!(
        analytics["context"],
        json!({"providers": {}, "unlisted": 0, "omitted": 0})
    );
    let sections = "\nUsage: not reported (2 work events)\nContext providers: no calls recorded\n";
    let shown = plain.text(&["analytics", "demo"]);
    assert!(shown.ends_with(sections), "{shown}");
    let tree = plain.d.repo.run(&["analytics", "demo", "--recursive"]);
    assert_eq!(tree["context"], analytics["context"]);
    let shown = plain.text(&["analytics", "demo", "--recursive"]);
    assert!(shown.ends_with(sections), "{shown}");
    // The other projections of the tree have no such section.
    for args in [&["tree", "demo"][..], &["context", "demo", "--recursive"]] {
        assert_eq!(plain.d.repo.run(args)["context"], Value::Null, "{args:?}");
        let shown = plain.text(args);
        assert!(!shown.contains("Context providers"), "{shown}");
    }

    // A provider registered later leaves the existing history unchanged and
    // records from then on.
    let notes = plain.recorder("notes");
    let note = json!("shared note");
    plain.notes(&notes, "T2", json!([note]));
    plain.register(&plain.scoped("notes", &notes, ""));
    assert_eq!(plain.d.repo.run(&["status", "demo"]), status);
    assert_eq!(plain.d.repo.run(&["analytics", "demo"]), analytics);
    plain.handoff("T2", "implementer");
    change(&paths[1], "two.md", "second page");
    plain.submit("T2", "alice");
    assert_eq!(plain.events()[..history.len()], history[..]);
    let ours = plain.record("notes", std::slice::from_ref(&note));
    assert_eq!(plain.context("submitted", "T2"), json!([ours]));

    // The same note under the same secret has another fingerprint in
    // another repository, and goes to another log.
    let other = Session::new();
    // Two repositories made in the same second have the same root commit.
    git(
        &other.d.repo.root,
        &["commit", "-q", "--amend", "-m", "another root"],
    );
    let forge = other.home.join(".forge");
    fs::create_dir_all(&forge).unwrap();
    let key = forge.join("plugins.key");
    fs::copy(plain.home.join(".forge/plugins.key"), &key).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let theirs = other.recorder("notes");
    other.notes(&theirs, "T2", json!([note]));
    other.register(&other.scoped("notes", &theirs, ""));
    other.d.start(TWO);
    let (log, entries) = other.log();
    let entry = entries.iter().find(|e| e["task"] == "T2").unwrap();
    assert_eq!(
        entry["records"][0]["fingerprints"][0],
        other.fingerprint(&note)
    );
    assert_ne!(entry["records"][0]["fingerprints"], ours["fingerprints"]);
    assert_ne!(log.file_name(), plain.log().0.file_name());
}

#[test]
fn a_timeout_a_trim_and_a_zero_packet_budget_end_to_end_and_in_analytics() {
    let s = Session::new();
    let budget = s.d.repo.root.join(".forge/budget.toml");
    fs::create_dir_all(budget.parent().unwrap()).unwrap();
    fs::write(&budget, "plugin_bytes = 0\n").unwrap();
    commit(&s.d.repo.root);
    // More than the default packet budget, within the provider's own; a
    // provider that would answer after a minute but has one second; and one
    // whose own budget keeps only the first of its notes.
    let wide = s.recorder("wide");
    let (small, large) = (sized('b', 100), sized('a', 17 * 1024));
    s.notes(&wide, "T1", json!([small, large]));
    let slow = script(&s.bin, "slow", "exec sleep 60");
    let tight = s.recorder("tight");
    let (first_note, second_note) = (sized('c', 200), sized('d', 200));
    s.notes(&tight, "T1", json!([first_note, second_note]));
    s.register(&format!(
        "{}{}{}",
        s.scoped("wide", &wide, "budget = 65536"),
        s.scoped("slow", &slow, "timeout = 1"),
        s.scoped("tight", &tight, "budget = 256")
    ));
    s.publish(TWO);
    // The upper limit leaves room for the command's own work on a busy
    // machine and stays far below the provider's sleep.
    let started = Instant::now();
    let (first, _) = s.execute();
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");

    let t1 = by_task(&first["requests"], "T1");
    assert_eq!(
        t1["plugins"],
        json!({"tight": [first_note], "wide": [small, large]})
    );
    assert_eq!(
        t1["plugins_truncated"],
        json!({"tight": {"kept": 1, "dropped": 1}})
    );
    let timeout = json!({"slow": {"kind": "timeout", "message": "no answer within 1 s"}});
    assert_eq!(t1["plugin_errors"], timeout);
    let failed = json!({"provider":"slow","bytes":0,"kept":0,"dropped":0,"error":"timeout"});
    let mut trimmed = s.record("tight", std::slice::from_ref(&first_note));
    trimmed["dropped"] = json!(1);
    let delivered = s.record("wide", &[small, large]);
    assert_eq!(delivered["bytes"], 100 + 17 * 1024);
    let (_, entries) = s.log();
    assert_eq!(
        entries.iter().find(|e| e["task"] == "T1").unwrap()["records"],
        json!([failed, trimmed, delivered])
    );
    // T2 had only the error.
    assert_eq!(
        entries.iter().find(|e| e["task"] == "T2").unwrap()["records"],
        json!([failed])
    );
    s.d.implement(t1, "first page");
    assert_eq!(
        s.context("submitted", "T1"),
        json!([failed, trimmed, delivered])
    );

    // Analytics counts each recorded attempt once: a failure only under its
    // error kind, a trimmed delivery as a delivery too.
    let analytics = s.d.repo.run(&["analytics", "demo"]);
    assert_eq!(
        analytics["context"],
        json!({"providers": {
            "slow": {"deliveries": 0, "errors": {"timeout": 1}, "trimmed": 0, "bytes": 0},
            "tight": {"deliveries": 1, "errors": {}, "trimmed": 1, "bytes": 200},
            "wide": {"deliveries": 1, "errors": {}, "trimmed": 0, "bytes": 100 + 17 * 1024}},
            "unlisted": 0, "omitted": 0})
    );
    let section = "\nContext providers: 3 attempts = 2 delivered + 1 failed · 1 trimmed · 17708 bytes\
         \n  slow: 1 attempt = 0 delivered + 1 failed · 0 trimmed · 0 bytes · failed: timeout 1\
         \n  tight: 1 attempt = 1 delivered + 0 failed · 1 trimmed · 200 bytes\
         \n  wide: 1 attempt = 1 delivered + 0 failed · 0 trimmed · 17508 bytes\n";
    let shown = s.text(&["analytics", "demo"]);
    assert!(shown.ends_with(section), "{shown}");

    // Without delegated sessions the tree adds up to the same.
    let tree = s.d.repo.run(&["analytics", "demo", "--recursive"]);
    assert_eq!(tree["context"], analytics["context"]);
    let shown = s.text(&["analytics", "demo", "--recursive"]);
    assert!(shown.ends_with(section), "{shown}");
}

#[test]
fn held_locks_and_broken_logs_never_block_execute() {
    let s = Session::new();
    let notes = s.recorder("notes");
    s.notes(&notes, "T1", json!(["kept"]));
    s.notes(&notes, "T2", json!(["two"]));
    s.register(&s.scoped("notes", &notes, ""));
    s.publish(TWO);

    // A held status lock delays execute by its 2 s bound once per provider
    // call, then warns. The upper limit leaves room for the command's own
    // work on a busy machine; a lock without a bound would never return.
    let bounded = |started: Instant| {
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
    };
    let dir = s.home.join(".forge/plugins");
    fs::create_dir_all(&dir).unwrap();
    let status = fs::File::create(dir.join("status.lock")).unwrap();
    status.lock().unwrap();
    let started = Instant::now();
    let (first, stderr) = s.execute();
    bounded(started);
    assert_eq!(s.calls(&notes).len(), 1);
    assert!(stderr.contains("plugin status not saved"), "{stderr}");
    let t1 = by_task(&first["requests"], "T1").clone();
    assert_eq!(t1["plugins"], json!({"notes": ["kept"]}));
    drop(status);

    // A held log lock delays and warns the same way, and loses no entry
    // already written.
    let (path, entries) = s.log();
    let held = fs::File::create(path.with_extension("lock")).unwrap();
    held.lock().unwrap();
    let started = Instant::now();
    let (_, stderr) = s.execute();
    bounded(started);
    assert!(stderr.contains("forge: warning: delivery log"), "{stderr}");
    assert_eq!(s.log().1, entries);
    drop(held);

    // A secret that cannot be read delivers the notes but records nothing
    // rather than an unkeyed hash.
    let key = s.home.join(".forge/plugins.key");
    let secret = fs::read(&key).unwrap();
    fs::write(&key, "short").unwrap();
    let (run, stderr) = s.execute();
    assert_eq!(
        by_task(&run["requests"], "T1")["plugins"],
        json!({"notes": ["kept"]})
    );
    assert!(stderr.contains("nothing recorded"), "{stderr}");
    assert_eq!(s.log().1, entries);
    fs::write(&key, &secret).unwrap();

    // A log that cannot be read or written never fails a reply, which then
    // records nothing.
    let logs = s.home.join(".forge/deliveries");
    let moved = s.home.join("deliveries.moved");
    fs::rename(&logs, &moved).unwrap();
    fs::write(&logs, "not a directory").unwrap();
    let (run, stderr) = s.execute();
    assert!(stderr.contains("forge: warning: delivery log"), "{stderr}");
    assert_eq!(
        by_task(&run["requests"], "T1")["plugins"],
        json!({"notes": ["kept"]})
    );
    s.d.implement(&t1, "first page");
    assert_eq!(s.context("submitted", "T1"), Value::Null);
    fs::remove_file(&logs).unwrap();
    fs::rename(&moved, &logs).unwrap();
}

#[test]
fn a_delegated_child_session_records_only_its_own_deliveries() {
    let s = Session::new();
    let notes = s.recorder("notes");
    s.notes_in(&notes, "demo", "T1", json!(["for the parent"]));
    s.notes_in(&notes, "demo", "T2", json!(["for the parent's own task"]));
    s.notes_in(&notes, "sub", "T1", json!(["for the child"]));
    s.register(&s.scoped("notes", &notes, ""));
    let start = s.d.start(TWO);
    // The parent keeps T2 and records its delivery.
    let start =
        s.d.implement(by_task(&start["requests"], "T2"), "second page");
    // A handoff row of the parent's task, which has the same id, role and
    // round as the child's.
    s.handoff("T1", "implementer");
    let split = json!({"result":"split","child":"sub","tasks":[
        {"id":"T1","title":"Child page","kind":"docs","owns":["one.md"],"verify":["docs"],"depends":[]}
    ]});
    s.d.reply(by_task(&start["requests"], "T1"), split, None);
    let trees = s.d.repo.run(&["worktrees"]);
    let sub = trees["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tree| tree["branch"] == "forge/sub/session")
        .unwrap();
    let dispatcher = PathBuf::from(sub["path"].as_str().unwrap());
    let digest = s.d.repo.at(&dispatcher, &["validate", "sub"])["digest"].clone();
    s.d.repo.at(&dispatcher, &["plan", "sub"]);
    s.d.repo.at(
        &dispatcher,
        &[
            "approve",
            "sub",
            "--by",
            "operator",
            "--digest",
            digest.as_str().unwrap(),
        ],
    );
    commit(&dispatcher);
    let child = s.d.run();
    let request = child["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["session"] == "sub")
        .unwrap_or_else(|| panic!("{child}"));
    assert_eq!(request["plugins"], json!({"notes": ["for the child"]}));
    s.d.implement(request, "child page");
    assert_eq!(
        context_in(&dispatcher.join(".forge/sessions/sub"), "submitted", "T1"),
        json!([s.record("notes", &[json!("for the child")])])
    );

    // Recursive analytics adds up the tree below the named session; plain
    // analytics counts that session alone.
    let context = |deliveries: u64, bytes: usize| {
        json!({"providers": {"notes": {"deliveries": deliveries, "errors": {}, "trimmed": 0,
            "bytes": bytes}}, "unlisted": 0, "omitted": 0})
    };
    let own = json!("for the parent's own task").to_string().len();
    let delegated = json!("for the child").to_string().len();
    for (args, expected) in [
        (&["analytics", "demo"][..], context(1, own)),
        (&["analytics", "sub"], context(1, delegated)),
        (
            &["analytics", "demo", "--recursive"],
            context(2, own + delegated),
        ),
        (&["analytics", "sub", "--recursive"], context(1, delegated)),
    ] {
        assert_eq!(s.d.repo.run(args)["context"], expected, "{args:?}");
    }
    // Outside a session branch and without a name it covers every session.
    let detached = s.d.repo.root.with_file_name("detached");
    let path = detached.to_str().unwrap();
    git(
        &s.d.repo.root,
        &["worktree", "add", "-q", "--detach", path, "HEAD"],
    );
    let all = s.d.repo.at(&detached, &["analytics", "--recursive"]);
    assert_eq!(all["session"], Value::Null);
    assert_eq!(all["context"], context(2, own + delegated));
}

/// Whether `text` is in a file below `dir`.
fn holds(dir: &Path, text: &str) -> bool {
    fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        if path.is_dir() {
            holds(&path, text)
        } else {
            String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(text)
        }
    })
}

#[test]
fn notes_with_a_finding_are_withheld_and_marked() {
    let s = Session::new();
    let secret = token();
    let notes = s.recorder("notes");
    let fine = json!({"text": "fine"});
    // In a string of its own, with the escapes of JSON, and as a value that
    // is a secret only next to its name.
    let quoted = format!("first\nuse {secret}\n");
    let value = &secret[4..28];
    s.notes(
        &notes,
        "T1",
        json!([{"text": quoted}, fine, {"password": value}, format!("token = \"{value}\"")]),
    );
    s.notes(&notes, "T2", json!([secret]));
    // The budget keeps one note: withheld ones do not count against it.
    s.register(&s.scoped("notes", &notes, "budget = 256"));
    let first = s.d.start(TWO);
    let t1 = by_task(&first["requests"], "T1").clone();
    assert_eq!(t1["plugins"], json!({"notes": [fine]}));
    assert_eq!(
        t1["plugins_withheld"],
        json!({"notes": {"count": 3, "rules": ["assigned-secret", "github-token"]}})
    );
    assert!(t1.get("plugins_truncated").is_none(), "{t1}");
    let mark = json!({"notes": {"count": 1, "rules": ["github-token"]}});
    for packet in [
        by_task(&first["requests"], "T2"),
        &s.handoff("T2", "implementer"),
    ] {
        assert!(packet.get("plugins").is_none(), "{packet}");
        assert_eq!(packet["plugins_withheld"], mark);
        assert!(!packet.to_string().contains(value));
    }
    let shown = s.text(&["handoff", "demo", "T2", "--role", "implementer"]);
    assert!(!shown.contains(value), "{shown}");

    // In the JSON of the note, `\t` stands between the name and its value.
    let tabs = format!("password\t=\t{value}");
    s.notes(&notes, "T2", json!([tabs, {tabs.as_str(): 1}, fine]));
    let packet = s.handoff("T2", "implementer");
    assert_eq!(packet["plugins"], json!({"notes": [fine]}));
    assert_eq!(
        packet["plugins_withheld"],
        json!({"notes": {"count": 2, "rules": ["assigned-secret"]}})
    );

    // The mark is outside the request ID, and the reply is accepted.
    s.d.implement(&t1, "first page");
    assert_eq!(
        s.context("submitted", "T1"),
        json!([s.record("notes", std::slice::from_ref(&fine))])
    );
    assert!(!holds(&s.home, value) && !holds(&s.d.repo.root, value));
}

#[test]
fn versions_and_errors_with_a_finding_show_only_the_rule() {
    let env = Env::new();
    let secret = token();
    let loud = env.script("loud", &format!("echo 'denied: {secret}' >&2\nexit 1"));
    // Cut to its limit, the message would end in the middle of the token.
    let padding = "x ".repeat(80);
    let long = env.script("long", &format!("echo '{padding}{secret}' >&2\nexit 1"));
    let answer = ANSWER.replace("1.0.0", &format!("1 {secret}"));
    let named = env.script("named", &format!("printf '%s' '{answer}'"));
    let answer = ANSWER.replace("\"tasks\"", &format!("\"{secret}\":1,\"tasks\""));
    let keyed = env.script("keyed", &format!("printf '%s' '{answer}'"));
    let entries: String = [
        ("keyed", keyed),
        ("loud", loud),
        ("long", long),
        ("named", named),
    ]
    .iter()
    .map(|(name, script)| env.scoped(name, script, ""))
    .collect();
    env.registry(&entries);
    let report = env.json(&["plugins", "--check"], false);
    for name in ["keyed", "loud", "long"] {
        let error = &by_name(&report["checks"], name)["error"];
        assert_eq!(error["message"], "withheld: github-token", "{name}");
    }
    let named = by_name(&report["checks"], "named");
    assert_eq!(named["version"], "withheld: github-token");
    let part = &secret[..12];
    assert!(!report.to_string().contains(part), "{report}");
    for args in [
        &["plugins"][..],
        &["plugins", "--check"],
        &["inbox", "--only"],
    ] {
        let shown = stdout(&env.forge(args));
        assert!(shown.contains("withheld: github-token"), "{shown}");
        assert!(!shown.contains(part), "{shown}");
    }
    assert!(!holds(&env.home, part));
}

/// Put a name on the deny list.
fn deny(repo: &TestRepo, name: &str) {
    let input = repo.root.with_file_name("names");
    fs::write(&input, name).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_forge"))
        .current_dir(&repo.root)
        .env("HOME", repo.root.with_file_name("test-home"))
        .args(["secrets", "add"])
        .stdin(fs::File::open(&input).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn an_escape_or_a_cut_hides_no_finding_in_an_error() {
    let env = Env::new();
    deny(&env.repo, "Blue Harbor\n");
    let secret = token();
    // Each key is escaped in the message, but scanned before that.
    let keyed = |key: String| ANSWER.replace("\"tasks\"", &format!("\"{key}\":1,\"tasks\""));
    let answers = [
        ("coloured", keyed(format!("\\u001b[31m{secret}\\u001b[0m"))),
        ("nul", keyed(format!("\\u0000{secret}"))),
        ("spaced", keyed("Blue\\u00a0Harbor".into())),
        (
            "task",
            ANSWER.replace("{}", &format!("{{\"T1 \\u001b[1m{secret}\":[]}}")),
        ),
    ];
    let mut entries = String::new();
    for (name, answer) in &answers {
        let file = env.bin.join(format!("{name}.json"));
        fs::write(&file, answer).unwrap();
        let script = env.script(name, &format!("cat '{}'", file.display()));
        entries += &env.scoped(name, &script, "");
    }
    // The limit for stderr is in the middle of the token.
    let long = format!("printf '%4060s%s' '' {secret} >&2\nprintf ' more' >&2");
    entries += &env.scoped("long", &env.script("long", &long), "");
    env.registry(&entries);
    let report = env.json(&["plugins", "--check"], false);
    let message = |name| by_name(&report["checks"], name)["error"]["message"].clone();
    for name in ["coloured", "nul", "task"] {
        assert_eq!(message(name), "withheld: github-token", "{name}");
    }
    assert_eq!(message("spaced"), "withheld: private-name");
    assert_eq!(message("long"), "stderr exceeds 4 KiB");
    let shown = stdout(&env.forge(&["plugins"]));
    for part in [&secret[..12], "Harbor"] {
        assert!(!report.to_string().contains(part), "{report}");
        assert!(!shown.contains(part), "{shown}");
        assert!(!holds(&env.home, part));
    }

    // The registry is the user's own file, but its error is shown as well.
    env.registry(&format!("[context.a]\ncommand = [\"{secret}\"]\n"));
    for args in [&["plugins"][..], &["inbox", "--only"]] {
        let shown = stdout(&env.forge(args));
        assert!(
            shown.contains("plugins.toml: withheld: github-token"),
            "{shown}"
        );
    }
}

#[test]
fn older_deliveries_with_a_finding_reach_no_event() {
    let s = Session::new();
    let secret = token();
    let (notes, harbor) = (s.recorder("notes"), s.recorder("harbor"));
    s.notes(&notes, "T1", json!(["one"]));
    s.notes(&harbor, "T1", json!(["two"]));
    s.register(&format!(
        "{}{}",
        s.scoped("notes", &notes, ""),
        s.scoped("blue-harbor", &harbor, "")
    ));
    let first = s.d.start(TWO);
    let t1 = by_task(&first["requests"], "T1").clone();
    // The log of a release that did not scan, and a name that is new on the
    // list.
    let (path, _) = s.log();
    let raw = fs::read_to_string(&path).unwrap();
    fs::write(&path, raw.replace("2.0.0", &secret)).unwrap();
    deny(&s.d.repo, "Blue Harbor\n");

    let reply = json!({"request_id": t1["request_id"], "result": "implemented"});
    let file = s.d.repo.root.with_file_name("reply.json");
    fs::write(&file, reply.to_string()).unwrap();
    let worktree = PathBuf::from(t1["worktree"].as_str().unwrap());
    fs::write(worktree.join("one.md"), "first page").unwrap();
    let mut args: Vec<&str> = s.d.args.iter().map(String::as_str).collect();
    args.extend(["--reply", file.to_str().unwrap()]);
    let (_, warnings) = s.forge(&args);
    assert!(
        warnings.contains("the version of notes has a finding (github-token)"),
        "{warnings}"
    );
    assert!(
        warnings.contains("the name of a provider has a finding (private-name)"),
        "{warnings}"
    );
    assert!(!warnings.contains(&secret) && !warnings.contains("blue-harbor"));
    let mut expected = s.record("notes", &[json!("one")]);
    expected.as_object_mut().unwrap().remove("version");
    assert_eq!(s.context("submitted", "T1"), json!([expected]));
    for raw in s.events() {
        assert!(
            !raw.contains(&secret) && !raw.contains("blue-harbor"),
            "{raw}"
        );
    }
}

#[test]
fn without_a_working_deny_list_no_provider_runs() {
    let s = Session::new();
    let notes = s.recorder("notes");
    s.notes(&notes, "T1", json!(["one"]));
    s.register(&s.scoped("notes", &notes, ""));
    s.publish(TWO);
    s.dispatch();
    let list = s.home.join(".forge/secrets.toml");
    fs::write(&list, "damaged").unwrap();
    let row = s.handoff("T1", "implementer");
    assert!(row.get("plugins").is_none(), "{row}");
    let error = &row["plugin_errors"]["registry"];
    assert_eq!(error["kind"], "registry");
    assert!(
        error["message"].as_str().unwrap().contains("secrets.toml"),
        "{row}"
    );
    assert!(s.calls(&notes).is_empty());
    s.d.repo.fails(&["plugins", "--check"], "secrets.toml");
    fs::remove_file(&list).unwrap();
    let row = s.handoff("T1", "implementer");
    assert_eq!(row["plugins"], json!({"notes": ["one"]}));
}

/// Each provider answers only after the other one has started.
#[test]
fn providers_run_at_the_same_time_and_answer_in_name_order() {
    let s = Session::new();
    s.d.start(TWO);
    let waits = |name: &str, other: &str| {
        let body = format!(
            "cat >/dev/null\ntouch \"$0.up\"\nwhile ! [ -e \"${{0%/*}}/{other}.up\" ]; do sleep 0.02; done\nprintf '%s' '{ANSWER}'"
        );
        script(&s.bin, name, &body)
    };
    let (a, b) = (waits("a", "b"), waits("b", "a"));
    let limit = "timeout = 10\n";
    s.register(&(s.scoped("b", &b, limit) + &s.scoped("a", &a, limit)));
    let (check, _) = s.forge(&["plugins", "--check"]);
    let names: Vec<_> = check["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), c["ok"] == true))
        .collect();
    assert_eq!(names, [("a", true), ("b", true)]);
    for name in ["a.up", "b.up"] {
        fs::remove_file(s.bin.join(name)).unwrap();
    }
    let (value, _) = s.execute();
    assert_eq!(value["requests"].as_array().unwrap().len(), 2);
    for request in value["requests"].as_array().unwrap() {
        assert!(request["plugin_errors"].is_null(), "{request}");
    }
    assert!(s.bin.join("a.up").exists() && s.bin.join("b.up").exists());
}
