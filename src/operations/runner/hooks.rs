//! Only the explicit operator configuration supplies executable names and argv.
//! Plans select declared checks by name; they cannot supply command strings.
use super::{Answer, Outcome, Repo, Request, Result, Value, git, json, model, session};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{Seek, Write},
    path::Path,
    process::{Command, Stdio},
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub checks: BTreeMap<String, Vec<String>>,
    pub tickets: Option<Vec<String>>,
}

pub(super) fn command(argv: &[String], cwd: &Path) -> Result<Command> {
    let (program, args) = argv.split_first().ok_or("missing executable")?;
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        cmd.env_remove(key);
    }
    Ok(cmd)
}

fn input(data: &Value) -> Result<std::fs::File> {
    let mut input = tempfile::tempfile().map_err(|e| e.to_string())?;
    writeln!(input, "{data}")
        .and_then(|_| input.rewind())
        .map_err(|e| e.to_string())?;
    Ok(input)
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let raw = session::read(path, git::PLAN_LIMIT)?;
        let config: Self = toml::from_str(&raw).map_err(|e| format!("execute config: {e}"))?;
        for key in config.checks.keys() {
            model::id(key)?;
        }
        for argv in config.checks.values().chain(&config.tickets) {
            if argv.first().is_none_or(|s| s.trim().is_empty())
                || argv.iter().any(|arg| arg.contains('\0'))
            {
                return Err("expected nonempty program and literal arguments".into());
            }
        }
        Ok(config)
    }

    pub fn check(&self, repo: &Repo, packet: &Request) -> Result<Answer> {
        let name = packet.context["check"].as_str().ok_or("missing check")?;
        let dir = packet.context["worktree"]
            .as_str()
            .ok_or("missing checkout")?;
        let argv = self.checks.get(name).ok_or("check not configured")?;
        let mut cmd = command(argv, Path::new(dir))?;
        cmd.env("FORGE_SESSION", &packet.session)
            .env("FORGE_TASK", packet.task.as_deref().ok_or("missing task")?)
            .env("FORGE_REVISION", &packet.revision)
            .env("FORGE_CHECK", name);
        let (code, digest) = logged(repo, &mut cmd, name)?;
        let spec = blake3::hash(json!(argv).to_string().as_bytes());
        Ok(Answer::Verified {
            outcome: if code == 0 {
                Outcome::Pass
            } else {
                Outcome::Fail
            },
            receipt: format!("local:exit={code}:argv={spec}:log={digest}"),
        })
    }

    /// Converge to desired state. The connector deduplicates by snapshot ID;
    /// retrying a failed sync never rewrites local workflow events.
    pub fn sync(
        &self,
        repo: &Repo,
        root: &str,
        tickets: &BTreeMap<String, Vec<Value>>,
    ) -> Result<bool> {
        let Some(argv) = &self.tickets else {
            return Ok(false);
        };
        if tickets.is_empty() {
            return Ok(false);
        }
        let mut desired = BTreeMap::new();
        for (issue, tasks) in tickets {
            let status = if tasks
                .iter()
                .any(|t| t["phase"] == "aborted" || t["phase"] == "paused")
            {
                "blocked"
            } else if tasks.iter().all(|t| t["status"] == "done") {
                "done"
            } else if tasks.iter().all(|t| t["status"] == "pending") {
                "pending"
            } else {
                "in_progress"
            };
            desired.insert(issue, status);
        }
        let mut data = json!({"protocol":1,"session":root,"issues":tickets,"desired":desired});
        data["snapshot"] = json!(
            blake3::hash(data.to_string().as_bytes())
                .to_hex()
                .to_string()
        );
        let status = command(argv, &repo.root)?
            .stdin(input(&data)?)
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("ticket sync: {e}"))?;
        if !status.success() {
            return Err(format!(
                "ticket sync failed ({status}); resume without replaying the reply"
            ));
        }
        Ok(true)
    }
}

pub(super) fn logged(repo: &Repo, cmd: &mut Command, name: &str) -> Result<(i32, blake3::Hash)> {
    let logs = repo.common()?.join("forge-checks");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let mut log = tempfile::NamedTempFile::new_in(&logs).map_err(|e| e.to_string())?;
    let output = || log.as_file().try_clone().map_err(|e| e.to_string());
    let code = cmd
        .stdout(output()?)
        .stderr(output()?)
        .status()
        .map_err(|e| format!("check {name}: {e}"))?
        .code()
        .ok_or_else(|| format!("check {name} interrupted"))?;
    log.rewind().map_err(|e| e.to_string())?;
    let mut hash = blake3::Hasher::new();
    std::io::copy(&mut log, &mut hash).map_err(|e| e.to_string())?;
    let digest = hash.finalize();
    match log.persist_noclobber(logs.join(format!("{digest}.log"))) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok((code, digest))
}
