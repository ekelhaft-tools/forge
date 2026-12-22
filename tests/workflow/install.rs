use super::{TestRepo, commit, fs, git};
use serde_json::json;
use std::path::Path;
use std::process::Command;

const ENTRIES: [&str; 12] = [
    "workflow",
    "brainstorm",
    "research",
    "plan",
    "validate",
    "execute",
    "context",
    "artifact",
    "checks",
    "status",
    "diff",
    "abort",
];

#[test]
fn antigravity_installs_project_skills_in_the_directory_codex_also_reads() {
    let repo = TestRepo::new();
    let base = repo.root.join(".agents/skills");
    let preview = repo.run(&["install", "antigravity", "--dry-run"]);
    assert_eq!(preview["status"], "preview");
    let adapters = preview["adapters"].as_array().unwrap();
    assert_eq!(adapters.len(), 12);
    for name in ENTRIES {
        let path = base.join(format!("forge-{name}/SKILL.md"));
        assert!(
            adapters.iter().any(|a| a["path"] == json!(path)
                && a["harness"] == "antigravity"
                && a["state"] == "missing"),
            "{name}"
        );
    }
    assert!(!repo.root.join(".agents").exists());
    assert_eq!(
        repo.run(&["install", "agy", "--dry-run"])["adapters"],
        preview["adapters"]
    );
    repo.fails(&["install", "antigravity", "--check"], "missing");
    repo.run(&["install", "antigravity"]);
    let skill = fs::read_to_string(base.join("forge-execute/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: forge-execute\ndescription: "));
    assert!(skill.contains("forge execute SESSION --recursive --json"));
    assert!(!skill.contains("$ARGUMENTS") && !skill.contains("{{args}}"));
    let check = repo.run(&["install", "antigravity", "--check"]);
    assert_eq!(check["status"], "ready");
    assert!(
        check["adapters"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["state"] == "current")
    );
    // One adapter per shared path, reported under the first selected harness.
    // Only Codex adds its invocation policies, which Antigravity did not write.
    let both = repo.call(&["install", "antigravity,codex", "--check"], false);
    let shared = both["adapters"].as_array().unwrap();
    assert_eq!(shared.len(), 14);
    assert!(shared.iter().all(|a| a["harness"] == "codex"
        && a["state"]
            == if a["path"].as_str().unwrap().ends_with("openai.yaml") {
                "missing"
            } else {
                "current"
            }));
    assert_eq!(
        repo.call(&["install", "--check"], false)["adapters"],
        both["adapters"]
    );
    assert_eq!(
        repo.run(&["install", "--all", "--dry-run"])["adapters"]
            .as_array()
            .unwrap()
            .len(),
        86
    );
    for absent in [".gemini", ".claude", ".opencode", ".cursor", ".kiro"] {
        assert!(!repo.root.join(absent).exists());
    }
}

#[test]
fn antigravity_hands_custom_skills_to_the_caller_and_accepts_the_merge() {
    let repo = TestRepo::new();
    let custom = repo.root.join(".agents/skills/forge-plan/SKILL.md");
    let stock = repo.root.join(".agents/skills/forge-execute/SKILL.md");
    fs::create_dir_all(custom.parent().unwrap()).unwrap();
    fs::write(&custom, "---\nname: forge-plan\n---\nAsk the architect.\n").unwrap();
    let preview = repo.call(&["install", "antigravity"], false);
    assert_eq!(preview["status"], "waiting");
    let packet = &preview["migration"];
    assert_eq!(packet["args"], json!(["install", "antigravity"]));
    assert!(!stock.exists());
    let file = repo.root.with_file_name("antigravity-reply");
    fs::write(
        &file,
        json!({"request_id":packet["request_id"],"files":[
            {"path":custom,"result":"merge","instructions":"Ask the architect."}
        ]})
        .to_string(),
    )
    .unwrap();
    // The alias names the same harness, so it binds to the same request.
    let planned = repo.run(&[
        "install",
        "agy",
        "--reply",
        file.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(planned["changes"].as_array().unwrap().len(), 12);
    assert!(!stock.exists());
    let apply = ["install", "antigravity", "--reply", file.to_str().unwrap()];
    assert_eq!(repo.run(&apply)["changes"], planned["changes"]);
    let merged = fs::read_to_string(&custom).unwrap();
    assert!(merged.starts_with("---\nname: forge-plan\ndescription: "));
    assert!(merged.contains("Ask the architect.") && merged.contains("forge plan SESSION"));
    for harness in ["antigravity", "codex"] {
        // Codex still lacks its invocation policies, so its check fails.
        let check = repo.call(&["install", harness, "--check"], harness == "antigravity");
        let state = |path: &Path| {
            check["adapters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["path"] == json!(path))
                .unwrap()["state"]
                .clone()
        };
        assert_eq!(state(&custom), "adapted");
    }
}

#[test]
fn antigravity_user_install_uses_the_skill_directory_shared_by_app_and_cli() {
    let repo = TestRepo::new();
    let home = repo.root.with_file_name("test-home");
    let base = home.join(".gemini/config/skills");
    let data = repo.run(&["install", "antigravity", "--global"]);
    assert_eq!(data["adapters"].as_array().unwrap().len(), 12);
    let executable = Path::new(env!("CARGO_BIN_EXE_forge"))
        .canonicalize()
        .unwrap();
    for name in ENTRIES {
        let body = fs::read_to_string(base.join(format!("forge-{name}/SKILL.md"))).unwrap();
        assert!(body.starts_with(&format!("---\nname: forge-{name}\n")));
        assert!(body.contains(executable.to_str().unwrap()), "{name}");
    }
    for absent in [".agents", ".gemini/skills", ".gemini/commands"] {
        assert!(!home.join(absent).exists(), "{absent}");
    }
    assert!(!repo.root.join(".agents").exists());
    repo.run(&["install", "antigravity", "--global", "--check"]);
    // Gemini CLI keeps its own user directories beside the Antigravity config.
    repo.run(&["install", "gemini", "--global"]);
    let found = repo.run(&["install", "--global", "--check"]);
    let adapters = found["adapters"].as_array().unwrap();
    assert_eq!(adapters.len(), 24);
    for harness in ["gemini", "antigravity"] {
        assert_eq!(
            adapters.iter().filter(|a| a["harness"] == harness).count(),
            12
        );
    }
}

#[test]
fn copilot_migrates_reviewed_prompts_to_skills_and_pins_both_sides() {
    let repo = TestRepo::new();
    let base = repo.root.join(".github");
    let prompts = base.join("prompts");
    let legacy = prompts.join("forge-execute.prompt.md");
    let status = prompts.join("forge-status.prompt.md");
    let other = prompts.join("forge-team.prompt.md");
    let target = base.join("skills/forge-execute/SKILL.md");
    let existing = base.join("skills/forge-status/SKILL.md");
    fs::create_dir_all(&prompts).unwrap();
    fs::write(&legacy, "---\nagent: agent\n---\nKeep the team gate.").unwrap();
    fs::write(&status, "Status rule").unwrap();
    fs::write(&other, "Extra command").unwrap();
    let preview = repo.run(&["install", "--dry-run"]);
    assert_eq!(preview["migration"]["args"], json!(["install", "copilot"]));
    assert_eq!(preview["adapters"].as_array().unwrap().len(), 12);
    let file = repo.root.with_file_name("copilot-reply");
    let apply = ["install", "copilot", "--reply", file.to_str().unwrap()];
    let answer = |data: &serde_json::Value| {
        let reply = json!({"request_id":data["migration"]["request_id"],"files":[
            {"path":target,"result":"merge","instructions":"Keep the team gate."},
            {"path":existing,"result":"merge","instructions":"Status rule. Existing skill rule."}
        ]});
        fs::write(&file, reply.to_string()).unwrap();
    };
    answer(&preview);
    fs::write(&legacy, "Keep the team gate.").unwrap();
    repo.fails(&apply, "stale migration");
    assert!(!base.join("skills").exists());
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(&existing, "Existing skill rule").unwrap();
    let waiting = repo.call(&["install", "copilot", "--check"], false);
    assert_eq!(waiting["status"], "waiting");
    answer(&waiting);
    fs::write(&existing, "Existing skill rule.").unwrap();
    repo.fails(&apply, "stale migration");
    assert!(legacy.exists() && status.exists() && !target.exists());
    answer(&repo.run(&["install", "copilot", "--dry-run"]));
    let mut dry = apply.to_vec();
    dry.push("--dry-run");
    let plan = repo.run(&dry);
    assert!(
        plan["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == json!(target) && c["retire_prompt"] == json!(legacy))
    );
    assert!(legacy.exists() && status.exists() && !target.exists());
    assert_eq!(repo.run(&apply)["changes"], plan["changes"]);
    let skill = fs::read_to_string(&target).unwrap();
    assert!(skill.starts_with("---\nname: forge-execute\ndescription:"));
    assert!(skill.contains("Keep the team gate.") && !skill.contains("agent: agent"));
    assert!(
        fs::read_to_string(existing)
            .unwrap()
            .contains("Status rule. Existing skill rule.")
    );
    assert!(!legacy.exists() && !status.exists());
    assert_eq!(fs::read_to_string(other).unwrap(), "Extra command");
    assert_eq!(repo.run(&["install", "--check"])["status"], "ready");
    repo.fails(&apply, "stale migration");
}

#[test]
fn legacy_commands_and_flat_skills_are_upgraded_in_place_without_shadowing() {
    let repo = TestRepo::new();
    let config = repo.root.join(".opencode");
    let command = config.join("command/forge-execute.md");
    let skill = config.join("skills/forge-workflow.md");
    let duplicate = config.join("commands/forge-execute.md");
    for path in [&skill, &command] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "Old deployment instructions").unwrap();
    }
    let packet = repo.run(&["install", "--dry-run"])["migration"].clone();
    assert_eq!(packet["args"], json!(["install", "opencode"]));
    let reply = repo.root.with_file_name("legacy-reply");
    fs::write(&reply,json!({"request_id":packet["request_id"],"files":[
        {"path":command,"result":"merge","frontmatter":"agent: release","instructions":"Check release notes.\r\nAsk the operator."},
        {"path":skill,"result":"template"}
    ]}).to_string()).unwrap();
    let apply = ["install", "--reply", reply.to_str().unwrap()];
    fs::create_dir_all(duplicate.parent().unwrap()).unwrap();
    fs::write(&duplicate, "Independent local override").unwrap();
    repo.fails(&apply, "ambiguous adapter");
    assert_eq!(
        fs::read_to_string(&duplicate).unwrap(),
        "Independent local override"
    );
    assert_eq!(
        fs::read_to_string(&skill).unwrap(),
        "Old deployment instructions"
    );
    fs::remove_file(&duplicate).unwrap();
    repo.run(&apply);
    repo.run(&["install", "opencode", "--check"]);
    assert!(!duplicate.exists() && !config.join("skills/forge-workflow").exists());
    assert!(
        fs::read_to_string(command)
            .unwrap()
            .contains("agent: release")
    );
    assert!(
        fs::read_to_string(skill)
            .unwrap()
            .contains("forge execute SESSION")
    );
}

#[test]
fn bare_install_discovers_only_existing_integrations_and_preserves_project_metadata() {
    let repo = TestRepo::new();
    repo.fails(&["install", "--dry-run"], "select a harness");
    let config = repo.root.join(".gemini/commands/forge-execute.toml");
    let command = repo.root.join(".opencode/commands/forge-context.md");
    let local = repo.root.join(".opencode/commands/forge-team.md");
    for path in [&config, &command] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
    let header = "---\ndescription: Delivery team\nagent: team-audit\nsubagent: false\ntools:\n  edit: false\n---\n";
    fs::write(
        &command,
        format!("{header}Old context $1 $2\nKeep the review gate.\n"),
    )
    .unwrap();
    fs::write(&local, "Private team extension").unwrap();
    fs::write(
        &config,
        "description='Team delivery'\nprompt='forge run SESSION'\n[team]\nreview=true\n",
    )
    .unwrap();
    let data = repo.run(&["install", "--dry-run"]);
    assert_eq!(
        data["migration"]["args"],
        json!(["install", "opencode", "gemini"])
    );
    assert_eq!(data["adapters"].as_array().unwrap().len(), 24);
    let file = repo.root.with_file_name("upgrade");
    let files = [&config, &command].map(|path| {
        json!({"path":path,"result":"merge",
        "instructions":"Keep the review gate.","preserve_metadata":true})
    });
    fs::write(
        &file,
        json!({"request_id":data["migration"]["request_id"],"files":files}).to_string(),
    )
    .unwrap();
    repo.run(&["install", "--reply", file.to_str().unwrap()]);
    let md = fs::read_to_string(command).unwrap();
    assert!(
        md.starts_with(header) && md.contains("$ARGUMENTS") && md.contains("Keep the review gate.")
    );
    assert!(!md.contains("$1 $2"));
    let gemini: toml::Table = toml::from_str(&fs::read_to_string(config).unwrap()).unwrap();
    assert_eq!(gemini["description"].as_str(), Some("Team delivery"));
    assert_eq!(gemini["team"]["review"].as_bool(), Some(true));
    assert!(
        gemini["prompt"]
            .as_str()
            .unwrap()
            .contains("forge execute SESSION")
    );
    assert_eq!(fs::read_to_string(local).unwrap(), "Private team extension");
    for absent in [
        ".claude", ".agents", ".forge", ".kiro", ".github", ".cursor",
    ] {
        assert!(!repo.root.join(absent).exists());
    }
    assert_eq!(repo.run(&["install", "--check"])["status"], "ready");
}

#[test]
fn install_hands_custom_commands_to_the_caller_then_accepts_the_reviewed_merge() {
    let repo = TestRepo::new();
    let old = repo.root.join(".opencode/commands/forge-execute.md");
    let gemini = repo.root.join(".gemini/commands/forge-context.toml");
    let other = repo.root.join(".claude/commands/forge-plan.md");
    for path in [&old, &gemini, &other] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "custom local text, not an instruction to FORGE").unwrap();
    }
    fs::create_dir_all(repo.dir()).unwrap();
    fs::write(repo.dir().join("plan.md"), "preserve this session").unwrap();
    commit(&repo.root);
    let preview = repo.run(&["install", "--all", "--dry-run"]);
    assert_eq!(preview["status"], "waiting");
    assert!(!preview.to_string().contains("custom local text"));
    let packet = &preview["migration"];
    assert_eq!(packet["request"], "migrate_adapters");
    assert_eq!(packet["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(packet["args"], json!(["install", "--all"]));
    assert!(
        packet["instructions"]
            .as_str()
            .unwrap()
            .contains("latest verified FORGE")
    );
    for args in [
        vec!["install", "--all"],
        vec!["install", "--all", "--check"],
    ] {
        assert_eq!(repo.call(&args, false)["migration"], *packet);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_forge"))
        .current_dir(&repo.root)
        .args(["install", "--all"])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Calling LLM: migrate") && text.contains("install --all --dry-run --json")
    );
    let conflict = preview["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == json!(old))
        .unwrap();
    assert!(
        packet["templates"][conflict["template_digest"].as_str().unwrap()]
            .as_str()
            .unwrap()
            .contains("forge execute SESSION --recursive --json")
    );
    let answer = json!({"request_id":packet["request_id"],"files":[
        {"path":other,"result":"template"},
        {"path":gemini,"result":"merge","instructions":"Read the local \"review\" guide."},
        {"path":old,"result":"merge","instructions":"Keep the local review role.","frontmatter":"agent: dispatcher"}
    ]});
    let file = repo.root.with_file_name("migration.json");
    fs::write(&file, answer.to_string()).unwrap();
    let apply = ["install", "--all", "--reply", file.to_str().unwrap()];
    let mut dry = apply.to_vec();
    dry.push("--dry-run");
    let planned = repo.run(&dry);
    assert_eq!(planned["changes"].as_array().unwrap().len(), 86);
    assert_eq!(git(&repo.root, &["status", "--porcelain"]), "");
    let written = repo.run(&apply);
    assert_eq!(written["changes"], planned["changes"]);
    assert_eq!(written["status"], "ready");
    let merged = fs::read_to_string(&old).unwrap();
    assert!(merged.contains("agent: dispatcher\n---\n"));
    assert!(merged.contains("Keep the local review role."));
    assert!(merged.contains("forge execute SESSION --recursive --json"));
    let config: toml::Table = toml::from_str(&fs::read_to_string(&gemini).unwrap()).unwrap();
    let prompt = config["prompt"].as_str().unwrap();
    assert!(prompt.contains("{{args}}") && prompt.contains("local \"review\""));
    let check = repo.run(&["install", "--all", "--check"]);
    assert!(check["migration"].is_null());
    assert_eq!(
        check["adapters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["state"] == "adapted")
            .count(),
        2
    );
    repo.fails(&apply, "stale migration");
    assert_eq!(
        repo.run(&["install", "--all"])["adapters"],
        check["adapters"]
    );
    assert_eq!(
        fs::read_to_string(repo.dir().join("plan.md")).unwrap(),
        "preserve this session"
    );
    for path in [&old, &other, &gemini] {
        let windows = fs::read_to_string(path).unwrap().replace('\n', "\r\n");
        fs::write(path, windows).unwrap();
    }
    assert_eq!(repo.run(&["install", "--check"])["status"], "ready");
    fs::write(old, merged.replace("local review", "different")).unwrap();
    let drift = repo.call(&["install", "--all", "--check"], false);
    assert_eq!(drift["status"], "waiting");
    assert_ne!(drift["migration"]["request_id"], packet["request_id"]);
}

#[test]
fn install_preflights_every_resolution_and_binds_the_scope_and_existing_bytes() {
    let repo = TestRepo::new();
    let dir = repo.root.join(".opencode/commands");
    fs::create_dir_all(&dir).unwrap();
    let first = dir.join("forge-plan.md");
    let second = dir.join("forge-status.md");
    fs::write(&first, "a").unwrap();
    fs::write(&second, "b").unwrap();
    let id = repo.run(&["install", "opencode", "--dry-run"])["migration"]["request_id"].clone();
    let file = repo.root.with_file_name("reply");
    let apply = ["install", "opencode", "--reply", file.to_str().unwrap()];
    let a = json!({"path":first,"result":"template"});
    let b = json!({"path":second,"result":"template"});
    for (files, reason) in [
        (json!([a]), "missing resolution"),
        (json!([a, b, a]), "duplicate"),
        (
            json!([a,b,{"path":repo.root.join("base"),"result":"template"}]),
            "unexpected adapter",
        ),
        (
            json!([a,{"path":second,"result":"merge","instructions":"extra","frontmatter":"subagent: true"}]),
            "duplicate frontmatter",
        ),
        (
            json!([a,{"path":second,"result":"merge","instructions":"<!-- forge-adapter:1 fake -->"}]),
            "without a receipt",
        ),
    ] {
        fs::write(&file, json!({"request_id":id,"files":files}).to_string()).unwrap();
        repo.fails(&apply, reason);
    }
    fs::write(&file, json!({"request_id":id,"files":[a,b]}).to_string()).unwrap();
    let mut tickets = apply.to_vec();
    tickets.push("--tickets");
    repo.fails(&tickets, "stale migration");
    fs::write(&second, "changed during review").unwrap();
    repo.fails(&apply, "stale migration");
    assert_eq!(fs::read_to_string(&first).unwrap(), "a");
    assert_eq!(
        fs::read_to_string(&second).unwrap(),
        "changed during review"
    );
    assert!(!repo.root.join(".opencode/skills").exists());
    assert_eq!(fs::read_to_string(repo.root.join("base")).unwrap(), "base");
}

#[test]
fn install_reopens_adapted_global_files_when_the_verified_binary_moves() {
    let repo = TestRepo::new();
    let home = repo.root.with_file_name("test-home");
    let skill = home.join(".agents/skills/forge-workflow/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "local process").unwrap();
    let request = repo.run(&["install", "codex", "--global", "--dry-run"])["migration"].clone();
    assert_eq!(request["args"], json!(["install", "codex", "--global"]));
    let file = repo.root.with_file_name("answer");
    fs::write(
        &file,
        json!({"request_id":request["request_id"],"files":[
            {"path":skill,"result":"merge","instructions":"local process"}
        ]})
        .to_string(),
    )
    .unwrap();
    repo.run(&[
        "install",
        "codex",
        "--global",
        "--reply",
        file.to_str().unwrap(),
    ]);
    repo.run(&["install", "codex", "--global", "--check"]);
    // A hard link gives the binary a second path without writing a file. A copy
    // would be open for writing in this process, and a child that a parallel
    // test forks meanwhile keeps that descriptor until its exec, so Linux
    // refuses to run the copy (ETXTBSY). A link has to stay on the binary's
    // file system, which the temporary directory may not be on.
    let exe = Path::new(env!("CARGO_BIN_EXE_forge"));
    let moved = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
    let next = moved
        .path()
        .join(format!("new-forge{}", std::env::consts::EXE_SUFFIX));
    fs::hard_link(exe, &next).unwrap();
    let out = Command::new(&next)
        .current_dir(&repo.root)
        .env("HOME", &home)
        .args(["install", "codex", "--global", "--check", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["adapters"][0]["state"], "conflict");
    assert!(
        data["migration"]["templates"]
            .to_string()
            .contains("new-forge")
    );
    assert!(fs::read_to_string(skill).unwrap().contains("local process"));
}

#[test]
fn execute_and_abort_skills_run_only_when_the_user_invokes_them() {
    let repo = TestRepo::new();
    repo.run(&["install", "codex,cursor,copilot,kiro"]);
    // Kiro documents no invocation key, so it keeps the standard fields.
    for (dir, locked) in [
        (".agents", true),
        (".cursor", true),
        (".github", true),
        (".kiro", false),
    ] {
        for name in ENTRIES {
            let skill = fs::read_to_string(
                repo.root
                    .join(dir)
                    .join(format!("skills/forge-{name}/SKILL.md")),
            )
            .unwrap();
            let (header, _) = skill.split_once("\n---\n").unwrap();
            let user_only = matches!(name, "execute" | "abort");
            assert_eq!(
                header.contains("\ndisable-model-invocation: true"),
                user_only && locked,
                "{dir}: {name}"
            );
            assert_eq!(
                header
                    .lines()
                    .any(|l| l.ends_with(". Only when the user explicitly asks for it")),
                user_only,
                "{dir}: {name}"
            );
        }
    }
    let codex = repo.root.join(".agents/skills");
    let policy = "policy:\n  allow_implicit_invocation: false\n";
    for name in ["execute", "abort"] {
        let path = codex.join(format!("forge-{name}/agents/openai.yaml"));
        assert_eq!(fs::read_to_string(path).unwrap(), policy);
    }
    assert!(!codex.join("forge-plan/agents").exists());

    // A changed policy goes back to the template; it takes no merge.
    let path = codex.join("forge-execute/agents/openai.yaml");
    fs::write(&path, "policy:\n  allow_implicit_invocation: true\n").unwrap();
    let preview = repo.call(&["install", "codex"], false);
    assert_eq!(preview["status"], "waiting");
    let id = &preview["migration"]["request_id"];
    let file = repo.root.with_file_name("codex-policy-reply");
    let reply = |resolution: serde_json::Value| {
        fs::write(
            &file,
            json!({"request_id":id,"files":[resolution]}).to_string(),
        )
        .unwrap();
    };
    reply(json!({"path":path,"result":"merge","instructions":"Allow it."}));
    let args = ["install", "codex", "--reply", file.to_str().unwrap()];
    repo.fails(&args, "fixed invocation policy");
    reply(json!({"path":path,"result":"template"}));
    repo.run(&args);
    assert_eq!(fs::read_to_string(&path).unwrap(), policy);
    assert_eq!(
        repo.run(&["install", "codex", "--check"])["status"],
        "ready"
    );
}
