use crate::{
    Result,
    git::{Blobs, PLAN_LIMIT, Repo},
    legacy, model, session,
};
use serde_json::json;
use std::{collections::BTreeSet, path::Path};

#[derive(Default)]
pub(super) struct Stats {
    pub files: BTreeSet<String>,
    added: usize,
    removed: usize,
}

pub fn metadata(prefix: &str, path: &str) -> bool {
    path.strip_prefix(prefix)
        .and_then(|s| s.strip_prefix('/'))
        .is_some_and(|tail| tail.starts_with("events/") || super::RECORDS.contains(&tail))
}

pub fn pinned_attachment(
    blobs: &mut Blobs,
    state: &crate::events::State,
    rev: &str,
    path: &str,
) -> Result<bool> {
    let Some(digest) = state
        .workflow
        .as_ref()
        .and_then(|w| w.attachments.get(path))
    else {
        return Ok(false);
    };
    Ok(blobs
        .read(rev, path, PLAN_LIMIT)?
        .is_some_and(|raw| super::hash(&raw) == *digest))
}

/// Between integrations the dispatcher may only acquire its own workflow
/// records and edits for the active direct task. A later claim must never
/// silently adopt unrelated committed work as its base.
pub fn dispatcher_delta(
    repo: &Repo,
    state: &crate::events::State,
    head: &str,
    base: &str,
) -> Result<()> {
    let from = state.integration_tip.as_deref().unwrap_or(base);
    repo.ancestor(from, head)?;
    let dir = session::prefix(&state.session);
    let direct = state.plan.tasks.iter().find(|t| {
        let p = &state.tasks[&t.id];
        state.direct(&t.id) && p.owner.is_some() && p.child.is_none() && p.integrated.is_none()
    });
    let delta = repo.run(&[
        "diff",
        "--name-only",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "-z",
        from,
        head,
        "--",
    ])?;
    let mut extra = BTreeSet::new();
    if state.integration_tip.is_none()
        && let Some(w) = &state.workflow
        && !w.attachments.is_empty()
    {
        let mut blobs = Blobs::open(&repo.root)?;
        for path in w.attachments.keys() {
            if direct.is_some_and(|t| t.owns.contains(path)) {
                continue;
            }
            if !pinned_attachment(&mut blobs, state, head, path)? {
                return Err(format!("stale or changed attachment: {path}"));
            }
            extra.insert(path.as_str());
        }
    }
    for path in delta.split_terminator('\0') {
        if !metadata(&dir, path)
            && !extra.contains(path)
            && !direct.is_some_and(|t| t.owns.iter().any(|p| p == path))
        {
            return Err(format!(
                "unreviewed dispatcher change: {path:?}; reconcile before continuing"
            ));
        }
    }
    Ok(())
}

fn prefixes(repo: &Repo, id: &str, head: &str) -> Result<BTreeSet<String>> {
    let mut result = BTreeSet::new();
    let mut blobs = Blobs::open(&repo.root)?;
    let mut pending = vec![(id.to_owned(), head.to_owned())];
    while let Some((name, revision)) = pending.pop() {
        if !result.insert(session::prefix(&name)) {
            return Err("duplicate child in session audit".into());
        }
        if let Some(state) = super::committed(repo, &mut blobs, &name, &revision)? {
            if let Some(w) = &state.workflow {
                for path in w.attachments.keys() {
                    if pinned_attachment(&mut blobs, &state, head, path)? {
                        result.insert(path.clone());
                    }
                }
            }
            for p in state.tasks.values() {
                if let (Some(child), Some(rev), Some(_)) = (&p.child, &p.revision, &p.accepted) {
                    pending.push((child.clone(), rev.clone()));
                }
            }
        }
    }
    Ok(result)
}

pub(super) fn stats(repo: &Repo, id: &str, base: &str, head: &str) -> Result<Stats> {
    repo.ancestor(base, head)?;
    let raw = repo.run(&[
        "diff",
        "--numstat",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "-z",
        &format!("{base}...{head}"),
        "--",
    ])?;
    let prefixes = prefixes(repo, id, head)?;
    let mut stats = Stats::default();
    for line in raw.split_terminator('\0') {
        let mut cols = line.splitn(3, '\t');
        let added = cols.next().ok_or("missing insertion count")?;
        let removed = cols.next().ok_or("missing deletion count")?;
        let path = cols.next().ok_or("missing diff path")?;
        if prefixes.contains(path) || prefixes.iter().any(|prefix| metadata(prefix, path)) {
            continue;
        }
        stats.files.insert(path.into());
        stats.added += added.parse::<usize>().unwrap_or_default();
        stats.removed += removed.parse::<usize>().unwrap_or_default();
    }
    Ok(stats)
}

pub fn diff(path: &Path, id: &str, json: bool) -> Result<()> {
    model::id(id)?;
    let repo = Repo::open(path)?;
    let head = repo.rev(&format!("refs/heads/forge/{id}/session"))?;
    let mut blobs = Blobs::open(&repo.root)?;
    let dir = session::prefix(id);
    let status = blobs
        .read(&head, &format!("{dir}/status.md"), PLAN_LIMIT)?
        .unwrap_or_default();
    let base = super::records::baseline(&status)?;
    let raw = blobs
        .read(&head, &format!("{dir}/plan.md"), PLAN_LIMIT)?
        .ok_or("missing plan.md")?;
    let plan = legacy::parse(&raw)?;
    let stats = stats(&repo, id, base, &head)?;
    let mut claimed = BTreeSet::new();
    let mut tasks = vec![];
    let mut text = String::new();
    for task in plan.tasks.iter().filter(|t| plan.statuses[&t.id] == "done") {
        let (actual, missed): (Vec<_>, Vec<_>) =
            task.owns.iter().partition(|p| stats.files.contains(*p));
        claimed.extend(task.owns.iter().cloned());
        text.push_str(&format!(
            "\n{}: touched {actual:?}, missed {missed:?}",
            task.id
        ));
        tasks.push(json!({"task":task.id,"claimed":task.owns,"touched":actual,"missed":missed}));
    }
    let leaks: Vec<_> = stats.files.difference(&claimed).collect();
    let missed: Vec<_> = claimed.difference(&stats.files).collect();
    let summary = format!(
        "{} files · +{} -{} · {} tasks{text}\nScope leaks: {leaks:?}\nMissed promises: {missed:?}",
        stats.files.len(),
        stats.added,
        stats.removed,
        tasks.len()
    );
    session::emit(
        json,
        json!({"session":id,"base":base,"revision":head,"files":stats.files,"insertions":stats.added,"deletions":stats.removed,"tasks":tasks,"scope_leaks":leaks,"missed_promises":missed}),
        summary,
    );
    Ok(())
}
