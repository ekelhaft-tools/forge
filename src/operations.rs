//! Read-only decisions and the explicit operations consuming those decisions.
mod acceptance;
mod recursive;
mod runner;
use crate::{
    Command, Result,
    events::{Action, State},
    git::{self, Blobs, PLAN_LIMIT, Repo, Unclean, Worktree},
    graph::Graph,
    model::{self, Task},
    placement::{self, Placement},
    plugins::{self, Emitted, PacketBudget, Purpose, TaskRef},
    session::{self, branch, emit},
};
pub(crate) use runner::require_owned_edit;
pub use runner::{Checks, Execute, advance, checks};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Role {
    Implementer,
    Reviewer,
}

pub fn run(repo: &Repo, cmd: Command, json: bool) -> Result<()> {
    use Command::*;
    let writing = matches!(
        cmd,
        Dispatch { apply: true, .. } | Integrate { apply: true, .. } | Retire { apply: true, .. }
    );
    let _guard = writing.then(|| session::lock(repo)).transpose()?;
    let refs = Repo::refs(&repo.root)?;
    let trees = repo.worktrees(&refs)?;
    let branch = git::branch_session(&repo.branch);
    if matches!(
        cmd,
        Next {
            recursive: true,
            ..
        } | Dispatch {
            recursive: true,
            ..
        }
    ) {
        let graph = Graph::load(repo, &refs, &trees)?;
        return recursive::run(repo, &trees, &graph, cmd, json);
    }
    let explicit = match &cmd {
        Doctor { session }
        | Reconcile { session }
        | Gate { session }
        | Report { session }
        | Next { session, .. }
        | Dispatch { session, .. } => session.as_deref(),
        Handoff { session, .. } | Integrate { session, .. } | Retire { session, .. } => {
            Some(session.as_str())
        }
        _ => return Err("unsupported operation".into()),
    };
    let id = explicit.or(branch.map(|b| b.0)).or_else(|| {
        (refs.len() == 1)
            .then(|| refs.keys().next().map(String::as_str))
            .flatten()
    });
    if matches!(cmd, Doctor { .. }) {
        let placement = Placement::inspect(repo, &trees);
        let mut issues = vec![];
        if let Err(e) = &placement {
            issues.push(e.clone());
        }
        if let Err(e) = repo.clean() {
            issues.push(e.into());
        }
        let mut dispatcher = None;
        if let Some(name) = id {
            model::id(name)?;
            dispatcher = trees
                .iter()
                .find(|t| t.session.as_deref() == Some(name) && t.role == "session");
            if let Some(tree) = dispatcher {
                let clean = placement::registered(repo, tree).and_then(|d| Ok(d.clean()?));
                if let Err(e) = clean {
                    issues.push(e);
                }
            } else {
                issues.push(format!("no registered dispatcher for {name}"));
            }
        }
        issues.dedup();
        let orphans = trees.iter().filter(|w| w.role == "orphan_task").count();
        let text = format!(
            "{} · {} registered · {orphans} orphan tasks\n{}",
            placement
                .as_ref()
                .map(|p| p.root.display().to_string())
                .unwrap_or_default(),
            trees.len(),
            issues.join("\n")
        );
        emit(
            json,
            json!({"ok":issues.is_empty(),"issues":issues,"repository":placement.ok(),"registered":trees.len(),"orphan_tasks":orphans,"dispatcher":dispatcher}),
            text,
        );
        return Ok(());
    }
    let Some(id) = id else {
        if matches!(cmd, Next { .. }) {
            let names: Vec<_> = refs.keys().take(16).collect();
            emit(
                json,
                json!({"action":"select_session","total":refs.len(),"sessions":names}),
                "Specify a session from forge status".into(),
            );
            return Ok(());
        }
        return Err("specify a session outside a FORGE branch".into());
    };
    model::id(id)?;
    let head = refs
        .get(id)
        .ok_or_else(|| format!("unknown session {id}"))?
        .clone();
    let local = repo.branch == format!("forge/{id}/session");
    let inferred = if explicit.is_none() {
        branch.and_then(|b| b.1).map(str::to_owned)
    } else {
        None
    };
    let mut blobs = Blobs::open(&repo.root)?;
    let path = session::prefix(id);
    let raw = blobs.read(&head, &format!("{path}/plan.toml"), PLAN_LIMIT)?;
    if raw.is_none()
        && crate::workflow::committed(repo, &mut blobs, id, &head)?.is_none()
        && !(local
            && repo
                .root
                .join(&path)
                .join("plan.toml")
                .symlink_metadata()
                .is_ok())
    {
        if let Next {
            ref task, limit, ..
        } = cmd
        {
            let focus = task.clone().or(inferred);
            let Some(md) = blobs.read(&head, &format!("{path}/plan.md"), PLAN_LIMIT)? else {
                emit(
                    json,
                    json!({"session":id,"revision":head,"phase":"no_plan","action":"inspect","tasks":[]}),
                    format!("{id}: no committed plan"),
                );
                return Ok(());
            };
            let old = crate::legacy::parse(&md)?;
            let mut rows: Vec<_> = old
                .tasks
                .iter()
                .filter(|t| focus.as_ref().is_none_or(|k| k == &t.id))
                .collect();
            if rows.is_empty() {
                return Err("unknown legacy task".into());
            }
            rows.sort_by_key(|t| match old.statuses[&t.id].as_str() {
                "in_progress" => 0,
                "pending" => 1,
                _ => 2,
            });
            let heading = blobs
                .read(&head, &format!("{path}/status.md"), PLAN_LIMIT)?
                .and_then(|s| crate::legacy::last_heading(&s));
            let tasks: Vec<_> = rows
                .iter()
                .take(limit.into())
                .map(|t| json!({"task":t,"status":old.statuses[&t.id],"action":"inspect"}))
                .collect();
            emit(
                json,
                json!({"session":id,"revision":head,"phase":"legacy","action":"inspect","blockers":["read-only legacy session; inspect gates before migration"],"status_heading":heading,"tasks":tasks,"omitted":old.tasks.len()-tasks.len()}),
                format!(
                    "{id} · {head} · read-only legacy plan; inspect {} before migration",
                    heading.as_deref().unwrap_or("plan.md")
                ),
            );
            return Ok(());
        }
        return Err("no native plan; inspect legacy sessions with forge next".into());
    }
    let graph = Graph::load(repo, &refs, &trees)?;
    let state = if local {
        session::local(repo, id)?
    } else {
        graph.node(id)?.state.clone()
    };
    let view = Snapshot::open(repo, state, head, &trees, local, &graph)?;
    if writing && view.state.workflow.is_some() && !matches!(cmd, Retire { .. }) {
        return Err("apply Markdown work with execute so the dispatcher records progress".into());
    }
    match cmd {
        Next { task, limit, .. } => view.next(task.or(inferred), limit.into(), None, false, json),
        Handoff { task, role, .. } => view.next(Some(task), 1, role, true, json),
        Reconcile { .. } => view.reconcile(json),
        Report { .. } => view.report(json),
        Gate { .. } => {
            view.gate(json);
            Ok(())
        }
        Dispatch {
            by,
            task,
            limit,
            apply,
            ..
        } => view.dispatch(by, task, limit, apply, json),
        Integrate {
            task,
            revision,
            apply,
            ..
        } => {
            let (value, text) = view.integrate(&task, revision, apply)?;
            emit(json, value, text);
            Ok(())
        }
        Retire { apply, .. } => view.retire(apply, json),
        _ => Err("unsupported operation".into()),
    }
}

/// What keeps a claimed task from going on as recorded. Each kind but the
/// last has its own way out, see [`Snapshot::action`].
#[derive(Debug)]
enum TaskHealth {
    Unbranched,
    Detached,
    Moved,
    Dirty(PathBuf),
    Other(String),
}

impl std::fmt::Display for TaskHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unbranched => f.write_str("claim without task branch"),
            Self::Detached => f.write_str("task branch without checkout"),
            Self::Moved => f.write_str("task branch has moved; resubmit for fresh review"),
            Self::Dirty(root) => Unclean::Dirty(root.clone()).fmt(f),
            Self::Other(e) => f.write_str(e),
        }
    }
}

impl From<String> for TaskHealth {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

impl From<Unclean> for TaskHealth {
    fn from(e: Unclean) -> Self {
        match e {
            Unclean::Dirty(root) => Self::Dirty(root),
            Unclean::Other(e) => Self::Other(e),
        }
    }
}

impl From<TaskHealth> for String {
    fn from(e: TaskHealth) -> Self {
        e.to_string()
    }
}

struct Snapshot<'a> {
    repo: &'a Repo,
    graph: &'a Graph,
    trees: &'a [Worktree],
    heads: BTreeMap<String, String>,
    placement: Result<Placement>,
    state: State,
    head: String,
    local: bool,
    blockers: Vec<String>,
}

impl<'a> Snapshot<'a> {
    fn open(
        repo: &'a Repo,
        state: State,
        head: String,
        trees: &'a [Worktree],
        local: bool,
        graph: &'a Graph,
    ) -> Result<Self> {
        let mut blockers = session::blockers(repo, &state, &head);
        blockers.extend(graph.check_parents(repo, &state, &head).err());
        blockers.extend(state.paused.iter().chain(&state.aborted).cloned());
        let placement = Placement::inspect(repo, trees);
        if let Err(e) = &placement
            && !state.workflow.as_ref().is_some_and(|w| w.single_branch)
        {
            blockers.push(e.clone());
        }
        let heads = repo.task_refs(&state.session)?;
        Ok(Self {
            repo,
            graph,
            trees,
            heads,
            placement,
            state,
            head,
            local,
            blockers,
        })
    }

    fn dispatcher(&self) -> Option<&Worktree> {
        let expected = format!("forge/{}/session", self.state.session);
        self.trees
            .iter()
            .find(|t| t.branch.as_ref() == Some(&expected))
    }

    fn checkout(&self, task: &str) -> Option<&Worktree> {
        if self.state.direct(task)
            && self
                .state
                .tasks
                .get(task)
                .is_some_and(|p| p.owner.is_some() && p.integrated.is_none())
        {
            return self.dispatcher();
        }
        let expected = branch(&self.state.session, task);
        self.trees
            .iter()
            .find(|t| t.branch.as_ref() == Some(&expected))
    }

    fn parent(&self) -> Result<PathBuf> {
        let place = self.placement.as_ref().map_err(Clone::clone)?;
        Ok(place.batch(&self.state))
    }

    fn check_dispatcher(&self) -> std::result::Result<(), Unclean> {
        self.check_checkout(false)
    }

    fn check_checkout(&self, executing: bool) -> std::result::Result<(), Unclean> {
        let tree = self.dispatcher().ok_or("dispatcher not checked out")?;
        if tree.revision.as_ref() != Some(&self.head) {
            return Err("dispatcher moved; refresh snapshot".into());
        }
        let dispatcher = placement::registered(self.repo, tree)?;
        if dispatcher.rev("HEAD")? != self.head {
            return Err("dispatcher moved; refresh snapshot".into());
        }
        if executing && self.state.phase() == "active" {
            for task in &self.state.plan.tasks {
                let p = self.state.progress(&task.id)?;
                if self.state.direct(&task.id)
                    && p.owner.is_some()
                    && p.integrated.is_none()
                    && (p.revision.is_none()
                        || p.changes.is_some()
                        || p.checks
                            .values()
                            .any(|c| c.outcome == crate::events::Outcome::Fail))
                {
                    dispatcher.scoped_changes(Some(task))?;
                    return Ok(());
                }
            }
        }
        dispatcher.clean()
    }

    fn active(&self) -> Result<()> {
        if !self.local {
            return Err(format!(
                "run from dispatcher checkout on forge/{}/session",
                self.state.session
            ));
        }
        if !self.blockers.is_empty() {
            return Err(self.blockers.join("; "));
        }
        if self.state.phase() != "active" {
            return Err(format!("session is {}", self.state.phase()));
        }
        self.check_dispatcher()?;
        self.graph.require_committed(&self.state, &self.head)
    }

    /// Select a maximal disjoint wave in declaration order. The same selection
    /// drives next and dispatch; a list of individually ready tasks is not a wave.
    /// `prior` has the tasks that a recursive run selected in other sessions.
    fn select(
        &self,
        only: Option<&str>,
        limit: usize,
        prior: &[(String, Task)],
    ) -> (Vec<&Task>, BTreeMap<String, String>) {
        let mut selected: Vec<&Task> = Vec::new();
        let mut waiting = BTreeMap::new();
        for task in &self.state.plan.tasks {
            if only.is_some_and(|id| id != task.id) {
                continue;
            }
            let check = || -> Result<()> {
                session::claim_base(self.repo, &self.state, &task.id, &self.head)?;
                self.graph.check_scope(&self.state, task)?;
                if self.heads.contains_key(&task.id) || self.checkout(&task.id).is_some() {
                    return Err("existing task branch or checkout; reconcile first".into());
                }
                if let Some((session, other)) =
                    prior.iter().find(|(_, o)| task.conflicts(o).is_some())
                {
                    return Err(format!("conflicts with selected {session}/{}", other.id));
                }
                if let Some(other) = selected.iter().find(|o| task.conflicts(o).is_some()) {
                    return Err(format!("conflicts with selected {}", other.id));
                }
                if selected.len() >= limit {
                    return Err("wave limit".into());
                }
                if self.state.direct(&task.id) {
                    return Ok(());
                }
                let path = self.parent()?.join(&task.id);
                self.placement
                    .as_ref()
                    .map_err(Clone::clone)?
                    .check(&path, self.trees)?;
                Ok(())
            };
            match check() {
                Ok(()) => selected.push(task),
                Err(e) => {
                    waiting.insert(task.id.clone(), e);
                }
            }
        }
        (selected, waiting)
    }

    fn task_health(&self, task: &Task) -> std::result::Result<(), TaskHealth> {
        let p = self.state.progress(&task.id)?;
        if let Some(integrated) = &p.integrated {
            return Ok(self.repo.ancestor(integrated, &self.head)?);
        }
        if let Some(child) = &p.child {
            let n = self.graph.node(child)?;
            crate::graph::contract(&self.state, &n.state)?;
            if matches!(n.state.phase(), "aborted" | "paused") {
                return Err(format!("child {child} is {}", n.state.phase()).into());
            }
            return Ok(self.check_parked(task)?);
        }
        let Some(base) = &p.base else {
            if self.heads.contains_key(&task.id) || self.checkout(&task.id).is_some() {
                return Err("unclaimed task branch or checkout".to_owned().into());
            }
            return Ok(());
        };
        self.repo.ancestor(base, &self.head)?;
        self.graph.check_scope(&self.state, task)?;
        session::task_gates(self.repo, task, &self.head)?;
        if self.state.direct(&task.id) {
            let revision = session::direct_revision(self.repo, &self.state, &task.id, &self.head)?;
            if revision != *base {
                session::delta(self.repo, &self.state, &task.id, base, &revision)?;
            }
            if p.revision.as_ref().is_some_and(|r| r != &revision) {
                return Err(TaskHealth::Moved);
            }
            return Ok(self.check_dispatcher()?);
        }
        let Some(head) = self.heads.get(&task.id) else {
            return Err(TaskHealth::Unbranched);
        };
        if head != base {
            self.repo.delta(base, head, task)?;
        }
        if let Some(tree) = self.checkout(&task.id) {
            let checkout = placement::registered(self.repo, tree)?;
            if tree.revision.as_ref() != Some(head) || checkout.rev("HEAD")? != *head {
                return Err("task checkout and branch disagree".to_owned().into());
            }
            checkout.check_changes(Some(task))?;
        } else if p.revision.is_none() || p.changes.is_some() {
            return Err(TaskHealth::Detached);
        }
        if p.revision.as_ref().is_some_and(|r| r != head) {
            return Err(TaskHealth::Moved);
        }
        Ok(())
    }

    fn dispatch(
        mut self,
        by: Option<String>,
        only: Option<String>,
        limit: Option<u16>,
        apply: bool,
        json: bool,
    ) -> Result<()> {
        self.active()?;
        if let Some(name) = &only {
            self.state.plan.task(name)?;
        }
        if let Some(actor) = &by {
            model::id(actor)?;
        } else if apply {
            return Err("dispatch --apply requires --by".into());
        }
        let (tasks, unavailable) = self.select(
            only.as_deref(),
            limit.map(usize::from).unwrap_or(usize::MAX),
            &[],
        );
        if tasks.is_empty() && apply {
            return Err(only
                .as_ref()
                .and_then(|id| unavailable.get(id))
                .cloned()
                .unwrap_or_else(|| "no disjoint tasks ready; see forge next".into()));
        }
        let ids: Vec<_> = tasks.into_iter().map(|t| t.id.clone()).collect();
        let rows = self.dispatch_ids(&ids, by.as_deref(), apply)?;
        let mut text = String::new();
        for row in &rows {
            text.push_str(&format!(
                "{}\t{}\t{}\n",
                row["task"].as_str().unwrap_or_default(),
                row["branch"].as_str().unwrap_or_default(),
                row["path"].as_str().unwrap_or_default()
            ));
        }
        if apply {
            text.push_str("Commit the dispatcher events before handing off.");
        }
        emit(
            json,
            json!({"session":self.state.session,"revision":self.head,"applied":apply,"by":by,"tasks":rows,"unavailable":unavailable,"commit_required":apply}),
            text,
        );
        Ok(())
    }

    fn dispatch_ids(
        &mut self,
        ids: &[String],
        by: Option<&str>,
        apply: bool,
    ) -> Result<Vec<serde_json::Value>> {
        let direct = ids.first().is_some_and(|id| self.state.direct(id));
        let parent = if direct || ids.is_empty() {
            self.repo.root.clone()
        } else {
            self.parent()?
        };
        let mut rows = vec![];
        if apply {
            self.check_dispatcher()?;
            if !direct {
                Placement::inspect(self.repo, self.trees)?.prepare(&parent)?;
            }
        }
        for task in ids {
            let (path, name) = if direct {
                (parent.clone(), self.repo.branch.clone())
            } else {
                (parent.join(task), branch(&self.state.session, task))
            };
            if apply {
                if self.repo.rev("HEAD")? != self.head {
                    return Err("dispatcher moved; reconcile claims".into());
                }
                let action = Action::Claimed {
                    task: task.clone(),
                    by: by.ok_or("missing --by")?.into(),
                    base: self.head.clone(),
                };
                session::record(self.repo, &mut self.state, action)
                    .map_err(|e| format!("{task}: {e}; reconcile before retrying"))?;
                if !direct {
                    self.repo
                        .create_worktree(&name, &path, &self.head)
                        .map_err(|e| {
                            format!("{task} claimed; worktree failed: {e}; run forge reconcile")
                        })?;
                }
            }
            rows.push(json!({"session":self.state.session,"task":task,"branch":name,"path":path,"base":self.head}));
        }
        Ok(rows)
    }

    fn integrate(
        &self,
        task: &str,
        pin: Option<String>,
        apply: bool,
    ) -> Result<(serde_json::Value, String)> {
        self.active()?;
        let spec = self.state.plan.task(task)?;
        let progress = self.state.progress(task)?;
        if let Some(child) = &progress.child {
            return self.accept(spec, child, pin, apply);
        }
        progress.integrable(spec)?;
        self.task_health(spec)?;
        let (revision, files) = session::submission(self.repo, &self.state, task)?;
        if progress.revision.as_ref() != Some(&revision)
            || pin.as_ref().is_some_and(|p| p != &revision)
            || (apply && pin.is_none())
        {
            return Err("submitted revision mismatch".into());
        }
        let already = self.repo.ancestor(&revision, &self.head).is_ok();
        let tree = if already {
            self.repo.integrated(&revision, &files, &self.head)?;
            self.repo
                .run(&["rev-parse", "HEAD^{tree}"])?
                .trim()
                .to_owned()
        } else {
            self.repo.merge_preview(&self.head, &revision, &files)?
        };
        let id = &self.state.session;
        if apply && !already {
            self.check_dispatcher()?;
            if self.repo.rev(&format!("refs/heads/{}", branch(id, task)))? != revision {
                return Err("task moved after preflight".into());
            }
            self.repo.run(&[
                "merge",
                "--no-ff",
                "--no-edit",
                "-m",
                &format!("chore: integrate reviewed task (forge: {id}/{task})"),
                &revision,
            ])?;
            if self.repo.run(&["rev-parse", "HEAD^{tree}"])?.trim() != tree {
                return Err(
                    "merge tree differs from preview; inspect dispatcher before completion".into(),
                );
            }
            self.repo
                .integrated(&revision, &files, &self.repo.rev("HEAD")?)?;
        }
        let integrated = already || apply;
        let next = if integrated {
            "complete"
        } else {
            "integrate --apply"
        };
        Ok((
            json!({"session":id,"task":task,"base":self.head,"revision":revision,"files":files,"tree":tree,"integrated":integrated,"head":self.repo.rev("HEAD")?,"next":next}),
            format!("{id}/{task} · {revision} · tree {tree} · next: {next}"),
        ))
    }

    fn retire(&self, apply: bool, json: bool) -> Result<()> {
        let batches = self.state.workflow.is_some();
        if !self.local
            || !(matches!(self.state.phase(), "complete" | "archived")
                || (batches && self.state.phase() == "active"))
        {
            return Err("requires a completed dispatcher checkout".into());
        }
        self.check_dispatcher()?;
        self.graph.require_committed(&self.state, &self.head)?;
        let place = self.placement.as_ref().map_err(Clone::clone)?;
        let root = place.root.join(&self.state.session);
        let mut moves = vec![];
        for (task, progress) in &self.state.tasks {
            if batches
                && (self.state.direct(task)
                    || self.state.plan.batch(task).is_none_or(|(_, batch)| {
                        batch
                            .tasks
                            .iter()
                            .any(|id| self.state.tasks[id].integrated.is_none())
                    }))
            {
                continue;
            }
            let Some(tree) = self.checkout(task) else {
                continue;
            };
            let old = Path::new(&tree.path);
            if old.starts_with(root.join("archived")) {
                continue;
            }
            let batch = old
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .ok_or("invalid batch")?;
            if batches
                && self
                    .state
                    .plan
                    .batch(task)
                    .is_none_or(|(index, _)| batch != format!("batch-{}", index + 1))
                || batch
                    .strip_prefix("batch-")
                    .is_none_or(|s| s.parse::<u64>().is_err())
                || root.join(batch).join(task) != old
                || tree.locked
                || tree.revision.as_ref()
                    != if progress.child.is_some() {
                        progress.base.as_ref()
                    } else {
                        progress.revision.as_ref()
                    }
            {
                return Err(format!(
                    "unmanaged, locked or changed checkout: {}",
                    tree.path
                ));
            }
            placement::registered(self.repo, tree)?.clean()?;
            let new = root.join("archived").join(batch).join(task);
            place.check(&new, self.trees)?;
            moves.push((old, new));
        }
        let mut text = String::new();
        for (old, new) in &moves {
            text.push_str(&format!("{} -> {}\n", old.display(), new.display()));
            if apply {
                place.prepare(new.parent().ok_or("missing parent")?)?;
                self.repo.check_destination(new)?;
                place.main()?.run(&[
                    "worktree",
                    "move",
                    "--",
                    old.to_str().ok_or("invalid path")?,
                    new.to_str().ok_or("invalid path")?,
                ])?;
            }
        }
        emit(
            json,
            json!({"session":self.state.session,"applied":apply,"moves":moves}),
            text,
        );
        Ok(())
    }

    fn gate(&self, json: bool) {
        let mut blockers = session::blockers(self.repo, &self.state, &self.head);
        blockers.extend(
            self.graph
                .check_parents(self.repo, &self.state, &self.head)
                .err(),
        );
        let mut task_blockers = BTreeMap::new();
        for task in &self.state.plan.tasks {
            if let Err(e) = session::task_gates(self.repo, task, &self.head) {
                task_blockers.insert(&task.id, e);
            }
        }
        let satisfied = blockers.is_empty() && task_blockers.is_empty();
        let text = if satisfied {
            "prerequisites satisfied".into()
        } else {
            blockers
                .iter()
                .chain(task_blockers.values())
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        };
        emit(
            json,
            json!({"session":self.state.session,"revision":self.head,"satisfied":satisfied,"gates":self.state.plan.gates,"blockers":blockers,"task_blockers":task_blockers}),
            text,
        );
    }

    fn reconcile(&self, json: bool) -> Result<()> {
        let mut findings = BTreeMap::new();
        for task in &self.state.plan.tasks {
            if let Err(e) = self.task_health(task) {
                findings.insert(task.id.clone(), e.to_string());
            }
        }
        for key in self.heads.keys() {
            if !self.state.tasks.contains_key(key) {
                findings.insert(key.clone(), "branch outside plan".into());
            }
        }
        let mut issues = self.blockers.clone();
        if let Err(e) = self.check_dispatcher() {
            issues.push(e.into());
        }
        let ok = issues.is_empty() && findings.is_empty();
        let mut text = issues.join("\n");
        for (task, reason) in &findings {
            text.push_str(&format!("\n{task}: {reason}"));
        }
        if ok {
            text = "consistent".into();
        }
        emit(
            json,
            json!({"session":self.state.session,"revision":self.head,"ok":ok,"issues":issues,"findings":findings}),
            text,
        );
        Ok(())
    }

    fn report(&self, json: bool) -> Result<()> {
        let s = &self.state;
        let mut text = format!(
            "# {}\n\n`{}` · {} · `{}`\n\nPlan `{}` · {} events\n",
            s.plan.title,
            s.session,
            s.phase(),
            self.head,
            s.digest,
            s.count
        );
        let mut issues = self.blockers.clone();
        if let Err(e) = self.check_dispatcher() {
            issues.push(e.into());
        }
        for reason in &issues {
            text.push_str(&format!("\n- Blocked: {reason}"));
        }
        let mut rows = vec![];
        for t in &s.plan.tasks {
            let p = s.progress(&t.id)?;
            let missing = p.missing(t);
            let delta = match (&p.base, &p.revision) {
                (Some(base), Some(rev)) if p.child.is_some() => Some(
                    self.repo
                        .changed(base, rev)?
                        .into_iter()
                        .filter(|path| t.owns.contains(path))
                        .collect(),
                ),
                (Some(base), Some(rev)) => Some(session::delta(self.repo, s, &t.id, base, rev)?),
                _ => None,
            };
            text.push_str(&format!("\n\n## {} · {} · {}\n", t.id, p.status(), t.title));
            for (name, values) in [
                ("Issues", &t.issues),
                ("Criteria", &t.criteria),
                ("Changed", delta.as_ref().unwrap_or(&t.owns)),
            ] {
                if !values.is_empty() {
                    let label = if name == "Changed" && delta.is_none() {
                        "Declared"
                    } else {
                        name
                    };
                    text.push_str(&format!("\n- {label}: {}", values.join(", ")));
                }
            }
            for (label, value) in [
                ("Owner", &p.owner),
                ("Child", &p.child),
                ("Submitted", &p.revision),
                ("Reviewer", &p.reviewer),
                ("Changes requested", &p.changes),
                ("Integrated", &p.integrated),
            ] {
                if let Some(value) = value {
                    text.push_str(&format!("\n- {label}: {value}"));
                }
            }
            for (name, check) in &p.checks {
                let outcome = if check.outcome == crate::events::Outcome::Pass {
                    "pass"
                } else {
                    "fail"
                };
                text.push_str(&format!("\n- {name}: {outcome} · `{}`", check.receipt));
            }
            if !missing.is_empty() {
                text.push_str(&format!("\n- Missing pass: {}", missing.join(", ")));
            }
            rows.push(json!({"id":t.id,"status":p.status(),"issues":t.issues,"criteria":t.criteria,"progress":p,"files":delta,"missing":missing}));
        }
        emit(
            json,
            json!({"session":s.session,"revision":self.head,"phase":s.phase(),"digest":s.digest,"blockers":issues,"tasks":rows,"markdown":text}),
            text,
        );
        Ok(())
    }

    fn action(
        &self,
        task: &Task,
        waiting: &BTreeMap<String, String>,
    ) -> Result<(&'static str, Option<String>)> {
        let p = self.state.progress(&task.id)?;
        if p.integrated.is_some() {
            return Ok(("done", None));
        }
        if self.state.phase() != "active" {
            return Ok(("wait", Some(self.state.phase().into())));
        }
        if p.owner.is_none() {
            return Ok(match waiting.get(&task.id) {
                Some(e) => ("wait", Some(e.clone())),
                None => ("dispatch", None),
            });
        }
        if let Some(child) = &p.child {
            return Ok(match self.task_health(task) {
                Err(e) => ("reconcile", Some(e.into())),
                Ok(()) if self.graph.node(child)?.state.acceptable_child() => {
                    ("integrate", Some(format!("completed child {child}")))
                }
                Ok(()) => ("wait", Some(format!("delegated to {child}"))),
            });
        }
        let head = self.heads.get(&task.id);
        if let Err(e) = self.task_health(task) {
            let action = match e {
                TaskHealth::Unbranched if p.revision.is_none() => "worktree",
                TaskHealth::Detached => "reattach",
                TaskHealth::Moved => "submit",
                TaskHealth::Dirty(_) if p.revision.is_none() || p.changes.is_some() => "implement",
                _ => "reconcile",
            };
            return Ok((action, Some(e.into())));
        }
        if p.changes.is_some() || p.revision.is_none() {
            return Ok((
                if self.state.direct(&task.id) || head == p.base.as_ref() || p.changes.is_some() {
                    "implement"
                } else {
                    "submit"
                },
                p.changes.clone(),
            ));
        }
        if self.state.workflow.is_some() {
            if p.checks
                .values()
                .any(|c| c.outcome == crate::events::Outcome::Fail)
            {
                return Ok(("implement", Some("failed verification".into())));
            }
            if self
                .state
                .awaiting_wave(&task.id, p.reviewer.is_some() && p.missing(task).is_empty())
            {
                return Ok(("wait", Some("waiting for parallel batch".into())));
            }
            if !p.missing(task).is_empty() {
                return Ok(("verify", None));
            }
        }
        if p.reviewer.is_none() {
            return Ok(("review", None));
        }
        if !p.missing(task).is_empty() {
            return Ok(("verify", None));
        }
        let rev = p.revision.as_deref().ok_or("missing submission")?;
        if self.repo.ancestor(rev, &self.head).is_ok() {
            let files = session::delta(
                self.repo,
                &self.state,
                &task.id,
                p.base.as_deref().ok_or("missing claim base")?,
                rev,
            )?;
            if let Err(e) = self.repo.integrated(rev, &files, &self.head) {
                return Ok(("reconcile", Some(e)));
            }
            return Ok(("complete", None));
        }
        Ok(("integrate", None))
    }

    fn next(
        &self,
        only: Option<String>,
        limit: usize,
        role: Option<Role>,
        handoff: bool,
        json: bool,
    ) -> Result<()> {
        let s = &self.state;
        if let Some(name) = &only {
            s.plan.task(name)?;
        }
        let mut blockers = self.blockers.clone();
        let dispatcher = self.dispatcher().map(|w| w.path.as_str());
        let dirty = self.check_dispatcher().err();
        let control = match s.phase() {
            "aborted" | "archived" => Some("report"),
            "paused" => Some("resume"),
            _ if !blockers.is_empty() => Some("resolve_blockers"),
            "draft" => Some("plan"),
            "awaiting_approval" => Some("approve"),
            "complete" if s.workflow.as_ref().is_some_and(|w| !w.handed_off) => Some("handoff"),
            "complete" => Some("archive"),
            _ => None,
        };
        let control = if let Some(e) = dirty {
            let control = match e {
                Unclean::Dirty(_) => "commit_or_reconcile",
                Unclean::Other(_) => "reconcile",
            };
            blockers.push(e.into());
            Some(control)
        } else {
            control
        };
        let (wave, waiting) = self.select(None, usize::MAX, &[]);
        let mut candidates: Vec<_> = s
            .plan
            .tasks
            .iter()
            .filter(|t| only.as_ref().is_none_or(|id| id == &t.id))
            .collect();
        candidates.sort_by_key(|t| {
            let p = &s.tasks[&t.id];
            if p.integrated.is_some() {
                3
            } else if p.owner.is_some() {
                0
            } else if waiting.contains_key(&t.id) {
                2
            } else {
                1
            }
        });
        let mut rows = vec![];
        let mut group = vec![];
        let mut text = format!("{} · {} · {}\n", s.session, s.phase(), self.head);
        if let Some(link) = &s.plan.parent {
            text.push_str(&format!(
                "  parent: {}/{} @ {}\n",
                link.session, link.task, link.base
            ));
        }
        for e in &blockers {
            text.push_str(&format!("  {e}\n"));
        }
        let mut budget = 0;
        // Inspection keeps working with a malformed file; packets say why
        // the articles are missing, and validation reports the file.
        let charter = crate::constitution::Constitution::at(self.repo, &self.head);
        for t in candidates.into_iter().take(limit) {
            let p = s.progress(&t.id)?;
            let (action, why) = if control.is_some() {
                ("wait", None)
            } else {
                self.action(t, &waiting)?
            };
            let inferred = match action {
                "implement" | "submit" => Some("implementer"),
                "review" => Some("reviewer"),
                _ => None,
            };
            if let Some(wanted) = role {
                let allowed = match wanted {
                    Role::Implementer => inferred == Some("implementer"),
                    Role::Reviewer => inferred == Some("reviewer"),
                };
                if !allowed {
                    return Err(format!(
                        "requested handoff unavailable: {}",
                        control.unwrap_or(action)
                    ));
                }
            }
            let worktree = self.checkout(&t.id).map(|w| w.path.as_str());
            let proposed = if matches!(action, "dispatch" | "worktree" | "reattach") {
                if s.direct(&t.id) {
                    dispatcher.map(PathBuf::from)
                } else {
                    Some(self.parent()?.join(&t.id))
                }
            } else {
                None
            };
            let missing = p.missing(t);
            let mut row = json!({"action":action,"reason":why,"role":inferred,"task":t,"status":p.status(),"owner":p.owner,"base":p.base,"revision":p.revision,"head":self.heads.get(&t.id),"branch":branch(&s.session,&t.id),"worktree":worktree,"proposed_path":proposed,"reviewer":p.reviewer,"changes":p.changes,"checks":p.checks,"missing":missing});
            if s.direct(&t.id) {
                row["branch"] = json!(format!("forge/{}/session", s.session));
                row["head"] = json!(self.head);
            }
            if inferred == Some("reviewer") {
                if s.cross_family() {
                    row["review_policy"] = json!("cross-family");
                }
                if let Some(family) = &p.family {
                    row["family"] = json!(family);
                }
            }
            if let Some((_, batch)) = s.plan.batch(&t.id) {
                row["batch"] = json!(batch.id);
                row["strategy"] = json!(batch.strategy);
            }
            if inferred.is_some() {
                match &charter {
                    Ok(Some(c)) => {
                        if let Some(articles) = crate::constitution::packet(c, &s.plan, &t.owns) {
                            row["constitution"] = articles;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => row["constitution_error"] = json!(e),
                }
            }
            if let Some(child) = &p.child {
                row["child"] = json!(child);
                row["branch"] = json!(format!("forge/{child}/session"));
                row["head"] = json!(self.graph.nodes.get(child).map(|n| &n.head));
                row["worktree"] = json!(
                    self.graph
                        .nodes
                        .get(child)
                        .and_then(|n| n.checkout.as_ref())
                        .map(|r| &r.root)
                );
            }
            if handoff {
                if let Some(link) = &s.plan.parent {
                    let parent = self.graph.node(&link.session)?;
                    row["parent_contract"] = json!(parent.state.plan.task(&link.task)?);
                }
                row["instructions"] = json!(match inferred {
                    Some("implementer") if s.workflow.is_some() =>
                        "Work in the assigned checkout only. Leave owned edits uncommitted and return implemented to forge execute.",
                    Some("implementer") =>
                        "Work in the assigned checkout only. Edit only owned files. Commit changes there; submit from the dispatcher.",
                    Some("reviewer") =>
                        "Read the base-to-revision patch without editing. Record a decision for this revision as a distinct reviewer.",
                    _ if action == "verify" && s.workflow.is_some() =>
                        "Use the verify request from forge execute. If it names checks_file, preview forge checks for this task and run the reviewed selection on the designated host.",
                    _ => "No worker handoff authorized; follow the dispatcher action.",
                });
                // Only a handoff asks providers: `next` is polled often and
                // stays fast and free of side effects.
                if let Some(role) = inferred {
                    self.deliver(t, role, &mut row);
                }
            }
            budget += row.to_string().len();
            if !handoff && budget > 10 * 1024 {
                if rows.is_empty() {
                    return Err(format!(
                        "task too large; use forge handoff {} {}",
                        s.session, t.id
                    ));
                }
                break;
            }
            if action == "dispatch" && wave.iter().any(|q| q.id == t.id) {
                group.push(t.id.as_str());
            }
            text.push_str(&format!(
                "{} · {action} · {}{}\n",
                t.id,
                t.title,
                why.map(|e| format!(" · {e}")).unwrap_or_default()
            ));
            if only.is_some() {
                text.push_str(&format!(
                    "  owns: {}\n  missing: {}\n",
                    t.owns.join(", "),
                    missing.join(", ")
                ));
                if let Some(path) = worktree {
                    text.push_str(&format!("  checkout: {path}\n"));
                }
                if let Some(base) = &p.base {
                    text.push_str(&format!("  base: {base}\n"));
                }
                if let Some(rev) = &p.revision {
                    text.push_str(&format!("  revision: {rev}\n"));
                }
            }
            rows.push(row);
        }
        let action = control
            .or_else(|| {
                rows.iter()
                    .filter_map(|row| row["action"].as_str())
                    .find(|a| *a != "wait" && *a != "done")
            })
            .unwrap_or("wait");
        let source=s.plan.migration.as_ref().map(|m|json!({"session":m.source,"revision":m.revision,"path":format!("{}/plan.md",session::prefix(&m.source))}));
        text.push_str(&format!("next: {action}"));
        let output = json!({"session":s.session,"title":s.plan.title,"revision":self.head,"phase":s.phase(),"action":action,"dispatcher":dispatcher,
            "digest":s.digest,"hold":s.plan.hold,"blockers":blockers,"gates":s.plan.gates,"source":source,"parent":s.plan.parent,
            "approved_by":s.approved_by,"events":s.count,"tasks":rows,"parallel":group,"omitted":s.plan.tasks.len()-rows.len()});
        emit(json, output, text);
        Ok(())
    }

    /// Add provider notes to the handoff row of `task` for `role`, outside
    /// any hash, trimmed to the budget at the dispatcher revision, and log
    /// the delivery before the row is printed. Never fails.
    fn deliver(&self, task: &Task, role: &str, row: &mut serde_json::Value) {
        let round = self.state.round(&task.id);
        let task = TaskRef {
            session: self.state.session.clone(),
            task: task.id.clone(),
            role: role.into(),
            owns: task.owns.clone(),
        };
        let collected = plugins::collect(
            self.repo,
            &self.head,
            Purpose::Handoff,
            std::slice::from_ref(&task),
        );
        if !collected.is_empty() {
            let limit = PacketBudget::at(self.repo, &self.head).0;
            let delivery = collected.delivery(&task.key(), limit);
            delivery.attach(row);
            plugins::log(
                || self.placement.as_ref().map_err(Clone::clone),
                &collected,
                &[Emitted {
                    task: &task,
                    round,
                    request_id: None,
                    delivery: &delivery,
                }],
            );
        }
    }
}
