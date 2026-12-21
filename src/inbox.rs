//! `forge inbox`: what waits on a person across local repositories.
//!
//! Read-only and offline. Repositories come from the FORGE namespace markers,
//! the current checkout and explicit `--repo` paths. Session state comes from
//! committed dispatcher refs, as `status` reads it; the only live check is
//! whether an open session's dispatcher checkout has uncommitted changes.
//! Finished branches are compared with the integration target as the refs
//! stand, without a fetch, and probe merges never write to the repository.
use crate::{
    Result,
    context::{self, Row, Summary},
    git::{Blobs, PLAN_LIMIT, Repo, Worktree},
    integration::{self, Probe, State},
    placement::{self, Marker},
    session, workflow,
};
use serde::{Serialize, Serializer};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// What a person is asked to do. Declaration order is output priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Approve,
    AcknowledgeWarnings,
    ChooseDirection,
    Resolve,
    Resume,
    Revalidate,
    ChangesRequested,
    Integrate,
    Handoff,
    /// Local, tied to no repository: see [`plugin_items`].
    Plugin,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Approve => "approve",
            Kind::AcknowledgeWarnings => "acknowledge_warnings",
            Kind::ChooseDirection => "choose_direction",
            Kind::Resolve => "resolve",
            Kind::Resume => "resume",
            Kind::Revalidate => "revalidate",
            Kind::ChangesRequested => "changes_requested",
            Kind::Integrate => "integrate",
            Kind::Handoff => "handoff",
            Kind::Plugin => "plugin",
        }
    }
}

impl Serialize for Kind {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

/// One thing a session needs from a person, before it is tied to a repository.
#[derive(Debug, PartialEq)]
struct Need {
    kind: Kind,
    task: Option<String>,
    reason: String,
    /// Read-only `forge` arguments to inspect the item inside its repository.
    args: Vec<String>,
}

/// How one committed session classifies.
#[derive(Debug, Default, PartialEq)]
struct Classified {
    needs: Vec<Need>,
    /// A historical record: counted per repository, never listed.
    historical: bool,
    /// Open sessions also get the dispatcher check.
    open: bool,
}

fn need(kind: Kind, task: Option<&str>, reason: &str, args: &[&str]) -> Need {
    Need {
        kind,
        task: task.map(str::to_owned),
        reason: short(reason),
        args: args.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// First line of a free-text reason, at most 160 characters.
fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

/// Classify one committed session. `validation` is the committed
/// `validation.md` of a Markdown session that has not been approved yet;
/// `handed_off` tells whether a complete Markdown session already has its PR.
fn classify(s: &Summary, rows: &[Row], validation: Option<&str>, handed_off: bool) -> Classified {
    let id = s.session.as_str();
    let phase = s.phase.as_str();
    let mut out = Classified::default();
    match phase {
        "incompatible" => {
            let reason = s
                .notes
                .first()
                .map_or("session cannot be read", String::as_str);
            out.needs
                .push(need(Kind::Resolve, None, reason, &["status", id]));
        }
        // Not approved yet (Markdown) or a historical record.
        "legacy" | "no_plan" => match s.workflow_phase.as_deref() {
            Some("brainstorming") => {
                out.open = true;
                out.needs.push(need(
                    Kind::ChooseDirection,
                    None,
                    "brainstorm awaits a direction",
                    &["artifact", "show", id, "brainstorm"],
                ));
            }
            Some("researching" | "planned" | "empty") => out.open = true,
            Some(wp @ ("validated" | "invalid" | "stale")) => match validation {
                Some(report) if workflow::is_bound(report) => {
                    out.open = true;
                    let (kind, reason) = match (wp, workflow::verdict(report)) {
                        ("stale", _) => (Kind::Revalidate, "plan changed after validation"),
                        (_, Some("ok")) => (Kind::Approve, "validated plan awaits approval"),
                        (_, Some("warnings")) => (
                            Kind::AcknowledgeWarnings,
                            "validated with warnings; approval needs --ack-warnings",
                        ),
                        _ => (Kind::Resolve, "validation found errors"),
                    };
                    out.needs.push(need(kind, None, reason, &["validate", id]));
                }
                _ => out.historical = true,
            },
            _ => out.historical = true,
        },
        "archived" | "aborted" => {}
        // Native state: TOML sessions and approved Markdown sessions.
        _ => {
            out.open = true;
            let markdown = s.source == "plan.md";
            match phase {
                "paused" => {
                    out.needs
                        .push(need(Kind::Resume, None, "session paused", &["status", id]))
                }
                // After the PR handoff, execution archives the session itself.
                "complete" if markdown && handed_off => {}
                "complete" => {
                    let reason = if markdown {
                        "complete; open the pull request"
                    } else {
                        "all tasks integrated; hand off and archive"
                    };
                    out.needs
                        .push(need(Kind::Handoff, None, reason, &["report", id]));
                }
                "awaiting_approval" => out.needs.push(need(
                    Kind::Approve,
                    None,
                    "published plan awaits approval",
                    &["status", id],
                )),
                _ => {}
            }
            if matches!(phase, "awaiting_approval" | "active" | "complete") {
                let mut blockers: Vec<String> = s
                    .hold
                    .iter()
                    .map(|reason| format!("plan on hold: {reason}"))
                    .chain(
                        s.notes
                            .iter()
                            .filter(|note| !note.starts_with("Migrated from"))
                            .cloned(),
                    )
                    .collect();
                if !blockers.is_empty() {
                    let first = blockers.remove(0);
                    let reason = match blockers.len() {
                        0 => first,
                        more => format!("{first} (+{more} more)"),
                    };
                    out.needs
                        .push(need(Kind::Resolve, None, &reason, &["next", id]));
                }
            }
            if phase == "active" {
                for row in rows {
                    let (Some(p), task) = (&row.progress, row.task.id.as_str()) else {
                        continue;
                    };
                    if row.status == "changes_requested" {
                        let reason = p.changes.as_deref().unwrap_or("changes requested");
                        out.needs.push(need(
                            Kind::ChangesRequested,
                            Some(task),
                            reason,
                            &["context", id, "--task", task],
                        ));
                    } else if !markdown
                        && row.status == "approved"
                        && p.missing(&row.task).is_empty()
                    {
                        out.needs.push(need(
                            Kind::Integrate,
                            Some(task),
                            "reviewed and verified; not integrated",
                            &["next", id, "--task", task],
                        ));
                    }
                }
            }
        }
    }
    out
}

/// A read-only Markdown session with open tasks.
fn running(s: &Summary, found: &Classified) -> bool {
    s.phase == "legacy" && found.historical && integration::open_tasks(s) > 0
}

/// Whether to compare the session's branch with the integration target: a
/// finished branch, or a running read-only Markdown session.
fn probed(s: &Summary, found: &Classified) -> bool {
    let handoff = found.needs.iter().any(|n| n.kind == Kind::Handoff);
    !handoff
        && s.phase != "incompatible"
        && !integration::aborted(s)
        && (integration::finished(s) || running(s, found))
}

/// Work outside the target is not history. Finished work waits to be
/// integrated, or first resolved when it conflicts with the target; a running
/// Markdown session is open, and `forge overlaps` shows its conflicts.
///
/// Git refuses to merge a branch that shares no history with the target, so
/// no open pull request can land it either. Historical and archived sessions
/// keep their classification: such branches remain after a history rewrite.
/// A finished session whose lifecycle is still open must be rebased onto the
/// target, or archived once its work landed another way: that needs a person.
fn land(into: &str, state: State, bases: &[String], s: &Summary, found: &mut Classified) {
    let id = s.session.as_str();
    let finished = integration::finished(s);
    match state {
        State::Integrated => return,
        State::Unrelated => {
            if finished && found.open {
                found.needs.push(need(
                    Kind::Resolve,
                    None,
                    &format!("finished; no shared history with {into}"),
                    &["overlaps", id],
                ));
            }
            return;
        }
        // Git errors may name absolute paths; `forge overlaps` shows them.
        State::Error { .. } => {
            found.historical = false;
            found.needs.push(need(
                Kind::Resolve,
                None,
                &format!("cannot compare with {into}"),
                &["overlaps", id],
            ));
            return;
        }
        State::Clean | State::Conflict { .. } => {}
    }
    found.open |= running(s, found);
    found.historical = false;
    if !finished {
        return;
    }
    let on = if bases.is_empty() {
        String::new()
    } else {
        format!("builds on {}; ", bases.join(" and "))
    };
    match state {
        State::Conflict { files } => {
            let first = files
                .first()
                .map_or(String::new(), |path| integration::printable(path));
            let reason = format!(
                "finished; {on}conflicts with {into} in {}: {first}",
                count(files.len(), "file", "files")
            );
            found
                .needs
                .push(need(Kind::Resolve, None, &reason, &["overlaps", id]));
        }
        _ => found.needs.push(need(
            Kind::Integrate,
            None,
            &format!("finished; {on}not in {into}"),
            &["overlaps", id],
        )),
    }
}

/// Whether the session's registered dispatcher checkout has uncommitted changes.
fn dirty(trees: &[Worktree], id: &str) -> Result<bool> {
    let branch = format!("forge/{id}/session");
    match trees
        .iter()
        .find(|t| t.branch.as_deref() == Some(branch.as_str()))
    {
        Some(tree) if !tree.prunable => {
            Ok(!Repo::open(Path::new(&tree.path))?.changes()?.is_empty())
        }
        _ => Ok(false),
    }
}

#[derive(Debug, Serialize)]
struct Item {
    kind: Kind,
    repository: String,
    session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    task: Option<String>,
    revision: String,
    updated: Option<String>,
    reason: String,
    checkout: Option<PathBuf>,
    args: Vec<String>,
    /// Dispatcher commit time in Unix seconds; orders across time zones.
    #[serde(skip)]
    epoch: Option<i64>,
}

/// Priority first, then the oldest dispatcher commit.
fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| {
        (
            a.kind,
            a.epoch.is_none(),
            a.epoch,
            &a.repository,
            &a.session,
            &a.task,
        )
            .cmp(&(
                b.kind,
                b.epoch.is_none(),
                b.epoch,
                &b.repository,
                &b.session,
                &b.task,
            ))
    });
}

#[derive(Debug, Serialize)]
struct Target {
    label: String,
    repo_id: Option<String>,
    checkout: Option<PathBuf>,
    source: &'static str,
    /// `ok`, `missing` (primary checkout gone), `moved` (another repository
    /// lives there now) or `error`.
    state: &'static str,
    sessions: usize,
    items: usize,
    historical: usize,
    /// The integration target finished branches were compared with.
    into: Option<String>,
    /// Session branches that exist only as remote-tracking refs: not read.
    remote_only: usize,
    error: Option<String>,
    #[serde(skip)]
    common: Option<PathBuf>,
}

impl Target {
    fn new(label: String, source: &'static str) -> Self {
        Self {
            label,
            repo_id: None,
            checkout: None,
            source,
            state: "ok",
            sessions: 0,
            items: 0,
            historical: 0,
            into: None,
            remote_only: 0,
            error: None,
            common: None,
        }
    }
}

/// The repo id when known, otherwise the primary checkout's directory name.
fn label(repo_id: Option<&str>, primary: &Path) -> String {
    repo_id
        .map(str::to_owned)
        .or_else(|| {
            primary
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "repository".into())
}

/// Keep the first target per Git common directory.
fn dedup(targets: Vec<Target>) -> Vec<Target> {
    let mut seen = BTreeSet::new();
    targets
        .into_iter()
        .filter(|t| t.common.as_ref().is_none_or(|c| seen.insert(c.clone())))
        .collect()
}

/// Resolve a checkout to its primary checkout and Git common directory.
fn resolve(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let repo = Repo::open(path)?;
    let common = repo.common()?;
    // A bare repository lists itself first; it has no checkout to read.
    let primary = repo
        .worktrees(&BTreeMap::new())?
        .iter()
        .find(|tree| !tree.bare)
        .map(|tree| PathBuf::from(&tree.path))
        .ok_or("no primary worktree")?;
    Ok((primary, common))
}

fn checkout_target(path: &Path, source: &'static str, markers: &[Marker]) -> Result<Target> {
    let (primary, common) = resolve(path)?;
    let repo_id = markers
        .iter()
        .find(|m| m.common == common)
        .map(|m| m.repo_id.clone());
    let mut target = Target::new(label(repo_id.as_deref(), &primary), source);
    target.repo_id = repo_id;
    target.checkout = Some(primary);
    target.common = Some(common);
    Ok(target)
}

fn namespace_target(dir: &Path, marker: Result<Marker>) -> Target {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    let mut target = Target::new(name.unwrap_or_else(|| "namespace".into()), "namespace");
    let marker = match marker {
        Ok(marker) => marker,
        Err(e) => {
            target.state = "error";
            target.error = Some(e);
            return target;
        }
    };
    target.repo_id = Some(marker.repo_id.clone());
    target.checkout = Some(marker.primary.clone());
    target.common = Some(marker.common.clone());
    match marker.primary.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => target.state = "missing",
        Err(e) => {
            target.state = "error";
            target.error = Some(e.to_string());
        }
        Ok(_) => match resolve(&marker.primary) {
            Ok((_, common)) if common == marker.common => {}
            Ok(_) => target.state = "moved",
            Err(e) => {
                target.state = "error";
                target.error = Some(e);
            }
        },
    }
    target
}

/// Read one repository's committed sessions and turn them into items.
fn inspect(target: &mut Target) -> Result<Vec<Item>> {
    let checkout = target.checkout.clone().ok_or("no checkout")?;
    let views = context::inventory(&checkout)?;
    let repo = Repo::open(&checkout)?;
    let refs = Repo::refs(&repo.root)?;
    let trees = repo.worktrees(&refs)?;
    target.remote_only = repo.remote_sessions(&refs)?.len();
    // Without a target, finished branches cannot be judged: keep 0.4 behavior.
    let mut probe = Probe::open(&repo, None).ok().flatten();
    target.into = probe.as_ref().map(|p| p.name.clone());
    let mut blobs = Blobs::open(&checkout)?;
    let epochs: BTreeMap<String, i64> = repo
        .run(&[
            "for-each-ref",
            "--format=%(objectname) %(committerdate:unix)",
            "refs/heads/forge/*/session",
        ])?
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(rev, time)| Some((rev.to_owned(), time.parse().ok()?)))
        .collect();
    let mut items = vec![];
    let mut found = Vec::with_capacity(views.len());
    for view in &views {
        let s = &view.summary;
        let pending = matches!(s.phase.as_str(), "legacy" | "no_plan")
            && matches!(
                s.workflow_phase.as_deref(),
                Some("validated" | "invalid" | "stale")
            );
        let validation = if pending {
            let path = format!("{}/validation.md", session::prefix(&s.session));
            blobs.read(&s.revision, &path, PLAN_LIMIT)?
        } else {
            None
        };
        let handed_off = s.source == "plan.md"
            && s.phase == "complete"
            && crate::workflow::committed(&repo, &mut blobs, &s.session, &s.revision)?
                .and_then(|state| state.workflow)
                .is_some_and(|contract| contract.handed_off);
        found.push(classify(s, &view.tasks, validation.as_deref(), handed_off));
    }
    // Probe every candidate at once; probes run in parallel.
    if let Some(probe) = probe.as_mut() {
        let candidates: Vec<usize> = (0..views.len())
            .filter(|&i| probed(&views[i].summary, &found[i]))
            .collect();
        let keys: Vec<(&str, &str)> = candidates
            .iter()
            .map(|&i| {
                let s = &views[i].summary;
                (s.session.as_str(), s.revision.as_str())
            })
            .collect();
        let into = probe.name.clone();
        let states = probe.states(&keys);
        for (&i, state) in candidates.iter().zip(states) {
            let s = &views[i].summary;
            land(&into, state, &probe.bases(&s.revision), s, &mut found[i]);
        }
    }
    for (view, mut found) in views.iter().zip(found) {
        let s = &view.summary;
        if found.open {
            let reason = match dirty(&trees, &s.session) {
                Ok(false) => None,
                Ok(true) => Some("uncommitted changes in the dispatcher checkout".to_owned()),
                // The Git error may name absolute paths; `forge next` shows it.
                Err(_) => Some("dispatcher checkout cannot be read".to_owned()),
            };
            if let Some(reason) = reason {
                found.needs.push(need(
                    Kind::Resolve,
                    None,
                    &reason,
                    &["next", s.session.as_str()],
                ));
            }
        }
        target.historical += usize::from(found.historical);
        items.extend(found.needs.into_iter().map(|n| Item {
            kind: n.kind,
            repository: target.label.clone(),
            session: s.session.clone(),
            task: n.task,
            revision: s.revision.clone(),
            updated: s.updated.clone(),
            reason: n.reason,
            checkout: Some(checkout.clone()),
            args: n.args,
            epoch: epochs.get(&s.revision).copied(),
        }));
    }
    target.sessions = views.len();
    target.items = items.len();
    Ok(items)
}

pub fn run(dir: &Path, repos: &[PathBuf], only: bool, json: bool) -> Result<()> {
    let (namespaces, unmarked, namespace_error) = if only {
        (vec![], 0, None)
    } else {
        match placement::namespace_root().and_then(|root| placement::namespaces(&root)) {
            Ok(found) => (found.markers, found.unmarked, None),
            Err(e) => (vec![], 0, Some(e)),
        }
    };
    let markers: Vec<Marker> = namespaces
        .iter()
        .filter_map(|(_, m)| m.as_ref().ok().cloned())
        .collect();
    let mut targets = vec![];
    // The current checkout counts only when it is inside Git.
    if let Ok(target) = checkout_target(dir, "current", &markers) {
        targets.push(target);
    }
    for path in repos {
        targets.push(
            checkout_target(path, "argument", &markers)
                .map_err(|e| format!("--repo {}: {e}", path.display()))?,
        );
    }
    targets.extend(
        namespaces
            .into_iter()
            .map(|(dir, marker)| namespace_target(&dir, marker)),
    );
    let mut targets = dedup(targets);
    let mut items = vec![];
    for target in targets.iter_mut().filter(|t| t.state == "ok") {
        match inspect(target) {
            Ok(found) => items.extend(found),
            Err(e) => {
                target.state = "error";
                target.error = Some(e);
            }
        }
    }
    sort(&mut items);
    let local = plugin_items();
    let mut kinds = BTreeMap::new();
    for item in &items {
        *kinds.entry(item.kind.name()).or_insert(0usize) += 1;
    }
    if !local.is_empty() {
        kinds.insert(Kind::Plugin.name(), local.len());
    }
    let mut text = String::new();
    for item in &items {
        let task = item
            .task
            .as_ref()
            .map(|t| format!("/{t}"))
            .unwrap_or_default();
        let date = item
            .updated
            .as_deref()
            .map_or("", |d| d.get(..10).unwrap_or(d));
        text.push_str(&format!(
            "{} · {}/{}{task} · {date} · {}\n  forge {}\n",
            item.kind.name(),
            item.repository,
            item.session,
            item.reason,
            item.args.join(" ")
        ));
    }
    // Local items come last, as their kind does.
    for (_, lines) in &local {
        text.push_str(lines);
    }
    let total = items.len() + local.len();
    let available = targets.iter().filter(|t| t.state == "ok").count();
    if total == 0 {
        text.push_str("Nothing waits on you");
    } else {
        text.push_str(&format!("{total} waiting"));
    }
    text.push_str(&format!(
        " · {}",
        count(available, "repository", "repositories")
    ));
    for target in targets.iter().filter(|t| t.state != "ok") {
        text.push_str(&format!("\n{}: {}", target.label, target.state));
    }
    for target in targets.iter().filter(|t| t.remote_only > 0) {
        text.push_str(&format!(
            "\n{}: {} only on a remote, not read; create local branches to include them",
            target.label,
            count(target.remote_only, "session branch", "session branches")
        ));
    }
    if unmarked > 0 {
        let namespaces = count(unmarked, "namespace", "namespaces");
        text.push_str(&format!("\n{namespaces} without a marker skipped"));
    }
    if namespace_error.is_some() {
        text.push_str("\nnamespace discovery failed; see --json");
    }
    let mut listed = json!(items);
    if let Some(listed) = listed.as_array_mut() {
        listed.extend(local.into_iter().map(|(item, _)| item));
    }
    session::emit(
        json,
        json!({"scope":"local_committed_refs","total":total,"kinds":kinds,
            "repositories":targets,"items":listed,
            "skipped":{"unmarked":unmarked,"namespace_error":namespace_error}}),
        text,
    );
    Ok(())
}

/// Local `plugin` items: a malformed registry, an unreadable status file, or
/// each provider registered now whose last call failed. They belong to no
/// repository, session or checkout. Reads the registry and the status file
/// only: no provider call, no lock, no write. Each item comes with its text.
fn plugin_items() -> Vec<(serde_json::Value, String)> {
    use crate::plugins::{Registry, readable_statuses};
    // Without a home directory there is no registry, as for execute.
    if Registry::path().is_err() {
        return vec![];
    }
    let registry = match Registry::load() {
        Ok(registry) => registry,
        Err(e) => {
            let message = from_home(e);
            let details = json!({"provider":null,"error":{"kind":"registry","message":message}});
            let reason = format!("malformed: {message}");
            return vec![plugin_item(
                "registry",
                None,
                &reason,
                &["plugins"],
                None,
                details,
            )];
        }
    };
    if registry.providers.is_empty() {
        return vec![];
    }
    // Unlike its writers, which start a damaged file afresh, report it.
    let statuses = match readable_statuses() {
        Ok(statuses) => statuses,
        Err(e) => {
            let message = from_home(e);
            let details = json!({"provider":null,"error":{"kind":"status","message":message}});
            let reason = format!("cannot show provider failures: {message}");
            let item = plugin_item(
                "status file",
                None,
                &reason,
                &["plugins", "--check"],
                Some("run it in a repository a provider applies to; elsewhere the item stays"),
                details,
            );
            return vec![item];
        }
    };
    registry
        .providers
        .iter()
        .filter_map(|p| Some((p, statuses.get(&p.name).filter(|s| s.failures > 0)?)))
        .map(|(p, s)| {
            let reason = format!(
                "failing since {}, {} {} in a row, last {}",
                s.failing_since.as_deref().unwrap_or("unknown"),
                s.failures,
                if s.failures == 1 {
                    "failure"
                } else {
                    "failures"
                },
                s.last_error
                    .as_ref()
                    .map_or("error unknown".into(), ToString::to_string)
            );
            let details = json!({"provider":p.name,"repos":p.repos,
                "failing_since":s.failing_since,"failures":s.failures,"error":s.last_error});
            let subject = format!("provider {}", p.name);
            let args = ["plugins", "--check"];
            // `plugins --check` calls only the providers of its repository.
            let hint = if p.repos.is_empty() {
                "no call can clear it: the provider's repos are empty; \
                 add a root commit or remove the provider"
            } else {
                "run it in a repository the provider applies to; elsewhere the item stays"
            };
            let updated = s.last_call.as_deref();
            plugin_item(&subject, updated, &reason, &args, Some(hint), details)
        })
        .collect()
}

/// One local item in the shape of the others, without repository, session,
/// revision or checkout, plus `details`; and its text, escaped. The text ends
/// with `hint`, which tells where, or that nowhere, the command helps.
fn plugin_item(
    subject: &str,
    updated: Option<&str>,
    reason: &str,
    args: &[&str],
    hint: Option<&str>,
    details: serde_json::Value,
) -> (serde_json::Value, String) {
    let reason = short(&integration::printable(reason));
    let mut item = json!({"kind":Kind::Plugin,"repository":null,"session":null,"revision":null,
        "updated":updated,"reason":reason,"checkout":null,"args":args});
    if let (Some(item), serde_json::Value::Object(details)) = (item.as_object_mut(), details) {
        item.extend(details);
    }
    let date = updated
        .map(|d| format!("{} · ", integration::printable(d.get(..10).unwrap_or(d))))
        .unwrap_or_default();
    let mut text = format!(
        "{} · {subject} · {date}{reason}\n  forge {}\n",
        Kind::Plugin.name(),
        args.join(" ")
    );
    if let Some(hint) = hint {
        text.push_str(&format!("  {hint}\n"));
    }
    (item, text)
}

/// An error that starts with a path below the home directory, with that path
/// named from `~`: output never shows where the home directory is.
fn from_home(error: String) -> String {
    let below = crate::install::home().ok().and_then(|home| {
        // Joining nothing ends the directory with its separator.
        let home = home.join("").display().to_string();
        error.strip_prefix(&home).map(|rest| format!("~/{rest}"))
    });
    below.unwrap_or(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Check, Outcome, Progress};

    fn summary(phase: &str, workflow_phase: Option<&str>, source: &'static str) -> Summary {
        Summary {
            session: "demo".into(),
            revision: "0".repeat(40),
            source,
            phase: phase.into(),
            workflow_phase: workflow_phase.map(str::to_owned),
            updated: None,
            title: String::new(),
            hold: None,
            total: 0,
            counts: BTreeMap::new(),
            notes: vec![],
        }
    }

    fn row(verify: &[&str], progress: Progress) -> Row {
        let task = serde_json::from_value(json!({"id":"T1","title":"Task","kind":"implementation",
            "depends":[],"owns":["a"],"verify":verify}))
        .unwrap();
        Row {
            task,
            status: progress.status().into(),
            batch: None,
            progress: Some(progress),
            ready: None,
            reason: None,
        }
    }

    fn kinds(found: &Classified) -> Vec<Kind> {
        found.needs.iter().map(|n| n.kind).collect()
    }

    const BOUND_OK: &str = "<!-- forge-validation:1 -->\n# Validation\n\nVerdict: **ok**\n";

    #[test]
    fn markdown_sessions_before_approval() {
        let brainstorm = classify(
            &summary("no_plan", Some("brainstorming"), "git"),
            &[],
            None,
            false,
        );
        assert_eq!(kinds(&brainstorm), [Kind::ChooseDirection]);
        assert_eq!(
            brainstorm.needs[0].args,
            ["artifact", "show", "demo", "brainstorm"]
        );
        assert!(brainstorm.open && !brainstorm.historical);

        let pending = summary("legacy", Some("validated"), "plan.md");
        assert_eq!(
            kinds(&classify(&pending, &[], Some(BOUND_OK), false)),
            [Kind::Approve]
        );
        let warnings = BOUND_OK.replace("**ok**", "**warnings**");
        assert_eq!(
            kinds(&classify(&pending, &[], Some(&warnings), false)),
            [Kind::AcknowledgeWarnings]
        );
        let errors = BOUND_OK.replace("**ok**", "**errors**");
        let invalid = summary("legacy", Some("invalid"), "plan.md");
        assert_eq!(
            kinds(&classify(&invalid, &[], Some(&errors), false)),
            [Kind::Resolve]
        );
        let stale = summary("legacy", Some("stale"), "plan.md");
        assert_eq!(
            kinds(&classify(&stale, &[], Some(BOUND_OK), false)),
            [Kind::Revalidate]
        );

        for wp in ["researching", "planned", "empty"] {
            let found = classify(&summary("no_plan", Some(wp), "git"), &[], None, false);
            assert!(
                found.open && found.needs.is_empty() && !found.historical,
                "{wp}"
            );
        }
    }

    #[test]
    fn historical_records_are_counted_not_listed() {
        let unbound = "# Validation\n\nVerdict: **ok**\n";
        for (phase, wp, report) in [
            ("legacy", "validated", Some(unbound)),
            ("legacy", "invalid", None),
            ("legacy", "executing", None),
            ("legacy", "merged", None),
            ("legacy", "aborted", None),
            ("no_plan", "executing", None),
        ] {
            let found = classify(&summary(phase, Some(wp), "plan.md"), &[], report, false);
            assert!(
                found.historical && found.needs.is_empty() && !found.open,
                "{phase} {wp}"
            );
        }
    }

    #[test]
    fn native_session_phases() {
        let toml = |phase| summary(phase, None, "plan.toml");
        assert_eq!(
            kinds(&classify(&toml("awaiting_approval"), &[], None, false)),
            [Kind::Approve]
        );
        assert_eq!(
            kinds(&classify(&toml("paused"), &[], None, false)),
            [Kind::Resume]
        );
        assert_eq!(
            kinds(&classify(&toml("complete"), &[], None, false)),
            [Kind::Handoff]
        );
        let draft = classify(&toml("draft"), &[], None, false);
        assert!(draft.open && draft.needs.is_empty());
        for closed in ["archived", "aborted"] {
            assert_eq!(
                classify(&toml(closed), &[], None, false),
                Classified::default()
            );
        }
        let broken = classify(&summary("incompatible", None, "git"), &[], None, false);
        assert_eq!(kinds(&broken), [Kind::Resolve]);
        let complete = summary("complete", Some("complete"), "plan.md");
        let markdown = classify(&complete, &[], None, false);
        assert_eq!(markdown.needs[0].reason, "complete; open the pull request");
        // After the PR handoff, execution archives the session on its own.
        let handed_off = classify(&complete, &[], None, true);
        assert!(handed_off.open && handed_off.needs.is_empty());
        // A native session has no PR record: complete always means hand off.
        assert_eq!(
            kinds(&classify(&toml("complete"), &[], None, true)),
            [Kind::Handoff]
        );
    }

    #[test]
    fn complete_sessions_report_blockers_first() {
        let mut s = summary("complete", Some("complete"), "plan.md");
        s.notes = vec!["dispatcher delta: unexpected change".into()];
        assert_eq!(kinds(&classify(&s, &[], None, true)), [Kind::Resolve]);
        s.hold = Some("release freeze".into());
        let found = classify(&s, &[], None, false);
        assert_eq!(kinds(&found), [Kind::Handoff, Kind::Resolve]);
        assert_eq!(
            found.needs[1].reason,
            "plan on hold: release freeze (+1 more)"
        );
    }

    #[test]
    fn blockers_and_holds_need_resolution() {
        let mut s = summary("active", None, "plan.toml");
        s.notes = vec!["Migrated from old @ abc; check legacy gates and prior dependencies".into()];
        assert!(classify(&s, &[], None, false).needs.is_empty());
        s.hold = Some("waiting for design".into());
        s.notes.push("gate unmet".into());
        let found = classify(&s, &[], None, false);
        assert_eq!(kinds(&found), [Kind::Resolve]);
        assert_eq!(
            found.needs[0].reason,
            "plan on hold: waiting for design (+1 more)"
        );
    }

    #[test]
    fn task_states() {
        let native = summary("active", None, "plan.toml");
        let changes = Progress {
            owner: Some("dev".into()),
            revision: Some("1".repeat(40)),
            changes: Some("Handle the empty case\nmore detail".into()),
            ..Default::default()
        };
        let found = classify(&native, &[row(&[], changes)], None, false);
        assert_eq!(kinds(&found), [Kind::ChangesRequested]);
        assert_eq!(found.needs[0].task.as_deref(), Some("T1"));
        assert_eq!(found.needs[0].reason, "Handle the empty case");

        let approved = Progress {
            owner: Some("dev".into()),
            revision: Some("1".repeat(40)),
            reviewer: Some("peer".into()),
            ..Default::default()
        };
        let ready = classify(&native, &[row(&[], approved.clone())], None, false);
        assert_eq!(kinds(&ready), [Kind::Integrate]);
        let unverified = classify(&native, &[row(&["checks"], approved.clone())], None, false);
        assert!(unverified.needs.is_empty());
        let mut verified = approved.clone();
        verified.checks.insert(
            "checks".into(),
            Check {
                outcome: Outcome::Pass,
                receipt: "run".into(),
                structured: false,
            },
        );
        assert_eq!(
            kinds(&classify(
                &native,
                &[row(&["checks"], verified)],
                None,
                false
            )),
            [Kind::Integrate]
        );
        // Claimed, submitted and delegated work belongs to agents.
        for progress in [
            Progress {
                owner: Some("dev".into()),
                ..Default::default()
            },
            Progress {
                owner: Some("dev".into()),
                revision: Some("1".repeat(40)),
                ..Default::default()
            },
            Progress {
                owner: Some("dev".into()),
                child: Some("child".into()),
                ..Default::default()
            },
        ] {
            let status = progress.status();
            assert!(
                classify(&native, &[row(&[], progress)], None, false)
                    .needs
                    .is_empty(),
                "{status}"
            );
        }
        // Markdown execution integrates reviewed work itself.
        let markdown = summary("active", Some("executing"), "plan.md");
        assert!(
            classify(&markdown, &[row(&[], approved)], None, false)
                .needs
                .is_empty()
        );
    }

    #[test]
    fn unrelated_branches_need_a_person_only_while_open() {
        let unrelated = |mut s: Summary, counts: &[(&str, usize)], handed_off: bool| {
            s.counts = counts.iter().map(|(k, n)| ((*k).into(), *n)).collect();
            let mut found = classify(&s, &[], None, handed_off);
            land("main", State::Unrelated, &[], &s, &mut found);
            found
        };
        // An archived session and historical records, finished or running,
        // stay as they are: no item, no dispatcher check.
        let archived = unrelated(summary("archived", Some("archived"), "plan.md"), &[], false);
        assert_eq!(archived, Classified::default());
        for counts in [&[("done", 2)][..], &[("done", 1), ("pending", 1)]] {
            let legacy = unrelated(
                summary("legacy", Some("executing"), "plan.md"),
                counts,
                false,
            );
            assert!(
                legacy.historical && !legacy.open && legacy.needs.is_empty(),
                "{counts:?}"
            );
        }
        // Finished work whose session is still open cannot land as it is.
        let open = unrelated(summary("complete", Some("complete"), "plan.md"), &[], true);
        assert_eq!(kinds(&open), [Kind::Resolve]);
        assert_eq!(
            open.needs[0].reason,
            "finished; no shared history with main"
        );
        assert_eq!(open.needs[0].args, ["overlaps", "demo"]);
        // Any other failed probe still needs a look, whatever the phase.
        let s = summary("archived", Some("archived"), "plan.md");
        let mut failed = classify(&s, &[], None, false);
        let error = State::Error {
            error: "git merge-tree: fatal".into(),
        };
        land("main", error, &[], &s, &mut failed);
        assert_eq!(kinds(&failed), [Kind::Resolve]);
        assert_eq!(failed.needs[0].reason, "cannot compare with main");
    }

    #[test]
    fn items_sort_by_priority_then_age() {
        let item = |kind, epoch: Option<i64>, session: &str| Item {
            kind,
            repository: "app".into(),
            session: session.into(),
            task: None,
            revision: String::new(),
            updated: None,
            reason: String::new(),
            checkout: None,
            args: vec![],
            epoch,
        };
        // Unix times order correctly across UTC offsets, unlike ISO 8601 text.
        let mut items = vec![
            item(Kind::Handoff, Some(1_000), "a"),
            item(Kind::Approve, None, "b"),
            item(Kind::Approve, Some(3_600), "c"),
            item(Kind::Approve, Some(0), "d"),
            item(Kind::ChooseDirection, Some(-1), "e"),
        ];
        sort(&mut items);
        let order: Vec<_> = items.iter().map(|i| i.session.as_str()).collect();
        assert_eq!(order, ["d", "c", "b", "e", "a"]);
        let all = [
            Kind::Approve,
            Kind::AcknowledgeWarnings,
            Kind::ChooseDirection,
            Kind::Resolve,
            Kind::Resume,
            Kind::Revalidate,
            Kind::ChangesRequested,
            Kind::Integrate,
            Kind::Handoff,
        ];
        assert!(all.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(
            serde_json::to_value(Kind::AcknowledgeWarnings).unwrap(),
            "acknowledge_warnings"
        );
    }

    #[test]
    fn labels_and_deduplication() {
        assert_eq!(label(Some("app"), Path::new("/work/other")), "app");
        assert_eq!(label(None, Path::new("/work/other")), "other");
        let target = |name: &str, common: Option<&str>| {
            let mut t = Target::new(name.into(), "namespace");
            t.common = common.map(PathBuf::from);
            t
        };
        let kept = dedup(vec![
            target("current", Some("/work/app/.git")),
            target("app", Some("/work/app/.git")),
            target("broken", None),
            target("broken-too", None),
            target("lib", Some("/work/lib/.git")),
        ]);
        let names: Vec<_> = kept.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(names, ["current", "broken", "broken-too", "lib"]);
    }

    #[test]
    fn reasons_are_short_single_lines() {
        assert_eq!(short("  first line \nsecond"), "first line");
        let long = "x".repeat(200);
        assert_eq!(short(&long).chars().count(), 161);
        assert_eq!(count(1, "repository", "repositories"), "1 repository");
        assert_eq!(count(2, "repository", "repositories"), "2 repositories");
    }
}
