//! Read executable examples from one pinned Git blob. Selection and execution
//! are explicit: a Markdown document can also contain fixtures or helper code.
use super::{Repo, Request, Result, emit, git, hooks, json, model, session};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path};

#[derive(clap::Args)]
pub struct Checks {
    session: String,
    /// Bind to the current checks verification request in the task's checkout.
    #[arg(long)]
    task: Option<String>,
    /// One-based fence numbers in document order, e.g. --block 1,3.
    #[arg(long, value_delimiter = ',')]
    block: Vec<usize>,
    /// Run the selected blocks in the clean checkout.
    #[arg(long, requires = "digest")]
    apply: bool,
    /// Exact preview digest, including the Git revision and selected blocks.
    #[arg(long, requires = "apply")]
    digest: Option<String>,
}

#[derive(Serialize)]
struct Block<'a> {
    number: usize,
    line: usize,
    language: &'a str,
    heading: &'a str,
    sha256: String,
    executable: bool,
    selected: bool,
    #[serde(skip)]
    body: &'a str,
}

fn runtime(language: &str) -> Option<&'static [&'static str]> {
    match language {
        "bash" => Some(&["bash", "-eo", "pipefail"]),
        "sh" => Some(&["sh", "-e"]),
        "python" | "python3" | "py" => Some(&["python3", "-B"]),
        "javascript" | "js" | "node" => Some(&["node"]),
        "ruby" => Some(&["ruby"]),
        "pwsh" | "powershell" => Some(&["pwsh", "-NoProfile", "-NonInteractive", "-File"]),
        _ => None,
    }
}

fn blocks<'a>(raw: &'a str, selection: &[usize]) -> Result<Vec<Block<'a>>> {
    let mut result = Vec::new();
    let mut heading = "";
    let mut lines = raw.split_inclusive('\n').enumerate();
    let mut offset = 0;
    while let Some((index, line)) = lines.next() {
        offset += line.len();
        let trimmed = line.trim_start_matches(' ');
        if line.len() - trimmed.len() > 3 {
            continue;
        }
        if trimmed.starts_with('#')
            && let Some(title) = trimmed.trim_start_matches('#').strip_prefix(' ')
        {
            heading = title.trim_end();
        }
        let Some(marker @ ('`' | '~')) = trimmed.chars().next() else {
            continue;
        };
        let info = trimmed.trim_start_matches(marker);
        let width = trimmed.len() - info.len();
        if width < 3 || (marker == '`' && info.contains('`')) {
            continue;
        }
        let language = info.trim();
        let start = offset;
        let body = loop {
            let (_, next) = lines
                .next()
                .ok_or_else(|| format!("unclosed fence at line {}", index + 1))?;
            let end = offset;
            offset += next.len();
            let close = next.trim_start_matches(' ');
            let fence = close.trim_end();
            if next.len() - close.len() <= 3
                && fence.len() >= width
                && fence.trim_matches(marker).is_empty()
            {
                break &raw[start..end];
            }
        };
        let number = result.len() + 1;
        let runnable = runtime(language).is_some();
        let selected = if selection.is_empty() {
            runnable
        } else {
            selection.contains(&number)
        };
        if selected && (!runnable || body.trim().is_empty()) {
            return Err(format!("block {number} is empty or not executable"));
        }
        if number > 1024 {
            return Err("too many Markdown blocks".into());
        }
        result.push(Block {
            number,
            line: index + 1,
            language,
            heading,
            sha256: format!("{:x}", Sha256::digest(body.as_bytes())),
            executable: runnable,
            selected,
            body,
        });
    }
    if selection.iter().any(|&i| i == 0 || i > result.len())
        || selection.windows(2).any(|p| p[0] >= p[1])
    {
        return Err("choose existing block numbers in strictly increasing order".into());
    }
    Ok(result)
}

impl Checks {
    /// Number of fences a default run would execute; validation budgets it.
    pub(crate) fn executable(raw: &str) -> Result<usize> {
        Ok(blocks(raw, &[])?.iter().filter(|b| b.executable).count())
    }
}

fn verification(repo: &Repo, session: &str, task: &str) -> Result<Request> {
    model::id(task)?;
    let pass = super::pending(repo, session)?;
    pass.requests
        .into_iter()
        .find(|r| {
            r.request == "verify"
                && r.task.as_deref() == Some(task)
                && r.context["check"] == "checks"
        })
        .ok_or_else(|| {
            format!(
                "no pending checks request for {session}/{task}: {:?}",
                pass.blockers
            )
        })
}

pub fn checks(dir: &Path, opts: Checks, json: bool) -> Result<bool> {
    let id = &opts.session;
    model::id(id)?;
    let repo = Repo::open(dir)?;
    let _run = opts.apply.then(|| session::run_lock(&repo)).transpose()?;
    let request = opts
        .task
        .as_deref()
        .map(|t| verification(&repo, id, t))
        .transpose()?;
    let (checkout, revision) = if let Some(req) = &request {
        let path = req.context["worktree"]
            .as_str()
            .ok_or("missing verification checkout")?;
        (Repo::open(Path::new(path))?, req.revision.clone())
    } else {
        let head = repo.rev("HEAD")?;
        let revision = if git::branch_session(&repo.branch).is_some_and(|(s, _)| s == id) {
            head
        } else {
            Repo::refs(&repo.root)?.remove(id).unwrap_or(head)
        };
        (repo, revision)
    };
    let file = format!("{}/checks.md", session::prefix(id));
    let raw = git::Blobs::open(&checkout.root)?
        .read(&revision, &file, git::PLAN_LIMIT)?
        .ok_or_else(|| format!("missing committed {file} at {revision}"))?;
    let blocks = blocks(&raw, &opts.block)?;
    let selected: Vec<_> = blocks.iter().filter(|b| b.selected).collect();
    let numbers: Vec<_> = selected.iter().map(|b| b.number).collect();
    let sha = format!("{:x}", Sha256::digest(raw.as_bytes()));
    let request_id = request.as_ref().map(|r| &r.request_id);
    let digest = crate::workflow::hash(
        &json!(["forge-checks-v1", id, revision, request_id, sha, numbers]).to_string(),
    );
    let mut result = json!({"session":id,"task":opts.task,"revision":revision,"request_id":request_id,
        "file":file,"sha256":sha,"digest":digest,"blocks":blocks,"worktree":checkout.root,"applied":opts.apply});
    let mut text = format!("{file} · {revision}\nDigest: {digest}\n");
    for b in &blocks {
        text.push_str(&format!(
            "{} · line {} · {} · {} · {} · {}\n",
            b.number,
            b.line,
            b.language,
            b.heading,
            b.sha256,
            if b.selected { "selected" } else { "skipped" }
        ));
    }
    if !opts.apply {
        emit(json, result, text);
        return Ok(true);
    }
    if opts.digest.as_ref() != Some(&digest) {
        return Err("checks digest changed; refresh preview".into());
    }
    if selected.is_empty() {
        return Err("no executable blocks selected".into());
    }
    let tip = checkout.rev("HEAD")?;
    if request.is_none() && tip != revision {
        return Err("run in the checkout at the previewed revision".into());
    }
    let unchanged = || -> Result<()> {
        let live = Repo::open(&checkout.root)?;
        live.clean()?;
        if live.branch != checkout.branch || live.rev("HEAD")? != tip {
            return Err("checkout moved during checks; result discarded".into());
        }
        if let Some(task) = &opts.task
            && Some(&verification(&live, id, task)?.request_id) != request_id
        {
            return Err("verification request changed; result discarded".into());
        }
        Ok(())
    };
    unchanged()?;
    let mut runs = Vec::new();
    // The manifest and its receipt say nothing about findings.
    let mut shown = Vec::new();
    let mut passed = true;
    for group in selected.chunk_by(|a, b| a.number + 1 == b.number && a.language == b.language) {
        let language = group[0].language;
        let suffix = match language {
            "pwsh" | "powershell" => ".ps1",
            "js" | "node" | "javascript" => ".js",
            "python" | "python3" | "py" => ".py",
            _ => ".script",
        };
        let mut script = tempfile::Builder::new()
            .suffix(suffix)
            .tempfile()
            .map_err(|e| e.to_string())?;
        for b in group {
            script
                .write_all(b.body.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        let path = script.into_temp_path();
        let argv = runtime(language)
            .ok_or("missing runtime")?
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        let mut cmd = hooks::command(&argv, &checkout.root)?;
        cmd.arg(&path)
            .env("REV", &revision)
            .env("FORGE_REVISION", &revision)
            .env("FORGE_SESSION", id)
            .env("FORGE_TASK", opts.task.as_deref().unwrap_or_default())
            .env("FORGE_CHECK", "checks");
        let logged = hooks::logged(&checkout, &mut cmd, language)?;
        let (exit, log) = (logged.code, logged.digest);
        unchanged()?;
        let ids = group.iter().map(|b| b.number).collect::<Vec<_>>();
        text.push_str(&format!("{ids:?} · exit {exit} · log {log}\n"));
        let run = json!({"blocks":ids,"language":language,"exit":exit,"log":log.to_string()});
        let mut row = run.clone();
        logged.attach(&mut row);
        text.push_str(&hooks::Logged::text(&row));
        runs.push(run);
        shown.push(row);
        if exit != 0 {
            passed = false;
            break;
        }
    }
    let outcome = if passed { "pass" } else { "fail" };
    // Keep the mapping from a compact receipt back to its exact block
    // selection, exit codes and content-addressed logs after execution.
    let manifest =
        json!({"session":id,"task":opts.task,"revision":revision,"request_id":request_id,
        "sha256":sha,"digest":digest,"selected":numbers,"outcome":outcome,"runs":runs})
        .to_string();
    let key = crate::workflow::hash(&manifest);
    let logs = checkout.common()?.join("forge-checks");
    let name = format!("{key}.json");
    if let Err(e) = session::write_new(&logs, &name, manifest.as_bytes())
        && session::read(&logs.join(&name), git::PLAN_LIMIT)? != manifest
    {
        return Err(e);
    }
    let receipt = format!("checks:{digest}:runs:{key}");
    result["outcome"] = json!(outcome);
    result["runs"] = json!(shown);
    result["receipt"] = json!(receipt);
    if let Some(request_id) = request_id {
        result["reply"] = json!({"request_id":request_id,"result":"verified","outcome":outcome,"receipt":receipt});
    }
    emit(json, result, format!("{text}{outcome} · {receipt}"));
    Ok(passed)
}
