mod overlaps;
pub use overlaps::overlaps;

use crate::events::{Progress, State};
use crate::git::{self, Blobs, PLAN_LIMIT, Repo};
use crate::model::{self, Task};
use crate::{Result, legacy, session};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The local sessions of one repository and the means to read them.
pub(crate) struct Inventory {
    pub(crate) repo: Repo,
    /// The committed session branches by session ID.
    pub(crate) refs: BTreeMap<String, String>,
    pub(crate) blobs: Blobs,
}

impl Inventory {
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        // Overlap ref enumeration with checkout resolution and Git startup.
        std::thread::scope(|scope| {
            let refs = scope.spawn(|| Repo::refs(dir));
            let repo = Repo::open(dir)?;
            let blobs = Blobs::open(dir)?;
            Ok(Self {
                repo,
                refs: refs.join().map_err(|_| "ref lookup failed")??,
                blobs,
            })
        })
    }
}

pub enum Query {
    Status,
    Validate,
    Context {
        task: Option<String>,
        limit: u8,
        since: Option<String>,
    },
}

const CONTEXT_BYTES: usize = 12 * 1024;

#[derive(Clone, Serialize)]
pub(crate) struct Summary {
    pub(crate) session: String,
    pub(crate) revision: String,
    pub(crate) source: &'static str,
    pub(crate) phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workflow_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) updated: Option<String>,
    pub(crate) title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hold: Option<String>,
    pub(crate) total: usize,
    pub(crate) counts: BTreeMap<String, usize>,
    pub(crate) notes: Vec<String>,
}

impl Summary {
    fn new(id: &str, rev: &str, source: &'static str, phase: &str) -> Self {
        Self {
            session: id.into(),
            revision: rev.into(),
            source,
            phase: phase.into(),
            workflow_phase: None,
            updated: None,
            title: String::new(),
            hold: None,
            total: 0,
            counts: BTreeMap::new(),
            notes: vec![],
        }
    }

    fn print(&self) {
        let done = self.counts.get("done").copied().unwrap_or_default();
        println!(
            "{}\t{}\t{}\t{done}/{}\t{}\t{}",
            self.session,
            &self.revision[..8],
            self.workflow_phase.as_deref().unwrap_or(&self.phase),
            self.total,
            self.updated.as_deref().unwrap_or(""),
            self.notes.join("; ")
        );
        self.print_hold();
    }

    fn print_hold(&self) {
        if let Some(reason) = &self.hold {
            println!("Hold: {reason}");
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Row {
    #[serde(flatten)]
    pub(crate) task: Task,
    pub(crate) status: String,
    pub(crate) batch: Option<String>,
    pub(crate) progress: Option<Progress>,
    /// None means that claiming is not a supported operation for this source.
    pub(crate) ready: Option<bool>,
    pub(crate) reason: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct View {
    #[serde(skip)]
    metrics: crate::events::Metrics,
    #[serde(skip)]
    usage: crate::usage::Ledger,
    #[serde(skip)]
    deliveries: crate::plugins::Deliveries,
    /// The tasks that wait for each delegated task.
    #[serde(skip)]
    followers: BTreeMap<String, BTreeSet<String>>,
    #[serde(flatten)]
    pub(crate) summary: Summary,
    pub(crate) digest: Option<String>,
    pub(crate) approved_by: Option<String>,
    pub(crate) events: usize,
    last_event: Option<String>,
    supersedes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<model::Parent>,
    pub(crate) tasks: Vec<Row>,
    omitted: usize,
    references: Vec<String>,
    status_heading: Option<String>,
    cursor: Option<String>,
}

impl View {
    fn new(summary: Summary) -> Self {
        Self {
            summary,
            metrics: Default::default(),
            usage: Default::default(),
            deliveries: Default::default(),
            followers: Default::default(),
            digest: None,
            approved_by: None,
            events: 0,
            last_event: None,
            supersedes: vec![],
            parent: None,
            tasks: vec![],
            omitted: 0,
            references: vec![],
            status_heading: None,
            cursor: None,
        }
    }

    fn push(&mut self, row: Row) {
        self.summary.total += 1;
        *self.summary.counts.entry(row.status.clone()).or_default() += 1;
        self.tasks.push(row);
    }

    fn native(repo: &Repo, mut state: State, rev: &str, source: &'static str) -> Self {
        let mut view = Self::new(Summary::new(&state.session, rev, source, state.phase()));
        view.summary.title = state.plan.title.clone();
        view.summary.hold = state.plan.hold.clone();
        let blockers = session::blockers(repo, &state, rev);
        view.summary.notes.extend(
            blockers
                .iter()
                .filter(|e| !e.starts_with("plan on hold:"))
                .cloned(),
        );
        view.summary
            .notes
            .extend(state.paused.iter().chain(&state.aborted).cloned());
        if let Some(origin) = &state.plan.migration {
            view.summary.notes.push(format!(
                "Migrated from {} @ {}; check legacy gates and prior dependencies",
                origin.source, origin.revision
            ));
        }
        view.digest = Some(state.digest.clone());
        view.supersedes = state.plan.supersedes.clone();
        view.parent = state.plan.parent.clone();
        let availability: Vec<_> = state
            .plan
            .tasks
            .iter()
            .map(|t| {
                state.ready(&t.id).and_then(|_| {
                    if blockers.is_empty() {
                        Ok(())
                    } else {
                        Err("blocked".into())
                    }
                })
            })
            .collect();
        for (task, _) in state.tasks.iter().filter(|(_, p)| p.child.is_some()) {
            let followers = state.after(task).into_iter().map(str::to_owned);
            view.followers.insert(task.clone(), followers.collect());
        }
        view.approved_by = state.approved_by;
        view.events = state.count;
        view.metrics = state.metrics;
        view.usage = state.usage;
        view.deliveries = state.deliveries;
        view.last_event = state.last;
        let batches: BTreeMap<_, _> = state
            .plan
            .batches
            .iter()
            .flat_map(|b| b.tasks.iter().map(|t| (t, b.id.clone())))
            .collect();
        for (task, available) in state.plan.tasks.into_iter().zip(availability) {
            if let Some(progress) = state.tasks.remove(&task.id) {
                view.push(Row {
                    batch: batches.get(&task.id).cloned(),
                    task,
                    status: progress.status().into(),
                    progress: Some(progress),
                    ready: Some(available.is_ok()),
                    reason: available.err(),
                });
            }
        }
        view
    }

    fn imported(id: &str, rev: &str, raw: &str) -> Result<Self> {
        let mut old = legacy::parse(raw)?;
        let mut view = Self::new(Summary::new(id, rev, "plan.md", "legacy"));
        view.digest = Some(blake3::hash(raw.as_bytes()).to_hex().to_string());
        view.summary.title = old.title;
        view.summary.notes = old.notes;
        for task in old.tasks {
            view.push(Row {
                status: old.statuses.remove(&task.id).ok_or("missing task status")?,
                batch: old.batches.remove(&task.id),
                task,
                progress: None,
                ready: None,
                reason: None,
            });
        }
        Ok(view)
    }

    fn compact(&mut self, task: Option<&str>, limit: u8) -> Result<()> {
        if let Some(name) = task {
            self.tasks.retain(|row| row.task.id == name);
            if self.tasks.is_empty() {
                return Err(format!("unknown task {name}"));
            }
        } else {
            self.tasks.sort_by_key(|row| match row.status.as_str() {
                "done" | "aborted" | "dropped" | "skipped" => 3,
                "pending" if row.ready == Some(true) => 1,
                "pending" => 2,
                _ => 0,
            });
            self.tasks.truncate(limit.into());
        }
        let notes = &mut self.summary.notes;
        for (items, label) in [
            (&mut self.references, "references"),
            (&mut self.supersedes, "superseded sessions"),
        ] {
            if items.len() > 16 {
                notes.insert(0, format!("{} more {label}", items.len() - 16));
                items.truncate(16);
            }
        }
        if notes.len() > 6 {
            let omitted = notes.len() - 6;
            notes.truncate(6);
            notes.push(format!("{omitted} more notes; see full status"));
        }
        // Keep task records atomic: in particular, never silently clip `owns`.
        loop {
            self.omitted = self.summary.total - self.tasks.len();
            if serde_json::to_vec(&self).map_err(|e| e.to_string())?.len() < CONTEXT_BYTES {
                return Ok(());
            }
            if self.tasks.len() <= 1 {
                return Err(format!(
                    "context exceeds {CONTEXT_BYTES} bytes; use forge status {} --json",
                    self.summary.session
                ));
            }
            self.tasks.pop();
        }
    }

    fn validate(&self, json: bool) -> Result<()> {
        let s = &self.summary;
        if s.phase == "no_plan" {
            return Err(format!("{}: no plan at {}", s.session, s.revision));
        }
        if json {
            println!(
                "{}",
                json!({"session":s.session,"revision":s.revision,"source":s.source,"digest":self.digest,"phase":s.phase,"hold":s.hold,"tasks":s.total,"events":self.events,"notes":s.notes})
            );
        } else {
            println!(
                "valid · {} · {} tasks · {} events · plan {}",
                s.phase,
                s.total,
                self.events,
                self.digest.as_deref().unwrap_or_default()
            );
            s.print_hold();
            for note in &s.notes {
                println!("{note}");
            }
        }
        Ok(())
    }
}

fn snapshot(repo: &Repo, blobs: &mut Blobs, id: &str, rev: &str) -> Result<View> {
    model::id(id)?;
    let dir = session::prefix(id);
    let native = blobs.read(rev, &format!("{dir}/plan.toml"), PLAN_LIMIT)?;
    let old = blobs.read(rev, &format!("{dir}/plan.md"), PLAN_LIMIT)?;
    let mut view = match (native, old) {
        (Some(_), Some(_)) => Err("both native and legacy plans present".into()),
        (Some(plan), None) => {
            return Ok(View::native(
                repo,
                session::committed(repo, blobs, id, rev, &plan)?,
                rev,
                "plan.toml",
            ));
        }
        (None, Some(plan)) => match crate::workflow::committed(repo, blobs, id, rev)? {
            Some(state) => Ok(View::native(repo, state, rev, "plan.md")),
            None => View::imported(id, rev, &plan),
        },
        (None, None) => Ok(View::new(Summary::new(id, rev, "git", "no_plan"))),
    }?;
    let mut get = |file: &str| blobs.read(rev, &format!("{dir}/{file}"), PLAN_LIMIT);
    let phase = if get("aborted.md")?.is_some() {
        "aborted"
    } else if let Some(status) = get("status.md")? {
        if view.events > 0 && view.summary.source == "plan.md" {
            match view.summary.phase.as_str() {
                "archived" => "archived",
                "complete" => "complete",
                "paused" => "paused",
                _ => "executing",
            }
        } else if status
            .lines()
            .any(|l| matches!(l.trim(), "## Completion" | "## Complete" | "## Merged"))
        {
            "merged"
        } else {
            "executing"
        }
    } else if let Some(report) = get("validation.md")? {
        crate::workflow::committed_phase(repo, id, rev, &report)?
    } else if view.summary.source == "plan.md" {
        "planned"
    } else if get("research.md")?.is_some() {
        "researching"
    } else if get("brainstorm.md")?.is_some() {
        "brainstorming"
    } else {
        "empty"
    };
    view.summary.workflow_phase = Some(phase.into());
    Ok(view)
}

/// Read every committed local session ref of the repository, as
/// `status` does: one full snapshot per session, with the dispatcher commit
/// date in `summary.updated`. A session that cannot be read becomes an
/// `incompatible` summary carrying the error as a note.
pub(crate) fn inventory(inventory: &mut Inventory) -> Result<Vec<View>> {
    let Inventory { repo, refs, blobs } = inventory;
    let dates = repo.run(&[
        "for-each-ref",
        "--format=%(objectname) %(committerdate:iso-strict)",
        "refs/heads/forge/*/session",
    ])?;
    let updated: BTreeMap<_, _> = dates
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    Ok(refs
        .iter()
        .map(|(id, rev)| {
            let mut view = snapshot(repo, blobs, id, rev).unwrap_or_else(|error| {
                let mut summary = Summary::new(id, rev, "git", "incompatible");
                summary.notes.push(error);
                View::new(summary)
            });
            view.summary.updated = updated.get(rev.as_str()).map(|s| (*s).into());
            view
        })
        .collect())
}

pub fn status(dir: &Path, json: bool) -> Result<()> {
    let mut sessions = vec![];
    let mut tasks = 0;
    let mut counts = BTreeMap::new();
    for view in inventory(&mut Inventory::open(dir)?)? {
        let summary = view.summary;
        *counts.entry(summary.phase.clone()).or_insert(0usize) += 1;
        tasks += summary.total;
        sessions.push(summary);
    }
    if json {
        println!(
            "{}",
            json!({"scope":"local_committed_refs","total":sessions.len(),"phases":counts,"tasks":tasks,"sessions":sessions})
        );
    } else {
        println!(
            "{} committed local session refs · {tasks} tasks · {counts:?}",
            sessions.len()
        );
        for s in sessions {
            s.print();
        }
    }
    Ok(())
}

#[derive(Default, Serialize)]
struct Totals {
    sessions: usize,
    tasks: usize,
    statuses: BTreeMap<String, usize>,
    longest_chain: usize,
}

pub fn analytics(
    dir: &Path,
    filter: Option<String>,
    prices: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let prices = prices
        .as_deref()
        .map(crate::usage::Prices::load)
        .transpose()?;
    let Inventory {
        repo,
        mut refs,
        mut blobs,
    } = Inventory::open(dir)?;
    if let Some(name) = &filter {
        model::id(name)?;
        refs.retain(|id, _| id == name);
        if refs.is_empty() {
            return Err(format!("unknown session {name}"));
        }
    }
    let (mut native, mut legacy) = (Totals::default(), Totals::default());
    let mut errors = BTreeMap::new();
    let mut no_plan = 0;
    let mut held = 0;
    let mut total_events = 0;
    let mut events = crate::events::Metrics::default();
    let mut ledgers = vec![];
    let mut deliveries = crate::plugins::Deliveries::default();
    for (id, rev) in &refs {
        let mut view = match snapshot(&repo, &mut blobs, id, rev) {
            Ok(view) => view,
            Err(e) => {
                errors.insert(id, e);
                continue;
            }
        };
        let group = match view.summary.phase.as_str() {
            "no_plan" => {
                no_plan += 1;
                continue;
            }
            "legacy" => &mut legacy,
            _ => {
                held += usize::from(view.summary.hold.is_some());
                total_events += view.events;
                let m = view.metrics;
                events.claims += m.claims;
                events.releases += m.releases;
                events.submissions += m.submissions;
                events.reviews += m.reviews;
                events.change_requests += m.change_requests;
                events.checks += m.checks;
                events.failed_checks += m.failed_checks;
                events.completions += m.completions;
                events.delegations += m.delegations;
                events.accepted += m.accepted;
                events.peak_claims = events.peak_claims.max(m.peak_claims);
                ledgers.push((id.as_str(), std::mem::take(&mut view.usage)));
                add_deliveries(&mut deliveries, std::mem::take(&mut view.deliveries));
                &mut native
            }
        };
        group.sessions += 1;
        group.tasks += view.summary.total;
        for (status, n) in view.summary.counts {
            *group.statuses.entry(status).or_default() += n;
        }
        let tasks: Vec<_> = view.tasks.into_iter().map(|row| row.task).collect();
        group.longest_chain = group.longest_chain.max(model::validate_graph(&tasks)?);
    }
    let text = format!(
        "{} committed refs · {no_plan} without plan · {} incompatible\nNative: {} sessions · {held} held · {} tasks {:?} · longest chain {}\nLegacy: {} sessions · {} tasks {:?} · longest chain {}\n{total_events} events · peak claims/session {} · {} change requests / {} reviews · {} failures / {} checks",
        refs.len(),
        errors.len(),
        native.sessions,
        native.tasks,
        native.statuses,
        native.longest_chain,
        legacy.sessions,
        legacy.tasks,
        legacy.statuses,
        legacy.longest_chain,
        events.peak_claims,
        events.change_requests,
        events.reviews,
        events.failed_checks,
        events.checks
    );
    let ledgers: Vec<_> = ledgers.iter().map(|(id, l)| (*id, l)).collect();
    let (usage, usage_text) = crate::usage::summarize(&ledgers, prices.as_ref());
    let context_text = deliveries_text(&deliveries);
    session::emit(
        json,
        json!({"scope":"local_committed_refs","session":filter,"total":refs.len(),"native":native,"legacy":legacy,
        "held":held,"event_count":total_events,"events":events,"no_plan":no_plan,"incompatible":errors,
        "usage":usage,"context":deliveries}),
        format!("{text}\n{usage_text}\n{context_text}"),
    );
    Ok(())
}

/// Provider names a sum over sessions lists, as many as one session does.
const PROVIDER_NAMES: usize = 256;

/// Add one session's provider deliveries to a sum over sessions; counters
/// saturate. The sum lists at most [`PROVIDER_NAMES`] names, the first met in
/// session order; the attempts of further names add to `unlisted`.
pub(crate) fn add_deliveries(
    sum: &mut crate::plugins::Deliveries,
    session: crate::plugins::Deliveries,
) {
    sum.unlisted = sum.unlisted.saturating_add(session.unlisted);
    sum.omitted = sum.omitted.saturating_add(session.omitted);
    for (name, totals) in session.providers {
        if sum.providers.len() >= PROVIDER_NAMES && !sum.providers.contains_key(&name) {
            let attempts = totals.deliveries.saturating_add(failures(&totals));
            sum.unlisted = sum.unlisted.saturating_add(attempts);
            continue;
        }
        let into = sum.providers.entry(name).or_default();
        into.deliveries = into.deliveries.saturating_add(totals.deliveries);
        for (kind, n) in totals.errors {
            let errors = into.errors.entry(kind).or_default();
            *errors = errors.saturating_add(n);
        }
        into.trimmed = into.trimmed.saturating_add(totals.trimmed);
        into.bytes = into.bytes.saturating_add(totals.bytes);
    }
}

/// Recorded provider calls that failed, whatever the error kind.
fn failures(totals: &crate::plugins::ProviderTotals) -> u64 {
    totals
        .errors
        .values()
        .fold(0, |n, errors| n.saturating_add(*errors))
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One provider's figures: its recorded attempts are its deliveries plus its
/// failures, which count only under their error kind.
fn attempts_text(delivered: u64, failed: u64, trimmed: u64, bytes: u64) -> String {
    format!(
        "{} = {delivered} delivered + {failed} failed · {trimmed} trimmed · {}",
        plural(delivered.saturating_add(failed), "attempt", "attempts"),
        plural(bytes, "byte", "bytes")
    )
}

/// The text of the `context` analytics: the sum over listed providers, then
/// one line per provider with its failures by error kind.
pub(crate) fn deliveries_text(sum: &crate::plugins::Deliveries) -> String {
    if sum.providers.is_empty() && sum.unlisted == 0 && sum.omitted == 0 {
        return "Context providers: no calls recorded".into();
    }
    let (mut delivered, mut failed, mut trimmed, mut bytes) = (0u64, 0u64, 0u64, 0u64);
    let mut lines = String::new();
    for (name, totals) in &sum.providers {
        let failures = failures(totals);
        let kinds: Vec<String> = totals
            .errors
            .iter()
            .map(|(kind, n)| format!("{kind} {n}"))
            .collect();
        lines.push_str(&format!(
            "\n  {name}: {}{}",
            attempts_text(totals.deliveries, failures, totals.trimmed, totals.bytes),
            if kinds.is_empty() {
                String::new()
            } else {
                format!(" · failed: {}", kinds.join(", "))
            }
        ));
        delivered = delivered.saturating_add(totals.deliveries);
        failed = failed.saturating_add(failures);
        trimmed = trimmed.saturating_add(totals.trimmed);
        bytes = bytes.saturating_add(totals.bytes);
    }
    if sum.unlisted > 0 {
        lines.push_str(&format!(
            "\n  {} by further providers, not listed by name",
            plural(sum.unlisted, "attempt", "attempts")
        ));
    }
    let mut text = format!(
        "Context providers: {}",
        attempts_text(delivered, failed, trimmed, bytes)
    );
    if sum.omitted > 0 {
        text.push_str(&format!(
            " · {} left out of events",
            plural(sum.omitted, "older delivery", "older deliveries")
        ));
    }
    text.push_str(&lines);
    text
}

pub fn worktrees(repo: &Repo, json: bool) -> Result<()> {
    let rows = repo.worktrees(&Repo::refs(&repo.root)?)?;
    let mut counts = BTreeMap::new();
    for row in &rows {
        *counts.entry(row.role).or_insert(0usize) += 1;
    }
    let archived = rows.iter().filter(|row| row.archived_path).count();
    if json {
        println!(
            "{}",
            json!({"total":rows.len(),"roles":counts,"archived_paths":archived,"worktrees":rows})
        );
    } else {
        println!(
            "{} registered · {archived} under archived/ · {counts:?}",
            rows.len()
        );
        for row in rows {
            println!(
                "{}\t{}\t{}",
                row.role,
                row.branch.as_deref().unwrap_or("-"),
                row.path
            );
        }
    }
    Ok(())
}

/// References are leads, not proof of replacement or permission to resume.
fn references(blobs: &mut Blobs, refs: &BTreeMap<String, String>, view: &mut View) -> Result<()> {
    let id = &view.summary.session;
    let mut requests = Vec::new();
    for (other, rev) in refs {
        if other == id || model::id(other).is_err() {
            continue;
        }
        let dir = session::prefix(other);
        for file in ["plan.toml", "plan.md"] {
            requests.push((other.as_str(), rev.as_str(), format!("{dir}/{file}")));
        }
    }
    let needles = [format!("`{id}`"), format!("/{id}/"), format!("\"{id}\"")];
    let mut found = BTreeSet::new();
    let mut failures = 0;
    blobs.scan(&requests, |other, result| match result {
        Ok(Some(plan)) if needles.iter().any(|needle| plan.contains(needle)) => {
            found.insert(other.to_owned());
        }
        Err(_) => failures += 1,
        _ => {}
    })?;
    if failures > 0 {
        view.cursor = None;
        view.summary.notes.insert(
            0,
            format!("reference scan incomplete: {failures} unreadable plans"),
        );
    }
    view.references = found.into_iter().collect();
    Ok(())
}

pub fn show(dir: &Path, session: Option<String>, query: Query, json: bool) -> Result<()> {
    let Inventory {
        repo,
        refs,
        mut blobs,
    } = Inventory::open(dir)?;
    let branch = git::branch_session(&repo.branch);
    let infer_task = session.is_none();
    let id = session
        .or_else(|| branch.map(|(id, _)| id.to_owned()))
        .ok_or("specify a session outside a FORGE branch")?;
    model::id(&id)?;
    let rev = refs
        .get(&id)
        .ok_or_else(|| format!("unknown session {id}"))?;
    let dispatcher = repo.branch == format!("forge/{id}/session");
    let local = if dispatcher
        && repo
            .root
            .join(session::prefix(&id))
            .join("plan.toml")
            .symlink_metadata()
            .is_ok()
    {
        Some(session::local(&repo, &id)?)
    } else {
        None
    };
    let mut view = if let Some(state) = &local {
        View::native(&repo, state.clone(), rev, "working_tree")
    } else {
        let view = snapshot(&repo, &mut blobs, &id, rev)?;
        if dispatcher && view.summary.source == "plan.toml" {
            return Err("missing native plan.toml in dispatcher working tree".into());
        }
        view
    };
    if matches!(view.summary.source, "working_tree" | "plan.toml") || view.events > 0 {
        let graph = crate::graph::Graph::load(&repo, &refs, &repo.worktrees(&refs)?)?;
        let state = match &local {
            Some(s) => s,
            None => &graph.node(&id)?.state,
        };
        graph.lineage(state)?;
        let parent = graph.check_parents(&repo, state, rev);
        view.summary.notes.extend(parent.clone().err());
        let heads = repo.task_refs(&id)?;
        for row in &mut view.tasks {
            if row.ready != Some(true) {
                continue;
            }
            let check = parent
                .clone()
                .and_then(|_| session::claim_base(&repo, state, &row.task.id, rev))
                .and_then(|_| graph.check_scope(state, &row.task))
                .and_then(|_| {
                    if heads.contains_key(&row.task.id) {
                        Err("existing task branch; reconcile before claiming".into())
                    } else {
                        Ok(())
                    }
                });
            if let Err(reason) = check {
                row.ready = Some(false);
                row.reason = Some(reason);
            }
        }
    }
    let mut focused = false;
    if let Query::Validate = query {
        return view.validate(json);
    }
    if let Query::Context { task, limit, since } = query {
        let inferred = branch.filter(|_| infer_task).and_then(|(_, task)| task);
        let selected = task.as_deref().or(inferred);
        focused = selected.is_some();
        // Live reservations and ancestor stops can change readiness without
        // moving a dispatcher ref. Include their observed effects.
        let inputs = (
            "context-v3",
            &refs,
            &id,
            view.summary.source,
            &view.digest,
            &view.last_event,
            &view.summary.notes,
            view.tasks
                .iter()
                .map(|r| (&r.ready, &r.reason))
                .collect::<Vec<_>>(),
            selected,
            limit,
        );
        let bytes = serde_json::to_vec(&inputs).map_err(|e| e.to_string())?;
        let cursor = blake3::hash(&bytes).to_hex().to_string();
        if let Some(previous) = since {
            blake3::Hash::from_hex(&previous).map_err(|_| "invalid context cursor")?;
            if cursor == previous {
                if json {
                    println!("{}", json!({"session":id,"unchanged":true}));
                } else {
                    println!("unchanged");
                }
                return Ok(());
            }
        }
        view.cursor = Some(cursor);
        if view.summary.phase == "legacy" {
            let path = format!("{}/status.md", session::prefix(&id));
            match blobs.read(rev, &path, PLAN_LIMIT) {
                Ok(Some(status)) => view.status_heading = legacy::last_heading(&status),
                Ok(None) => {}
                Err(e) => {
                    view.cursor = None;
                    view.summary.notes.push(e);
                }
            }
        }
        references(&mut blobs, &refs, &mut view)?;
        view.compact(selected, limit)?;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string(&view).map_err(|e| e.to_string())?
        );
    } else {
        view.summary.print();
        println!("{} · {}", view.summary.source, view.summary.title);
        if let Some(link) = &view.parent {
            println!("Parent: {}/{} @ {}", link.session, link.task, link.base);
        }
        if let Some(hash) = view.digest
            && view.summary.phase != "legacy"
        {
            println!("plan {hash}");
        }
        if view.summary.phase == "legacy" {
            println!(
                "Read-only projection · inspect plan.md and status.md for gates and approvals"
            );
        }
        if let Some(heading) = view.status_heading {
            println!("Last section: {heading}");
        }
        if !view.supersedes.is_empty() {
            println!("Supersedes: {}", view.supersedes.join(", "));
        }
        if !view.references.is_empty() {
            println!("Referenced by: {}", view.references.join(", "));
        }
        for row in view.tasks {
            let state = match row.ready {
                Some(true) => "ready",
                Some(false) if row.status == "pending" => {
                    row.reason.as_deref().unwrap_or("pending")
                }
                _ => &row.status,
            };
            println!(
                "{} {} · {state} · {}",
                row.batch.as_deref().unwrap_or(""),
                row.task.id,
                row.task.title
            );
            if focused {
                for (field, values) in [
                    ("depends", row.task.depends),
                    ("files", row.task.owns),
                    ("checks", row.task.verify),
                ] {
                    if !values.is_empty() {
                        println!("  {field}: {}", values.join(", "));
                    }
                }
            }
            if let Some(p) = row.progress {
                if let Some(owner) = p.owner {
                    println!(
                        "  {owner} · {}",
                        p.revision.as_deref().unwrap_or("not submitted")
                    );
                }
                if let Some(note) = p.changes {
                    println!("  changes: {note}");
                }
                if focused {
                    for (check, evidence) in p.checks {
                        let outcome = if evidence.outcome == crate::events::Outcome::Pass {
                            "pass"
                        } else {
                            "fail"
                        };
                        println!("  {check} {outcome}: {}", evidence.receipt);
                    }
                }
            }
        }
        if view.omitted != 0 {
            println!("{} more · forge status {id}", view.omitted);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{Deliveries, ErrorKind, ProviderTotals};

    fn totals(
        deliveries: u64,
        errors: &[(ErrorKind, u64)],
        trimmed: u64,
        bytes: u64,
    ) -> ProviderTotals {
        ProviderTotals {
            deliveries,
            errors: errors.iter().copied().collect(),
            trimmed,
            bytes,
        }
    }

    fn session(
        providers: Vec<(String, ProviderTotals)>,
        unlisted: u64,
        omitted: u64,
    ) -> Deliveries {
        Deliveries {
            providers: providers.into_iter().collect(),
            unlisted,
            omitted,
        }
    }

    #[test]
    fn deliveries_add_up_over_sessions_and_saturate() {
        let mut sum = Deliveries::default();
        let first = totals(2, &[(ErrorKind::Exit, 1)], 1, 30);
        add_deliveries(&mut sum, session(vec![("notes".into(), first)], 1, 2));
        let second = totals(
            u64::MAX,
            &[(ErrorKind::Exit, 2), (ErrorKind::Timeout, 1)],
            0,
            5,
        );
        add_deliveries(
            &mut sum,
            session(vec![("notes".into(), second)], u64::MAX, 3),
        );
        assert_eq!(
            sum,
            session(
                vec![(
                    "notes".into(),
                    totals(
                        u64::MAX,
                        &[(ErrorKind::Timeout, 1), (ErrorKind::Exit, 3)],
                        1,
                        35
                    )
                )],
                u64::MAX,
                5
            )
        );
    }

    #[test]
    fn a_sum_over_sessions_lists_as_many_names_as_one_session() {
        let names = |range: std::ops::Range<usize>| {
            range
                .map(|n| (format!("p{n:03}"), totals(1, &[], 0, 1)))
                .collect::<Vec<_>>()
        };
        let mut sum = Deliveries::default();
        add_deliveries(&mut sum, session(names(0..200), 0, 0));
        // Names already listed still add up once the sum is full; the
        // attempts of new names, delivered or failed, count as unlisted.
        let mut later = names(100..300);
        later.push(("zz".into(), totals(2, &[(ErrorKind::Exit, 1)], 1, 9)));
        add_deliveries(&mut sum, session(later, 4, 0));
        assert_eq!(sum.providers.len(), PROVIDER_NAMES);
        assert_eq!(sum.providers["p150"].deliveries, 2);
        assert_eq!(sum.providers["p255"].deliveries, 1);
        assert!(!sum.providers.contains_key("p256"));
        assert_eq!(sum.unlisted, 44 + 3 + 4);
    }

    #[test]
    fn the_text_splits_attempts_into_deliveries_and_failures() {
        assert_eq!(
            deliveries_text(&Deliveries::default()),
            "Context providers: no calls recorded"
        );
        let sum = session(
            vec![
                (
                    "broken".into(),
                    totals(0, &[(ErrorKind::Timeout, 1), (ErrorKind::Exit, 2)], 0, 0),
                ),
                ("notes".into(), totals(1, &[], 1, 1)),
            ],
            7,
            1,
        );
        assert_eq!(
            deliveries_text(&sum),
            "Context providers: 4 attempts = 1 delivered + 3 failed · 1 trimmed · 1 byte \
             · 1 older delivery left out of events\
             \n  broken: 3 attempts = 0 delivered + 3 failed · 0 trimmed · 0 bytes \
             · failed: timeout 1, exit 2\
             \n  notes: 1 attempt = 1 delivered + 0 failed · 1 trimmed · 1 byte\
             \n  7 attempts by further providers, not listed by name"
        );
    }
}
