//! Forecast collisions between open sessions from their declared scope, and
//! probe session branches that have not reached the integration target.
//! Reads committed dispatcher refs only: no lock, no writes, no network.

use super::{Inventory, Summary, View, snapshot};
use crate::events::{Action, Event};
use crate::git::{Blobs, EVENT_LIMIT, PLAN_LIMIT, Repo};
use crate::integration::{self, CLOSED_TASKS, Probe, Report, State};
use crate::{Result, graph, legacy, model, session};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const CLOSED_PHASES: [&str; 3] = ["archived", "aborted", "complete"];
const CLOSED_WORKFLOW: [&str; 3] = ["merged", "aborted", "archived"];
/// Finished, not yet integrated work.
const WAITING: [&str; 2] = ["submitted", "approved"];

#[derive(Clone, Serialize)]
struct Side {
    session: String,
    task: String,
    title: String,
    status: String,
    /// The task holds its paths: a claim on the other side would be refused.
    reserved: bool,
    /// False when a projected plan.md annotated the task's Files field.
    exact: bool,
}

#[derive(Serialize)]
struct PathPair {
    left: String,
    right: String,
}

#[derive(Serialize)]
struct Pair {
    left: Side,
    right: Side,
    paths: Vec<PathPair>,
}

impl Pair {
    fn swap(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
        for path in &mut self.paths {
            std::mem::swap(&mut path.left, &mut path.right);
        }
    }

    fn involves(&self, side: &Side) -> bool {
        [&self.left, &self.right]
            .iter()
            .any(|s| s.session == side.session && s.task == side.task)
    }
}

#[derive(Serialize)]
struct Waiting {
    session: String,
    task: String,
    title: String,
    status: String,
    revision: String,
    since: Option<String>,
    age_seconds: Option<i64>,
    overlaps: usize,
    #[serde(skip)]
    submitted_at: Option<i64>,
}

/// An open task with its declared scope.
struct Open {
    side: Side,
    owns: Vec<String>,
    revision: Option<String>,
}

pub fn overlaps(
    dir: &Path,
    selected: Option<String>,
    task: Option<String>,
    into: Option<String>,
    json: bool,
) -> Result<()> {
    let Inventory {
        repo,
        refs,
        mut blobs,
    } = Inventory::open(dir)?;
    if let Some(id) = &selected {
        model::id(id)?;
        if !refs.contains_key(id) {
            return Err(format!("unknown session {id}"));
        }
    }
    let now = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .map_err(|e| e.to_string())?;
    let mut incompatible = BTreeMap::new();
    let mut unscoped = vec![];
    let mut parents = BTreeMap::new();
    let mut followers = BTreeMap::new();
    let mut selected_tasks = BTreeSet::new();
    let mut open = vec![];
    let mut compared = 0;
    let mut summaries: Vec<Summary> = vec![];
    for (id, rev) in &refs {
        let mut view = match snapshot(&repo, &mut blobs, id, rev) {
            Ok(view) => view,
            Err(error) => {
                incompatible.insert(id.clone(), error);
                continue;
            }
        };
        summaries.push(view.summary.clone());
        if let Some(link) = &view.parent {
            parents.insert(id.clone(), (link.session.clone(), link.task.clone()));
        }
        for (task, waiting) in std::mem::take(&mut view.followers) {
            followers.insert((id.clone(), task), waiting);
        }
        if selected.as_ref() == Some(id) {
            selected_tasks.extend(view.tasks.iter().map(|row| row.task.id.clone()));
        }
        let summary = &view.summary;
        // Closed first: an abandoned session without a plan is not open work.
        if CLOSED_PHASES.contains(&summary.phase.as_str())
            || summary
                .workflow_phase
                .as_deref()
                .is_some_and(|phase| CLOSED_WORKFLOW.contains(&phase))
        {
            continue;
        }
        if summary.phase == "no_plan" {
            unscoped.push(id.clone());
            continue;
        }
        let annotated = if summary.phase == "legacy" {
            match annotated(&mut blobs, id, rev) {
                Ok(tasks) => tasks,
                Err(error) => {
                    incompatible.insert(id.clone(), error);
                    continue;
                }
            }
        } else {
            BTreeSet::new()
        };
        compared += 1;
        collect(view, &annotated, &mut open);
    }
    if let Some(id) = &selected {
        if let Some(error) = incompatible.get(id) {
            return Err(format!("{id}: {error}"));
        }
        if let Some(name) = &task
            && !selected_tasks.contains(name)
        {
            return Err(format!("unknown task {name}"));
        }
    }
    let involves = |side: &Side| {
        selected.as_deref().is_none_or(|id| side.session == id)
            && task.as_deref().is_none_or(|name| side.task == name)
    };

    let mut pairs = find_pairs(&mut open, &parents, &followers);
    pairs.retain(|pair| involves(&pair.left) || involves(&pair.right));
    for pair in &mut pairs {
        if !involves(&pair.left) {
            pair.swap();
        }
    }
    pairs.sort_by(|a, b| {
        let key = |p: &Pair| {
            (
                p.left.session.clone(),
                p.left.task.clone(),
                p.right.session.clone(),
                p.right.task.clone(),
            )
        };
        key(a).cmp(&key(b))
    });

    let mut waiting = vec![];
    let mut by_session: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for item in &open {
        let Some(revision) = &item.revision else {
            continue;
        };
        if !WAITING.contains(&item.side.status.as_str()) || !involves(&item.side) {
            continue;
        }
        by_session
            .entry(&item.side.session)
            .or_default()
            .insert(&item.side.task, revision);
        waiting.push(Waiting {
            session: item.side.session.clone(),
            task: item.side.task.clone(),
            title: item.side.title.clone(),
            status: item.side.status.clone(),
            revision: revision.clone(),
            since: None,
            age_seconds: None,
            overlaps: pairs.iter().filter(|p| p.involves(&item.side)).count(),
            submitted_at: None,
        });
    }
    let mut times = BTreeMap::new();
    for (id, wanted) in &by_session {
        // An undatable session keeps its waiting entries with an unknown age.
        let Ok(found) = submissions(&repo, &mut blobs, id, &refs[*id], wanted) else {
            continue;
        };
        for (name, at) in found {
            times.insert((id.to_string(), name), at);
        }
    }
    for item in &mut waiting {
        let Some(&at) = times.get(&(item.session.clone(), item.task.clone())) else {
            continue;
        };
        if let Ok(since) = rfc3339(at) {
            item.submitted_at = Some(at);
            item.since = Some(since);
            item.age_seconds = Some((now.unix_timestamp() - at).max(0));
        }
    }
    waiting.sort_by(|a, b| {
        (
            a.submitted_at.is_none(),
            a.submitted_at,
            &a.session,
            &a.task,
        )
            .cmp(&(
                b.submitted_at.is_none(),
                b.submitted_at,
                &b.session,
                &b.task,
            ))
    });

    let integration = match Probe::open(&repo, into.as_deref())? {
        Some(mut probe) => {
            let all: Vec<&Summary> = summaries.iter().collect();
            Some(integration::report(&mut probe, &all, selected.as_deref()))
        }
        None => None,
    };
    let remote_only = repo.remote_sessions(&refs)?.len();

    let mut text = render(
        compared,
        open.len(),
        &pairs,
        &waiting,
        &unscoped,
        &incompatible,
    );
    text.push_str(&render_integration(integration.as_ref(), remote_only));
    let as_of = now.format(&Rfc3339).map_err(|e| e.to_string())?;
    session::emit(
        json,
        json!({"scope":"local_committed_refs","as_of":as_of,"session":selected,"task":task,
        "sessions":compared,"open_tasks":open.len(),"overlaps":pairs,"waiting":waiting,
        "unscoped":unscoped,"incompatible":incompatible,"integration":integration,
        "remote_only":remote_only}),
        text,
    );
    Ok(())
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// At most three paths, then how many more.
fn paths(files: &[String]) -> String {
    let mut shown = files
        .iter()
        .take(3)
        .map(|path| integration::printable(path))
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > 3 {
        shown.push_str(&format!(" (+{} more)", files.len() - 3));
    }
    shown
}

/// `on a and b` for a branch that builds on other unintegrated sessions.
fn on(branch: &integration::Branch, lead: &str) -> String {
    if branch.on.is_empty() {
        String::new()
    } else {
        format!("{lead}on {}", branch.on.join(" and "))
    }
}

fn render_integration(report: Option<&Report>, remote_only: usize) -> String {
    let mut text = String::new();
    match report {
        None => text.push_str("\nNo integration target found; pass --into REF"),
        Some(report) => {
            let conflicts = report
                .branches
                .iter()
                .filter(|b| matches!(b.state, State::Conflict { .. }))
                .count();
            let colliding = report.pairs.iter().filter(|p| p.error.is_none()).count();
            text.push_str(&format!(
                "\nNot in {} @ {}: {} · {} with it · {} · {} integrated",
                report.into,
                report.revision.get(..8).unwrap_or(&report.revision),
                plural(report.branches.len(), "branch", "branches"),
                plural(conflicts, "conflicts", "conflict"),
                plural(colliding, "colliding pair", "colliding pairs"),
                report.integrated
            ));
            for branch in &report.branches {
                if let State::Conflict { files } = &branch.state {
                    let finished = if branch.finished { ", finished" } else { "" };
                    text.push_str(&format!(
                        "\nconflict {} ({}{finished}{}) · {}: {}",
                        branch.session,
                        branch.phase,
                        on(branch, ", "),
                        plural(files.len(), "file", "files"),
                        paths(files)
                    ));
                }
            }
            for (label, finished) in [("ready to integrate", true), ("in progress", false)] {
                let names: Vec<String> = report
                    .branches
                    .iter()
                    .filter(|b| b.state == State::Clean && b.finished == finished)
                    .map(|b| match on(b, "") {
                        base if base.is_empty() => b.session.clone(),
                        base => format!("{} ({base})", b.session),
                    })
                    .collect();
                if !names.is_empty() {
                    text.push_str(&format!("\n{label}: {}", names.join(", ")));
                }
            }
            for pair in &report.pairs {
                let found = match &pair.error {
                    Some(error) => format!("cannot compare: {}", integration::printable(error)),
                    None => format!(
                        "{}: {}",
                        plural(pair.files.len(), "file", "files"),
                        paths(&pair.files)
                    ),
                };
                text.push_str(&format!("\n{} then {} · {found}", pair.first, pair.second));
            }
            if !report.unpaired.is_empty() {
                text.push_str(&format!(
                    "\npairs compare only finished branches that merge cleanly; not compared: {}",
                    report.unpaired.join(", ")
                ));
            }
            let unrelated: Vec<&str> = report
                .branches
                .iter()
                .filter(|b| b.state == State::Unrelated)
                .map(|b| b.session.as_str())
                .collect();
            if !unrelated.is_empty() {
                text.push_str(&format!(
                    "\nno shared history with {}: {}",
                    report.into,
                    unrelated.join(", ")
                ));
            }
            for branch in &report.branches {
                if let State::Error { error } = &branch.state {
                    text.push_str(&format!(
                        "\ncannot compare {} with {}: {}",
                        branch.session,
                        report.into,
                        integration::printable(error)
                    ));
                }
            }
        }
    }
    if remote_only > 0 {
        text.push_str(&format!(
            "\n{} only on a remote, not read; create local branches to include them",
            plural(remote_only, "session branch", "session branches")
        ));
    }
    text
}

fn collect(view: View, annotated: &BTreeSet<String>, open: &mut Vec<Open>) {
    let id = view.summary.session;
    for row in view.tasks {
        if CLOSED_TASKS.contains(&row.status.as_str()) {
            continue;
        }
        let progress = row.progress.as_ref();
        open.push(Open {
            side: Side {
                session: id.clone(),
                // Closed sessions were skipped, so an owner still holds the paths.
                reserved: progress.is_some_and(|p| p.owner.is_some() && p.integrated.is_none()),
                exact: !annotated.contains(&row.task.id),
                task: row.task.id,
                title: row.task.title,
                status: row.status,
            },
            owns: row.task.owns,
            revision: progress.and_then(|p| p.revision.clone()),
        });
    }
}

/// Tasks whose Files field the legacy parser could not read exactly.
fn annotated(blobs: &mut Blobs, id: &str, rev: &str) -> Result<BTreeSet<String>> {
    let path = format!("{}/plan.md", session::prefix(id));
    Ok(match blobs.read(rev, &path, PLAN_LIMIT)? {
        Some(raw) => legacy::parse(&raw)?.annotated,
        None => BTreeSet::new(),
    })
}

/// The (session, task) links a session's scope was delegated through.
fn lineage(parents: &BTreeMap<String, (String, String)>, id: &str) -> BTreeSet<(String, String)> {
    let mut links = BTreeSet::new();
    let mut current = id;
    for _ in 0..graph::MAX_DEPTH {
        let Some(link) = parents.get(current) else {
            break;
        };
        if !links.insert(link.clone()) {
            break;
        }
        current = &link.0;
    }
    links
}

/// Every cross-session pair with at least one overlapping owned path, with
/// the lower session on the left. Same-session and lineage pairs are governed
/// by plan validation and inherited scope, as in `Graph::check_scope`. An
/// unclaimed task that waits for a delegated one starts only after the child
/// session is integrated, so the two cannot collide either.
fn find_pairs(
    open: &mut [Open],
    parents: &BTreeMap<String, (String, String)>,
    followers: &BTreeMap<(String, String), BTreeSet<String>>,
) -> Vec<Pair> {
    open.sort_by(|a, b| (&a.side.session, &a.side.task).cmp(&(&b.side.session, &b.side.task)));
    let lineages: BTreeMap<&str, BTreeSet<(String, String)>> = open
        .iter()
        .map(|o| (o.side.session.as_str(), lineage(parents, &o.side.session)))
        .collect();
    let related = |child: &Open, other: &Open| {
        let (session, task) = (&other.side.session, &other.side.task);
        lineages[child.side.session.as_str()].iter().any(|link| {
            let waits = || followers.get(link).is_some_and(|f| f.contains(task));
            link.0 == *session && (link.1 == *task || (!other.side.reserved && waits()))
        })
    };
    let mut pairs = vec![];
    for (index, a) in open.iter().enumerate() {
        for b in &open[index + 1..] {
            if a.side.session == b.side.session || related(a, b) || related(b, a) {
                continue;
            }
            let paths: Vec<_> = a
                .owns
                .iter()
                .flat_map(|p| {
                    b.owns
                        .iter()
                        .filter(|q| model::overlap(p, q))
                        .map(|q| PathPair {
                            left: p.clone(),
                            right: q.clone(),
                        })
                })
                .collect();
            if !paths.is_empty() {
                pairs.push(Pair {
                    left: a.side.clone(),
                    right: b.side.clone(),
                    paths,
                });
            }
        }
    }
    pairs
}

/// Committer time of the dispatcher commit that added the most recent
/// `Submitted` event for each wanted (task, revision). Topological order
/// shows a commit before its parents whatever the committer clocks say.
fn submissions(
    repo: &Repo,
    blobs: &mut Blobs,
    id: &str,
    rev: &str,
    wanted: &BTreeMap<&str, &str>,
) -> Result<BTreeMap<String, i64>> {
    let dir = format!("{}/events/", session::prefix(id));
    // Keep stdout to the format below: no signatures or colours from config.
    let log = repo.run(&[
        "log",
        "--topo-order",
        "--no-show-signature",
        "--no-color",
        "--no-renames",
        "--diff-filter=A",
        "--format=%x00%ct",
        "--name-only",
        rev,
        "--",
        &dir,
    ])?;
    let mut found = BTreeMap::new();
    for chunk in log.split('\0').filter(|c| !c.trim().is_empty()) {
        let mut lines = chunk.lines();
        let at = lines
            .next()
            .and_then(|line| line.trim().parse::<i64>().ok())
            .ok_or("unexpected git log output")?;
        for path in lines.filter(|line| !line.is_empty()) {
            // Removed or unreadable files (for example quoted names) are not
            // current events; only readable files at the tip count.
            let Ok(Some(raw)) = blobs.read(rev, path, EVENT_LIMIT) else {
                continue;
            };
            let Ok(event) = serde_json::from_str::<Event>(&raw) else {
                continue;
            };
            if let Action::Submitted { task, revision, .. } = &event.action
                && wanted.get(task.as_str()) == Some(&revision.as_str())
            {
                found.entry(task.clone()).or_insert(at);
            }
        }
        if found.len() == wanted.len() {
            break;
        }
    }
    Ok(found)
}

fn rfc3339(seconds: i64) -> Result<String> {
    OffsetDateTime::from_unix_timestamp(seconds)
        .map_err(|e| e.to_string())?
        .format(&Rfc3339)
        .map_err(|e| e.to_string())
}

fn age(seconds: i64) -> String {
    match seconds {
        s if s >= 86_400 => format!("{}d", s / 86_400),
        s if s >= 3_600 => format!("{}h", s / 3_600),
        s => format!("{}m", s / 60),
    }
}

fn label(side: &Side) -> String {
    let mut label = format!("{}/{} {}", side.session, side.task, side.status);
    if side.reserved {
        label.push_str(" (reserved)");
    }
    if !side.exact {
        label.push_str(" (annotated scope)");
    }
    label
}

fn render(
    compared: usize,
    open: usize,
    pairs: &[Pair],
    waiting: &[Waiting],
    unscoped: &[String],
    incompatible: &BTreeMap<String, String>,
) -> String {
    let mut text = format!(
        "{compared} sessions · {open} open tasks · {} overlaps · {} waiting",
        pairs.len(),
        waiting.len()
    );
    for pair in pairs {
        let paths: Vec<_> = pair
            .paths
            .iter()
            .map(|p| {
                if p.left == p.right {
                    p.left.clone()
                } else {
                    format!("{} ↔ {}", p.left, p.right)
                }
            })
            .collect();
        text.push_str(&format!(
            "\n{} ↔ {} · {}",
            label(&pair.left),
            label(&pair.right),
            paths.join(", ")
        ));
    }
    for item in waiting {
        let since = item.age_seconds.map_or("age unknown".into(), age);
        text.push_str(&format!(
            "\nwaiting {}/{} {} {since} · {} · {} overlaps",
            item.session,
            item.task,
            item.status,
            item.revision.get(..8).unwrap_or(&item.revision),
            item.overlaps
        ));
    }
    if !unscoped.is_empty() {
        text.push_str(&format!("\nNo declared scope: {}", unscoped.join(", ")));
    }
    for (id, error) in incompatible {
        text.push_str(&format!("\nIncompatible {id}: {error}"));
    }
    text
}
