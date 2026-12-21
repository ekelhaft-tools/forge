//! A delegated result is a pinned dispatcher commit, not a synthetic task
//! branch. Prove its leaves and workflow metadata before merging it.
use super::{Action, Repo, Result, Snapshot, State, Task, json, placement, session};
use crate::{
    git::{Blobs, PLAN_LIMIT},
    graph,
};
use std::collections::BTreeMap;

impl Snapshot<'_> {
    pub(super) fn check_parked(&self, task: &Task) -> Result<()> {
        let p = self.state.progress(&task.id)?;
        if self
            .heads
            .get(&task.id)
            .is_some_and(|head| Some(head) != p.base.as_ref())
        {
            return Err("delegated task branch has moved; reconcile".into());
        }
        if let Some(tree) = self.checkout(&task.id) {
            placement::registered(self.repo, tree)?.clean()?;
        }
        Ok(())
    }

    pub(super) fn accept(
        &self,
        task: &Task,
        child: &str,
        pin: Option<String>,
        apply: bool,
    ) -> Result<(serde_json::Value, String)> {
        let p = self.state.progress(&task.id)?;
        if p.status() != "delegated" {
            return Err("delegation already closed".into());
        }
        self.check_parked(task)?;
        self.graph.check_scope(&self.state, task)?;
        session::task_gates(self.repo, task, &self.head)?;
        let n = self.graph.node(child)?;
        let rev = &n.head;
        if pin.as_ref().is_some_and(|r| r != rev) || (apply && pin.is_none()) {
            return Err("child revision mismatch; preview again".into());
        }
        if let Some(checkout) = &n.checkout {
            checkout.clean()?;
        }
        self.graph.check_parents(self.repo, &n.state, rev)?;
        session::require_gates(self.repo, &n.state, rev)?;
        let files = prove(self.repo, &self.state, task, &n.state, rev, 1)?;
        let tip = n.state.last.as_ref().ok_or("missing child event tip")?;
        let already = self.repo.ancestor(rev, &self.head).is_ok();
        let tree = if already {
            self.repo.integrated(rev, &files, &self.head)?;
            self.repo
                .run(&["rev-parse", "HEAD^{tree}"])?
                .trim()
                .to_owned()
        } else {
            self.repo.merge_preview(&self.head, rev, &files)?
        };
        if apply {
            self.check_dispatcher()?;
            if self
                .repo
                .rev(&format!("refs/heads/forge/{child}/session"))?
                != *rev
            {
                return Err("child moved after preview".into());
            }
            if !already {
                self.repo.run(&[
                    "merge",
                    "--no-ff",
                    "--no-edit",
                    "-m",
                    &format!(
                        "chore: integrate verified child {child} (forge: {}/{})",
                        self.state.session, task.id
                    ),
                    rev,
                ])?;
            }
            let integrated = self.repo.rev("HEAD")?;
            if self.repo.run(&["rev-parse", "HEAD^{tree}"])?.trim() != tree {
                return Err("child merge differs from preview; reconcile".into());
            }
            self.repo.integrated(rev, &files, &integrated)?;
            session::record(
                self.repo,
                &mut self.state.clone(),
                Action::Accepted {
                    task: task.id.clone(),
                    child: child.into(),
                    revision: rev.clone(),
                    digest: n.state.digest.clone(),
                    tip: tip.clone(),
                    integrated,
                },
            )
            .map_err(|e| {
                format!("merged child but acceptance pending: {e}; reconcile before retrying")
            })?;
        }
        let changes: Vec<_> = files
            .iter()
            .filter(|path| task.owns.contains(path))
            .collect();
        let next = if apply {
            "commit acceptance event"
        } else {
            "integrate --revision <child-head> --apply"
        };
        Ok((
            json!({"session":self.state.session,"task":task.id,"child":child,"revision":rev,
            "digest":n.state.digest,"tip":tip,"tree":tree,"files":changes,"integrated":already||apply,
            "accepted":apply,"commit_required":apply,"next":next}),
            format!("{child} · {rev} · {tree} · {next}"),
        ))
    }
}

fn prove(
    repo: &Repo,
    parent: &State,
    task: &Task,
    state: &State,
    rev: &str,
    depth: usize,
) -> Result<Vec<String>> {
    if depth > graph::MAX_DEPTH {
        return Err("child proof depth exceeded".into());
    }
    graph::contract(parent, state)?;
    if !state.acceptable_child() {
        return Err(format!("child {} is not complete", state.session));
    }
    let link = state
        .plan
        .parent
        .as_ref()
        .ok_or("missing parent contract")?;
    if link.task != task.id {
        return Err("wrong parent task".into());
    }
    let prefix = session::prefix(&state.session);
    if !repo
        .run(&["ls-tree", "--name-only", &link.base, "--", &prefix])?
        .is_empty()
    {
        return Err("child metadata existed before delegation".into());
    }
    let mut latest = BTreeMap::<String, (&str, &str)>::new();
    for sub in &state.plan.tasks {
        let p = state.progress(&sub.id)?;
        let base = p.base.as_deref().ok_or("missing leaf base")?;
        let submitted = p.revision.as_deref().ok_or("missing leaf revision")?;
        let integrated = p.integrated.as_deref().ok_or("missing integration")?;
        repo.ancestor(&link.base, base)?;
        repo.ancestor(integrated, rev)?;
        let files = if let Some(name) = &p.child {
            let proof = p.accepted.as_ref().ok_or("missing child acceptance")?;
            let mut blobs = Blobs::open(&repo.root)?;
            let raw = blobs.read(
                submitted,
                &format!("{}/plan.toml", session::prefix(name)),
                PLAN_LIMIT,
            )?;
            let nested = match raw {
                Some(raw) => session::committed(repo, &mut blobs, name, submitted, &raw)?,
                None => crate::workflow::committed(repo, &mut blobs, name, submitted)?
                    .ok_or("missing pinned child plan")?,
            };
            if nested.digest != proof.digest || nested.last.as_ref() != Some(&proof.tip) {
                return Err("child proof mismatch".into());
            }
            prove(repo, state, sub, &nested, submitted, depth + 1)?
        } else {
            if p.reviewer.is_none() || !p.missing(sub).is_empty() {
                return Err(format!("{}: missing review or required evidence", sub.id));
            }
            session::delta(repo, state, &sub.id, base, submitted)?
        };
        repo.integrated(submitted, &files, integrated)?;
        for path in files {
            if let Some((prior, _)) = latest.get(&path) {
                if repo.ancestor(integrated, prior).is_ok() {
                    continue;
                }
                repo.ancestor(prior, integrated)
                    .map_err(|_| format!("unordered child writes: {path}"))?;
            }
            latest.insert(path, (integrated, submitted));
        }
    }
    // Detect drift after completion even when a manual revert erases a file
    // from the net diff. Overlaps use integration order, not declaration order.
    let mut by_revision = BTreeMap::<&str, Vec<String>>::new();
    for (path, (_, submitted)) in &latest {
        by_revision.entry(submitted).or_default().push(path.clone());
    }
    for (submitted, paths) in by_revision {
        repo.integrated(submitted, &paths, rev)?;
    }
    let files = repo.changed(&link.base, rev)?;
    let mut blobs = Blobs::open(&repo.root)?;
    for path in &files {
        if path == &format!("{prefix}/plan.toml")
            || path.starts_with(&format!("{prefix}/events/"))
            || (state.workflow.is_some() && crate::workflow::metadata(&prefix, path))
            || crate::workflow::pinned_attachment(&mut blobs, state, rev, path)?
        {
            continue;
        }
        if !latest.contains_key(path) || (!path.starts_with(".forge/") && !task.owns.contains(path))
        {
            return Err(format!("unreviewed child path: {path}"));
        }
    }
    if !files.iter().any(|path| task.owns.contains(path)) {
        return Err("empty delegated result".into());
    }
    Ok(files)
}
