//! Committed local dispatchers form the execution graph. Uncommitted events
//! can reserve additional paths or stop work, never grant new permissions.
mod projection;
mod split;
pub use projection::projection;
pub use split::{SessionCommand, SplitOptions, delegate, session_command, split};

use crate::{
    Result,
    events::State,
    git::{Blobs, PLAN_LIMIT, Repo, Worktree},
    model::{self, Parent, Task},
    placement, session,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_DEPTH: usize = 32;

pub struct Node {
    pub head: String,
    pub state: State,
    pub checkout: Option<Repo>,
}

#[derive(Default)]
pub struct Graph {
    pub nodes: BTreeMap<String, Node>,
    // Include both sides of any uncommitted transition. In particular a
    // release in another worktree is not effective until committed.
    reservations: BTreeMap<(String, String), Task>,
    incoming: BTreeMap<String, (String, String)>,
    pending: BTreeSet<String>,
}

impl Graph {
    pub fn open(repo: &Repo) -> Result<Self> {
        let refs = Repo::refs(&repo.root)?;
        Self::load(repo, &refs, &repo.worktrees(&refs)?)
    }

    pub fn load(repo: &Repo, refs: &BTreeMap<String, String>, trees: &[Worktree]) -> Result<Self> {
        let mut graph = Self::default();
        let mut blobs = Blobs::open(&repo.root)?;
        for (id, head) in refs {
            if model::id(id).is_err() {
                continue;
            }
            let path = format!("{}/plan.toml", session::prefix(id));
            let state = match blobs.read(head, &path, PLAN_LIMIT)? {
                Some(raw) => session::committed(repo, &mut blobs, id, head, &raw)
                    .map_err(|e| format!("{id}: cannot establish repository ownership: {e}"))?,
                None => match crate::workflow::committed(repo, &mut blobs, id, head)? {
                    Some(state) => state,
                    None => continue,
                },
            };
            graph.reserve(&state)?;
            let checkout = trees
                .iter()
                .find(|t| t.session.as_ref() == Some(id) && t.role == "session")
                .map(|w| placement::registered(repo, w))
                .transpose()?;
            if let Some(dir) = &checkout
                && matches!(state.phase(), "active" | "paused")
            {
                let live = session::local(dir, id)
                    .map_err(|e| format!("{id}: reconcile dispatcher: {e}"))?;
                if live.last != state.last {
                    graph.pending.insert(id.clone());
                    graph.reserve(&live)?;
                }
            }
            graph.nodes.insert(
                id.clone(),
                Node {
                    head: head.clone(),
                    state,
                    checkout,
                },
            );
        }
        Ok(graph)
    }

    fn reserve(&mut self, s: &State) -> Result<()> {
        for t in &s.plan.tasks {
            let p = s.progress(&t.id)?;
            let key = (s.session.clone(), t.id.clone());
            if let Some(child) = &p.child
                && self
                    .incoming
                    .insert(child.clone(), key.clone())
                    .is_some_and(|prior| prior != key)
            {
                return Err(format!("multiple delegations to {child}"));
            }
            if p.owner.is_some() && p.integrated.is_none() && s.aborted.is_none() {
                self.reservations.insert(key, t.clone());
            }
        }
        Ok(())
    }

    pub fn node(&self, id: &str) -> Result<&Node> {
        self.nodes
            .get(id)
            .ok_or_else(|| format!("{id}: missing committed native plan"))
    }

    /// Git status can omit ignored event files. Never start a managed
    /// operation from a local transition the other checkouts cannot replay.
    pub fn require_committed(&self, s: &State, head: &str) -> Result<()> {
        let n = self.node(&s.session)?;
        if n.head != head
            || n.state.digest != s.digest
            || n.state.last != s.last
            || self.pending.contains(&s.session)
        {
            return Err("uncommitted dispatcher records; reconcile before continuing".into());
        }
        Ok(())
    }

    /// Validate both sides of every edge, including the original parent
    /// plan identity. A child cannot widen or erase its contract in TOML.
    pub fn lineage<'a>(&'a self, mut state: &'a State) -> Result<Vec<&'a Parent>> {
        let mut links = vec![];
        let mut visited = BTreeSet::new();
        loop {
            if !visited.insert(&state.session) {
                return Err("delegation cycle".into());
            }
            let Some(link) = &state.plan.parent else {
                if self.incoming.contains_key(&state.session) {
                    return Err("missing parent contract".into());
                }
                return Ok(links);
            };
            if links.len() >= MAX_DEPTH {
                return Err("delegation depth exceeds 32".into());
            }
            let parent = &self.node(&link.session)?.state;
            contract(parent, state)?;
            links.push(link);
            state = parent;
        }
    }

    pub fn check_parents(&self, repo: &Repo, s: &State, head: &str) -> Result<()> {
        let mut child_head = head;
        for link in self.lineage(s)? {
            let parent = self.node(&link.session)?;
            repo.ancestor(&link.base, child_head)?;
            repo.ancestor(&link.base, &parent.head)?;
            // Completed children can still be archived after acceptance.
            if matches!(s.phase(), "complete" | "archived")
                && let Some(rev) = &parent.state.progress(&link.task)?.revision
            {
                repo.ancestor(rev, child_head)?;
                child_head = &parent.head;
                continue;
            }
            if parent.state.phase() != "active"
                || parent.state.progress(&link.task)?.integrated.is_some()
            {
                return Err(format!(
                    "parent {}/{} is {} or already accepted",
                    link.session,
                    link.task,
                    parent.state.phase()
                ));
            }
            if self.pending.contains(&link.session) {
                return Err(format!("parent {} has uncommitted events", link.session));
            }
            session::require_gates(repo, &parent.state, &parent.head)?;
            session::task_gates(repo, parent.state.plan.task(&link.task)?, &parent.head)?;
            child_head = &parent.head;
        }
        Ok(())
    }

    pub fn check_scope(&self, s: &State, t: &Task) -> Result<()> {
        let links = self.lineage(s)?;
        for ((id, key), other) in &self.reservations {
            if id == &s.session || links.iter().any(|l| &l.session == id && &l.task == key) {
                continue;
            }
            if let Some(path) = t.conflicts(other) {
                return Err(format!("{path} held by {id}/{key}"));
            }
        }
        Ok(())
    }
}

pub fn contract(parent: &State, child: &State) -> Result<()> {
    let link = child.plan.parent.as_ref().ok_or("missing child contract")?;
    let p = parent.progress(&link.task)?;
    if parent.workflow.is_some() != child.workflow.is_some()
        || link.session != parent.session
        || link.digest != parent.digest
        || Some(&link.base) != p.base.as_ref()
        || p.child.as_ref() != Some(&child.session)
    {
        return Err(format!(
            "{}: parent delegation mismatch; commit the parent event first",
            child.session
        ));
    }
    if parent.cross_family() && !child.cross_family() {
        return Err(format!(
            "{}: a delegated child must keep cross-family review",
            child.session
        ));
    }
    let task = parent.plan.task(&link.task)?;
    inherited(task, &child.plan)
}

pub(crate) fn inherited(task: &Task, plan: &model::Plan) -> Result<()> {
    for sub in &plan.tasks {
        for path in &sub.owns {
            if !task.owns.contains(path) {
                return Err(format!("{}: {path} outside delegated scope", sub.id));
            }
        }
        for check in &task.verify {
            if !sub.verify.contains(check) {
                return Err(format!("{}: missing inherited check {check}", sub.id));
            }
        }
    }
    for key in &task.issues {
        if !plan.tasks.iter().any(|t| t.issues.contains(key)) {
            return Err(format!("missing inherited issue {key}"));
        }
    }
    for criterion in &task.criteria {
        if !plan.criteria.contains(criterion) {
            return Err(format!("missing inherited criterion {criterion}"));
        }
    }
    Ok(())
}
