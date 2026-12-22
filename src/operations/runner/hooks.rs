//! Only the explicit operator configuration supplies executable names and argv.
//! Plans select declared checks by name; they cannot supply command strings.
use super::{Answer, Outcome, Repo, Request, Result, Value, git, json, model, plugins, session};
use crate::secrets::{self, Report, Scanner};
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

    pub fn check(&self, repo: &Repo, packet: &Request) -> Result<(Answer, Logged)> {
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
        let log = logged(repo, &mut cmd, name)?;
        let spec = blake3::hash(json!(argv).to_string().as_bytes());
        let (code, digest) = (log.code, log.digest);
        let answer = Answer::Verified {
            outcome: if code == 0 {
                Outcome::Pass
            } else {
                Outcome::Fail
            },
            receipt: format!("local:exit={code}:argv={spec}:log={digest}"),
        };
        Ok((answer, log))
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

/// How many findings of one log a result lists.
const LOG_FINDINGS: usize = 20;

/// A finished command and its log.
pub(super) struct Logged {
    pub code: i32,
    pub digest: blake3::Hash,
    report: Report,
}

impl Logged {
    /// Add what the secret scan says about the log to a result. The log is
    /// local and stays as it is, and so do the outcome and the receipt.
    pub fn attach(&self, row: &mut Value) {
        let (findings, _) = self.report.split(None);
        if !findings.is_empty() {
            row["log_findings"] = json!(findings[..findings.len().min(LOG_FINDINGS)]);
        }
        if findings.len() > LOG_FINDINGS {
            row["log_findings_omitted"] = json!(findings.len() - LOG_FINDINGS);
        }
        if let Some(skipped) = self.report.unscanned.first() {
            row["log_unscanned"] = json!(skipped.reason);
        }
    }

    /// The same as lines of text, with the name of a configured check.
    pub fn text(row: &Value) -> String {
        let check = row["check"].as_str();
        let check = check.map_or(String::new(), |name| format!("check {name}: "));
        let mut text = String::new();
        for found in row["log_findings"].as_array().into_iter().flatten() {
            let field = |name: &str| found[name].as_str().unwrap_or_default().to_owned();
            text += &format!("{check}{}\t{}", field("place"), field("rule"));
            if let Some(matches) = found["matches"].as_u64() {
                text += &format!("\t{matches} matches");
            }
            text += "\n";
        }
        if let Some(omitted) = row["log_findings_omitted"].as_u64() {
            text += &format!("{check}{omitted} more findings in the log\n");
        }
        if let Some(reason) = row["log_unscanned"].as_str() {
            text += &format!("{check}log not scanned: {reason}\n");
        }
        text
    }
}

/// Run a command with its output in a log, and scan the log.
pub(super) fn logged(repo: &Repo, cmd: &mut Command, name: &str) -> Result<Logged> {
    // A broken deny list fails before the command runs, not after.
    let scanner = Scanner::open(&plugins::roots(repo)?)?;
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
    let file = format!("{digest}.log");
    match log.persist_noclobber(logs.join(&file)) {
        Ok(_) => {}
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.to_string()),
    }
    let report = secrets::check_text(&scanner, &logs.join(&file), &file)?;
    Ok(Logged {
        code,
        digest,
        report,
    })
}
