use super::{now, read, write};
use crate::{
    Result,
    events::{Action, State},
    git::{self, Repo},
    legacy, model, plugins,
    secrets::Scanner,
    session,
};
use serde_json::json;
use std::collections::BTreeSet;

/// Rewrite only the value of the canonical Status field. Every other byte,
/// including trailing whitespace and line endings, belongs to the architect.
pub(super) fn statuses(
    raw: &str,
    plan: &legacy::Legacy,
    status: impl Fn(&str) -> &'static str,
) -> Result<String> {
    let mut result = String::new();
    let mut current = None;
    let mut tasks = false;
    let mut seen = BTreeSet::new();
    let mut fence = None;
    for line in raw.split_inclusive('\n') {
        let trimmed = line.trim_end();
        if !legacy::fenced(trimmed, &mut fence) {
            if let Some(section) = trimmed.strip_prefix("## ") {
                tasks = section.eq_ignore_ascii_case("Tasks");
                current = None;
            } else if tasks && let Some(title) = trimmed.strip_prefix("### ") {
                let key = title.split_once(':').ok_or("malformed task heading")?.0;
                if !plan.statuses.contains_key(key) {
                    return Err(format!("unknown task heading {key}"));
                }
                current = Some(key);
            } else if let Some(id) = current
                && let Some(value) = trimmed.strip_prefix("- **Status**: ")
            {
                if !seen.insert(id)
                    || value != plan.statuses[id]
                    || !matches!(value, "pending" | "done")
                {
                    return Err(format!("invalid or duplicate status for {id}"));
                }
                result.push_str("- **Status**: ");
                result.push_str(status(id));
                result.push_str(&line[trimmed.len()..]);
                continue;
            }
        }
        result.push_str(line);
    }
    if seen.len() != plan.tasks.len() {
        return Err("use the template's unique `- **Status**: pending` field for each task".into());
    }
    Ok(result)
}

pub(super) fn baseline(raw: &str) -> Result<&str> {
    let mut bases = raw.lines().filter_map(|s| s.strip_prefix("base: "));
    let base = bases
        .next()
        .ok_or("no recorded execution baseline")?
        .trim()
        .trim_matches('`');
    git::oid(base)?;
    if bases.next().is_some() {
        return Err("ambiguous execution baseline".into());
    }
    Ok(base)
}

fn abort_note(
    repo: &Repo,
    id: &str,
    phase: &str,
    reason: &str,
    by: &str,
    done: usize,
    total: usize,
) -> Result<String> {
    model::text(reason)?;
    model::id(by)?;
    let stamp = now()?;
    let dir = session::local_dir(repo, id, false)?;
    let note = format!(
        "# Aborted — {id}\n\naborted: {stamp}, reason: {reason}\n\nBy: {by}\nPhase: {phase}\nTasks: {done}/{total} complete, {} incomplete.\n\nBranches and worktrees preserved.\n",
        total - done
    );
    write(&dir, "aborted.md", None, &note)?;
    Ok(format!("\naborted: {stamp}, reason: {reason}\n"))
}

pub fn abort(repo: &Repo, c: &crate::Control, json: bool) -> Result<()> {
    let id = &c.session;
    let dir = session::local_dir(repo, id, false)?;
    // This writes `aborted.md` without an event.
    Scanner::open(&plugins::roots(repo)?)?.fields(&[("by", &c.by), ("reason", &c.reason)])?;
    let status = read(&dir, "status.md")?;
    let plan = read(&dir, "plan.md")?;
    let phase = if status.is_some() {
        "executing"
    } else if let Some(v) = read(&dir, "validation.md")? {
        if v.contains("**errors**") {
            "invalid"
        } else {
            "validated"
        }
    } else if plan.is_some() {
        "planned"
    } else if read(&dir, "research.md")?.is_some() {
        "researching"
    } else {
        "brainstorming"
    };
    let (done, total) = if let Some(raw) = plan {
        let old = legacy::parse(&raw)?;
        (
            old.statuses.values().filter(|s| *s == "done").count(),
            old.tasks.len(),
        )
    } else {
        (0, 0)
    };
    let line = abort_note(repo, id, phase, &c.reason, &c.by, done, total)?;
    if let Some(before) = status {
        write(&dir, "status.md", Some(&before), &format!("{before}{line}"))?;
    }
    session::emit(
        json,
        json!({"session":id,"phase":"aborted","previous_phase":phase,"done":done,"total":total,"preserved":true}),
        format!("{id} · aborted · {done}/{total} complete · work preserved"),
    );
    Ok(())
}

pub(super) const SEAL: &str = "\n<!-- forge-status:1 ";

fn seal(body: &str, state: &State) -> Result<String> {
    let tip = state.last.as_deref().ok_or("missing event tip")?;
    Ok(format!("{body}{SEAL}{tip} {} -->\n", super::hash(body)))
}

pub(super) fn verify_status(raw: &str, state: &State) -> Result<()> {
    let (body, _) = raw.rsplit_once(SEAL).ok_or("missing status seal")?;
    if raw != seal(body, state)? {
        return Err("status.md changed or does not match the event tip".into());
    }
    Ok(())
}

pub fn project(repo: &Repo, state: &State, action: &Action, previous_phase: &str) -> Result<()> {
    let Some(contract) = &state.workflow else {
        return Ok(());
    };
    if matches!(action, Action::Authorized { .. }) {
        return Ok(());
    }
    let id = &state.session;
    let dir = session::local_dir(repo, id, false)?;
    let before = read(&dir, "status.md")?;
    let mut status = before
        .as_deref()
        .and_then(|s| s.rsplit_once(SEAL))
        .map(|(body, _)| body.to_owned())
        .unwrap_or_default();
    let done = state
        .tasks
        .values()
        .filter(|p| p.integrated.is_some())
        .count();
    if let Action::Aborted { reason, by } = action {
        let line = abort_note(
            repo,
            id,
            previous_phase,
            reason,
            by,
            done,
            state.tasks.len(),
        )?;
        if before.is_none() {
            return Ok(());
        }
        status.push_str(&line);
    } else {
        if state.metrics.claims + state.metrics.delegations == 0 {
            return Ok(());
        }
        if before.is_none() {
            let mode = if contract.single_branch { "B" } else { "A" };
            status = format!(
                "# Status — {id}\n\nbase: {}\nstarted: {}, mode: {mode}\n",
                contract.base,
                now()?
            );
        }
        let value = json!(action);
        let label = value["type"].as_str().ok_or("missing action")?;
        let name = value["task"].as_str().unwrap_or_default();
        let batch = state.plan.batch(name).map_or("", |(_, b)| b.id.as_str());
        status.push_str(&format!("\n## {batch} {name} · {label}\n\n{value}\n"));
        if matches!(action, Action::Completed { .. } | Action::Accepted { .. }) {
            let plan = read(&dir, "plan.md")?.ok_or("missing plan")?;
            let old = legacy::parse(&plan)?;
            let updated = statuses(&plan, &old, |key| {
                if state.tasks[key].integrated.is_some() {
                    "done"
                } else {
                    "pending"
                }
            })?;
            let progress = state.progress(name)?;
            let task = state.plan.task(name)?;
            status.push_str(&format!(
                "\nReviewed: {} · reviewer: {} · checks: {} · criteria: {} · missing: {}\n",
                progress.revision.as_deref().unwrap_or_default(),
                progress.reviewer.as_deref().unwrap_or("child reviews"),
                json!(progress.checks),
                json!(task.criteria),
                json!(progress.missing(task))
            ));
            if done == state.tasks.len() {
                let head = repo.rev("HEAD")?;
                let stats = super::audit::stats(repo, id, &contract.base, &head)?;
                let count =
                    repo.run(&["rev-list", "--count", &format!("{}..{head}", contract.base)])?;
                status.push_str(&format!("\n## Completion\n\n{done} tasks completed · {} files touched · {} commits through `{head}`.\n\nPR or explicit bypass pending.\n",stats.files.len(),count.trim()));
            }
            write(&dir, "plan.md", Some(&plan), &updated)?;
        }
    }
    write(&dir, "status.md", before.as_deref(), &seal(&status, state)?)
}
