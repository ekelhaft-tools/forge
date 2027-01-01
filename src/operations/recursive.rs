//! One lock and one ordered preflight across the selected dispatcher forest.
use super::{Command, Graph, Repo, Result, Snapshot, Task, Worktree, emit, git, json, model};
use std::collections::BTreeMap;

pub(super) fn run(
    repo: &Repo,
    trees: &[Worktree],
    graph: &Graph,
    cmd: Command,
    json: bool,
) -> Result<()> {
    let (root, limit, next, apply, by) = match cmd {
        Command::Next { session, limit, .. } => (session, usize::from(limit), true, false, None),
        Command::Dispatch {
            session,
            limit,
            apply,
            by,
            ..
        } => (
            session,
            limit.map(usize::from).unwrap_or(usize::MAX),
            false,
            apply,
            by,
        ),
        _ => return Err("unsupported recursive command".into()),
    };
    if let Some(actor) = &by {
        model::id(actor)?;
    } else if apply {
        return Err("dispatch --apply requires --by".into());
    }
    let root = root.or_else(|| git::branch_session(&repo.branch).map(|p| p.0.to_owned()));
    let order = graph.order(root.as_deref())?;
    let mut blocked = BTreeMap::new();
    let mut selected = Vec::<(String, Task)>::new();
    let mut waves = vec![];
    let mut actions = vec![];
    for (name, _) in &order {
        let node = graph.node(name)?;
        let state = &node.state;
        if apply && state.workflow.is_some() {
            return Err("apply Markdown work with execute".into());
        }
        if matches!(state.phase(), "archived" | "aborted")
            || (state.phase() == "complete" && (!next || state.workflow.is_none()))
        {
            continue;
        }
        let Some(dispatcher) = &node.checkout else {
            blocked.insert(name, "dispatcher not checked out".to_string());
            continue;
        };
        let view = Snapshot::open(
            dispatcher,
            state.clone(),
            node.head.clone(),
            trees,
            true,
            graph,
        )?;
        if state.phase() == "complete" {
            let ready = view
                .check_dispatcher()
                .map_err(String::from)
                .and_then(|_| graph.require_committed(state, &node.head))
                .and_then(|_| {
                    if view.blockers.is_empty() {
                        Ok(())
                    } else {
                        Err(view.blockers.join("; "))
                    }
                });
            if let Err(e) = ready {
                blocked.insert(name, e);
            } else if actions.len() < limit {
                let action = if state.workflow.as_ref().is_some_and(|s| s.handed_off) {
                    "archive"
                } else {
                    "handoff"
                };
                actions.push(json!({"session":name,"task":null,"action":action,
                    "dispatcher":dispatcher.root,"revision":node.head}));
            }
            continue;
        }
        if let Err(e) = view.active() {
            blocked.insert(name, e);
            continue;
        }
        let (tasks, waiting) = view.select(None, limit.saturating_sub(selected.len()), &selected);
        if next {
            for task in &state.plan.tasks {
                if actions.len() >= limit {
                    break;
                }
                let p = state.progress(&task.id)?;
                if p.owner.is_some() && p.integrated.is_none() {
                    let (action, reason) = view.action(task, &waiting)?;
                    if action != "wait" {
                        let revision = p
                            .child
                            .as_ref()
                            .and_then(|k| graph.nodes.get(k))
                            .map(|n| &n.head)
                            .or(p.revision.as_ref());
                        actions.push(json!({"session":name,"task":task.id,"action":action,"reason":reason,
                            "dispatcher":dispatcher.root,"revision":revision,"child":p.child,"missing":p.missing(task)}));
                    }
                }
            }
        }
        for (task, reason) in waiting {
            if state.progress(&task)?.owner.is_none() && reason != "wave limit" {
                blocked
                    .entry(name)
                    .or_insert_with(|| format!("{task}: {reason}"));
            }
        }
        if !tasks.is_empty() {
            let ids: Vec<_> = tasks.iter().map(|t| t.id.clone()).collect();
            selected.extend(tasks.into_iter().map(|t| (name.clone(), t.clone())));
            waves.push((view, ids));
        }
    }
    if apply && waves.is_empty() {
        return Err(format!("no disjoint tasks ready: {blocked:?}"));
    }
    let mut rows = vec![];
    for (mut view, ids) in waves {
        rows.extend(view.dispatch_ids(&ids, by.as_deref(), apply).map_err(|e| {
            format!(
                "{}: {e}; reconcile affected dispatchers before retrying",
                view.state.session
            )
        })?);
    }
    let mut text = String::new();
    if next {
        let mut parallel = vec![];
        let mut packets = vec![];
        let mut budget = 0;
        let offered = rows.len();
        for (mut row, (_, task)) in rows.into_iter().zip(selected) {
            let name = row["session"].as_str().ok_or("missing session")?.to_owned();
            row["action"] = json!("dispatch");
            row["task"] = json!(task);
            row["parent"] = json!(graph.node(&name)?.state.plan.parent);
            row["dispatcher"] = json!(graph.node(&name)?.checkout.as_ref().map(|r| &r.root));
            budget += row.to_string().len();
            if budget > 6000 {
                if packets.is_empty() {
                    return Err(format!("use forge handoff {name} {}", task.id));
                }
                break;
            }
            let label = format!("{name}/{}", task.id);
            text.push_str(&format!("{label} · dispatch\n"));
            parallel.push(label);
            packets.push(row);
        }
        let action = if !parallel.is_empty() {
            "dispatch"
        } else if let Some(first) = actions.first() {
            first["action"].as_str().unwrap_or("inspect")
        } else if !blocked.is_empty() {
            "resolve_blockers"
        } else {
            "report"
        };
        let mut result = json!({"session":root,"recursive":true,"action":action,"parallel":parallel,"tasks":packets,
            "actions":actions,"blockers":blocked,"sessions":order.len(),"omitted":0});
        // Keep complete records; callers can drill into a single session.
        let mut omitted = offered - packets.len();
        while result.to_string().len() > 12 * 1024 - 32 {
            if let Some(map) = result["blockers"].as_object_mut()
                && let Some(key) = map.keys().next_back().cloned()
            {
                map.remove(&key);
            } else if result["actions"]
                .as_array_mut()
                .and_then(Vec::pop)
                .is_none()
            {
                return Err("recursive result too large; specify a session".into());
            }
            omitted += 1;
        }
        result["omitted"] = json!(omitted);
        for row in &actions {
            text.push_str(&format!(
                "{}{} · {}\n",
                row["session"].as_str().unwrap_or_default(),
                row["task"]
                    .as_str()
                    .map(|t| format!("/{t}"))
                    .unwrap_or_default(),
                row["action"].as_str().unwrap_or_default()
            ));
        }
        for (name, reason) in blocked.iter().take(8) {
            text.push_str(&format!("{name} · {reason}\n"));
        }
        text.push_str(&format!("next: {action}"));
        emit(json, result, text);
    } else {
        for row in &rows {
            text.push_str(&format!(
                "{}/{}\t{}\n",
                row["session"].as_str().unwrap_or_default(),
                row["task"].as_str().unwrap_or_default(),
                row["path"].as_str().unwrap_or_default()
            ));
        }
        if apply {
            text.push_str("Commit each dispatcher's events before handing off.");
        } else if rows.is_empty() {
            text.push_str("No disjoint tasks ready.\n");
            for (name, reason) in &blocked {
                text.push_str(&format!("{name} · {reason}\n"));
            }
        }
        emit(
            json,
            json!({"session":root,"recursive":true,"applied":apply,"by":by,"tasks":rows,
            "blockers":blocked,"commit_required":apply}),
            text,
        );
    }
    Ok(())
}
