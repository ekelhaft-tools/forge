use super::{Graph, MAX_DEPTH};
use crate::{
    Command, Result, context,
    git::{self, Repo},
    model,
    session::emit,
};
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Serialize)]
struct Totals {
    sessions: usize,
    delegated: usize,
    accepted: usize,
    leaves: usize,
    statuses: BTreeMap<String, usize>,
    unresolved: usize,
    longest_chain: usize,
    submissions: usize,
    reviews: usize,
    change_requests: usize,
    checks: usize,
    failed_checks: usize,
}

impl Totals {
    fn add(&mut self, other: &Self) {
        self.sessions += other.sessions;
        self.delegated += other.delegated;
        self.accepted += other.accepted;
        self.leaves += other.leaves;
        for (k, v) in &other.statuses {
            *self.statuses.entry(k.clone()).or_default() += v;
        }
        self.unresolved += other.unresolved;
        self.longest_chain = self.longest_chain.max(other.longest_chain);
        self.submissions += other.submissions;
        self.reviews += other.reviews;
        self.change_requests += other.change_requests;
        self.checks += other.checks;
        self.failed_checks += other.failed_checks;
    }
}

impl Graph {
    /// Stable preorder. Never infer delegation from a name, directory or
    /// textual reference; the parent event and child contract must agree.
    pub fn order(&self, root: Option<&str>) -> Result<Vec<(String, usize)>> {
        let mut stack = vec![];
        if let Some(id) = root {
            model::id(id)?;
            self.node(id)?;
            stack.push((id.to_owned(), 0));
        } else {
            for (id, n) in self.nodes.iter().rev() {
                if n.state.plan.parent.is_none() {
                    stack.push((id.clone(), 0));
                }
            }
        }
        let mut seen = BTreeSet::new();
        let mut order = vec![];
        while let Some((id, level)) = stack.pop() {
            if level > MAX_DEPTH || !seen.insert(id.clone()) {
                return Err("duplicate or cyclic delegation".into());
            }
            let state = &self.node(&id)?.state;
            self.lineage(state)?;
            for task in state.plan.tasks.iter().rev() {
                if let Some(child) = &state.progress(&task.id)?.child
                    && self.nodes.contains_key(child)
                {
                    stack.push((child.clone(), level + 1));
                }
            }
            order.push((id, level));
        }
        if root.is_none() && seen.len() != self.nodes.len() {
            return Err("orphaned or cyclic session hierarchy".into());
        }
        Ok(order)
    }

    fn summarize(&self, order: &[(String, usize)]) -> Result<BTreeMap<String, (Totals, String)>> {
        let mut results = BTreeMap::<String, (Totals, String)>::new();
        for (id, _) in order.iter().rev() {
            let n = self.node(id)?;
            let state = &n.state;
            let m = &state.metrics;
            let mut total = Totals {
                sessions: 1,
                submissions: m.submissions,
                reviews: m.reviews,
                change_requests: m.change_requests,
                checks: m.checks,
                failed_checks: m.failed_checks,
                ..Totals::default()
            };
            let mut hashes = vec![];
            let mut weights = BTreeMap::new();
            for task in &state.plan.tasks {
                let p = state.progress(&task.id)?;
                if let Some(child) = &p.child {
                    total.delegated += 1;
                    total.accepted += usize::from(p.integrated.is_some());
                    if let Some((sub, hash)) = results.get(child) {
                        total.add(sub);
                        weights.insert(task.id.clone(), sub.longest_chain);
                        hashes.push((child, hash.clone()));
                    } else {
                        total.unresolved += 1;
                        weights.insert(task.id.clone(), 0);
                        hashes.push((child, "missing".into()));
                    }
                } else {
                    total.leaves += 1;
                    *total.statuses.entry(p.status().into()).or_default() += 1;
                }
            }
            total.longest_chain = model::longest_chain(&state.plan.tasks, &weights)?;
            let bytes = serde_json::to_vec(&(
                "forge-tree-v1",
                id,
                &n.head,
                &state.digest,
                &state.last,
                hashes,
            ))
            .map_err(|e| e.to_string())?;
            results.insert(
                id.clone(),
                (total, blake3::hash(&bytes).to_hex().to_string()),
            );
        }
        Ok(results)
    }
}

pub fn projection(repo: &Repo, cmd: Command, json: bool) -> Result<()> {
    let mut prices = None;
    let (kind, id, depth, limit, since, known) = match cmd {
        Command::Tree {
            session,
            depth,
            since,
            known,
        } => (
            "tree",
            session,
            usize::from(depth),
            usize::MAX,
            since,
            known,
        ),
        Command::Analytics {
            session,
            prices: file,
            ..
        } => {
            prices = file
                .as_deref()
                .map(crate::usage::Prices::load)
                .transpose()?;
            ("analytics", session, 0, 0, None, vec![])
        }
        Command::Context {
            session,
            limit,
            since,
            known,
            ..
        } => ("context", session, 1, usize::from(limit), since, known),
        _ => return Err("unsupported projection".into()),
    };
    let id = id.or_else(|| git::branch_session(&repo.branch).map(|p| p.0.to_owned()));
    let known: BTreeSet<_> = known.into_iter().collect();
    for hash in &known {
        blake3::Hash::from_hex(hash).map_err(|_| "invalid subtree hash")?;
    }
    // This projection intentionally ignores uncommitted dispatcher events.
    let graph = Graph::load(repo, &Repo::refs(&repo.root)?, &[])?;
    let order = graph.order(id.as_deref())?;
    let summaries = graph.summarize(&order)?;
    let mut total = Totals::default();
    let mut roots = vec![];
    for (name, level) in &order {
        if *level == 0 {
            let (summary, hash) = &summaries[name];
            total.add(summary);
            roots.push((name, hash));
        }
    }
    // A selected child's execution also depends on stops above its own tree.
    let mut ancestors = vec![];
    if let Some(name) = &id {
        for link in graph.lineage(&graph.node(name)?.state)? {
            let parent = graph.node(&link.session)?;
            ancestors.push(
                json!({"session":link.session,"task":link.task,"phase":parent.state.phase()}),
            );
        }
    }
    let inputs = serde_json::to_vec(&(kind, &id, depth, limit, &known, roots, &ancestors))
        .map_err(|e| e.to_string())?;
    let cursor = blake3::hash(&inputs).to_hex().to_string();
    if let Some(previous) = since {
        blake3::Hash::from_hex(&previous).map_err(|_| "invalid hierarchy cursor")?;
        if previous == cursor {
            emit(
                json,
                json!({"session":id,"unchanged":true,"cursor":cursor}),
                "unchanged".into(),
            );
            return Ok(());
        }
    }
    let mut rows = vec![];
    let mut text = format!(
        "{} sessions · {} leaves {:?} · {} accepted / {} delegated · {} unresolved · longest chain {}",
        total.sessions,
        total.leaves,
        total.statuses,
        total.accepted,
        total.delegated,
        total.unresolved,
        total.longest_chain
    );
    // The sections only analytics has: reported usage and provider deliveries.
    let mut sections = None;
    if kind == "analytics" {
        text.push_str(&format!(
            "\n{} change requests / {} reviews · {} failures / {} checks",
            total.change_requests, total.reviews, total.failed_checks, total.checks
        ));
        let mut ledgers = vec![];
        let mut deliveries = crate::plugins::Deliveries::default();
        for (name, _) in &order {
            let state = &graph.node(name)?.state;
            ledgers.push((name.as_str(), &state.usage));
            context::add_deliveries(&mut deliveries, state.deliveries.clone());
        }
        let (usage, summary) = crate::usage::summarize(&ledgers, prices.as_ref());
        text.push_str(&format!(
            "\n{summary}\n{}",
            context::deliveries_text(&deliveries)
        ));
        sections = Some((usage, deliveries));
    }
    let mut bytes = serde_json::to_vec(&ancestors)
        .map_err(|e| e.to_string())?
        .len();
    let mut skip_level = None;
    let mut unchanged = 0;
    for (name, level) in &order {
        if skip_level.is_some_and(|d| *level > d) {
            continue;
        }
        skip_level = None;
        if known.contains(&summaries[name].1) {
            skip_level = Some(*level);
            unchanged += 1;
            continue;
        }
        if *level > depth || rows.len() >= limit {
            continue;
        }
        let node = graph.node(name)?;
        let s = &node.state;
        let (sub, hash) = &summaries[name];
        let missing: Vec<_> = s
            .tasks
            .values()
            .filter_map(|p| p.child.as_ref())
            .filter(|child| !graph.nodes.contains_key(*child))
            .take(8)
            .collect();
        let row = json!({"session":name,"depth":level,"parent":s.plan.parent,"phase":s.phase(),
            "revision":node.head,"hash":hash,"leaves":sub.leaves,"statuses":sub.statuses,
            "unresolved":sub.unresolved,"missing_children":missing});
        bytes += row.to_string().len();
        if kind == "context" && bytes > 10 * 1024 {
            break;
        }
        let prefix = s
            .plan
            .parent
            .as_ref()
            .map(|p| format!("{} → ", p.task))
            .unwrap_or_default();
        text.push_str(&format!(
            "\n{}{prefix}{name} · {} · {} leaves · {}",
            "  ".repeat(*level),
            s.phase(),
            sub.leaves,
            &hash[..12]
        ));
        for child in missing {
            text.push_str(&format!(
                "\n{}  {child} · missing committed draft",
                "  ".repeat(*level)
            ));
        }
        rows.push(row);
    }
    let mut value = json!({"scope":"local_committed_native","session":id,"cursor":cursor,
    "ancestors":ancestors,"unchanged_subtrees":unchanged,"totals":total,"omitted":order.len()-rows.len(),"sessions":rows});
    if let Some((usage, deliveries)) = sections {
        value["usage"] = usage;
        value["context"] = json!(deliveries);
    }
    emit(json, value, text);
    Ok(())
}
