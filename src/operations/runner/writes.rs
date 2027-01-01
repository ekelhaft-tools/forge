use super::{
    Answer, Execute, Graph, Repo, Report, Request, Result, Step, Worktree, placement, session,
    snapshot,
};
use crate::{
    events::{Action, State},
    graph,
    plugins::{self, Wanted},
    secrets::Scanner,
};

/// Never stage the checkout as a whole. A failed operation leaves its changes
/// visible to `reconcile`; the next run requires a clean dispatcher again.
fn commit(repo: &Repo, head: &str, paths: &[String], message: &str, metadata: bool) -> Result<()> {
    let live = Repo::open(&repo.root)?;
    if live.branch != repo.branch || live.rev("HEAD")? != head {
        return Err("checkout moved before commit; reconcile".into());
    }
    if paths.is_empty() {
        return Err("nothing to commit".into());
    }
    let mut add = vec!["--literal-pathspecs", "add", "-A"];
    if metadata {
        add.push("-f");
    }
    add.push("--");
    add.extend(paths.iter().map(String::as_str));
    repo.run(&add)?;
    let mut args = vec![
        "--literal-pathspecs",
        "commit",
        "--only",
        "-m",
        message,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    repo.run(&args)
        .map_err(|e| format!("{e}; inspect the checkout before resuming"))?;
    Ok(repo.clean()?)
}

fn draft(repo: &Repo, id: &str, head: &str) -> Result<()> {
    let path = format!("{}/plan.toml", session::prefix(id));
    commit(
        repo,
        head,
        &[path],
        &format!("chore: draft FORGE session {id}"),
        true,
    )
}

fn records(repo: &Repo, previous: &State, head: &str, label: &str) -> Result<()> {
    let id = &previous.session;
    let current = session::local(repo, id)?;
    if current.count != previous.count + 1 || current.digest != previous.digest {
        return Err("unexpected workflow records; reconcile dispatcher".into());
    }
    let hash = current.last.ok_or("missing workflow event")?;
    let path = format!(
        "{}/events/{:08}-{hash}.json",
        session::prefix(id),
        current.count
    );
    let mut paths = vec![path];
    if previous.workflow.is_some() {
        paths.push(format!("{}/status.md", session::prefix(id)));
        if current.metrics.completions > previous.metrics.completions
            || current.metrics.accepted > previous.metrics.accepted
        {
            paths.push(format!("{}/plan.md", session::prefix(id)));
        }
    }
    commit(
        repo,
        head,
        &paths,
        &format!("chore: {label} (forge: {id})"),
        true,
    )
}

fn record(repo: &Repo, state: &State, head: &str, action: Action, label: &str) -> Result<()> {
    session::record(repo, &mut state.clone(), action)?;
    records(repo, state, head, label)
}

pub(super) fn answer(
    graph: &Graph,
    trees: &[Worktree],
    req: &Request,
    answer: Answer,
    report: Report,
    opts: &Execute,
) -> Result<()> {
    let (model, usage) = report;
    let id = &req.session;
    let view = snapshot(graph, trees, id)?;
    let state = &view.state;
    let repo = view.repo;
    let head = &view.head;
    if let Answer::Handoff { by, pr, bypass } = answer {
        if req.request != "handoff" || &req.revision != head || !view.blockers.is_empty() {
            return Err("stale or unexpected PR handoff".into());
        }
        return record(
            repo,
            state,
            head,
            Action::HandedOff {
                by,
                revision: head.clone(),
                pr,
                bypass,
                model,
                usage,
            },
            "record PR handoff",
        );
    }
    if state.phase() != "active" || !view.blockers.is_empty() {
        return Err("session not active".into());
    }
    let task = req.task.clone().ok_or("not a task request")?;
    let spec = state.plan.task(&task)?;
    let p = state.progress(&task)?;
    let by = opts.by.as_deref().ok_or("missing --by")?;
    if p.owner.as_deref() != Some(by) {
        return Err("not the task owner".into());
    }
    let tree = view.checkout(&task).ok_or("missing task checkout")?;
    let checkout = placement::registered(repo, tree)?;
    let direct = state.direct(&task);
    let live = checkout.rev("HEAD")?;
    if (if direct {
        session::direct_revision(repo, state, &task, &live)?
    } else {
        live.clone()
    }) != req.revision
    {
        return Err("task moved; refresh request".into());
    }
    let revision = req.revision.clone();
    // What providers delivered for this request, and by handoff in this
    // round, never fails the reply.
    let delivered = |role| {
        plugins::context(
            || view.placement.as_ref().map_err(Clone::clone),
            &Wanted {
                session: id,
                task: &task,
                role,
                round: state.round(&task),
                request_id: Some(&req.request_id),
            },
        )
    };
    let action = match (req.request, answer) {
        ("implement", Answer::Implemented { family: reported }) => {
            // Refuse before committing, so a rejected reply leaves the request open.
            let families = session::families(repo, state, head)?;
            let family = crate::events::resolve_family(&families, by, reported.as_deref())?;
            if state.cross_family() && family.is_none() {
                return Err("cross-family review requires the implementer's family".into());
            }
            // The scan first: other errors can name a path that has a finding.
            session::scan_task(repo, state, &task)?;
            let changes = checkout.scoped_changes(Some(spec))?;
            if !changes.is_empty() {
                let kind = match spec.kind.as_str() {
                    "implementation" => "feat",
                    kind => kind,
                };
                let mut message = format!("{kind}: {} (forge: {id}/{task})", spec.title);
                // The plan can have an allowed finding, the commit cannot.
                let scanner = Scanner::open(&plugins::roots(repo)?)?;
                if !scanner.matches(&message).is_empty() {
                    message = format!("{kind}: complete {task} (forge: {id}/{task})");
                }
                commit(&checkout, &live, &changes, &message, false)?;
                // The message is new, and a Git hook can change the content.
                session::scan_task(repo, state, &task)?;
            }
            checkout.clean()?;
            let (revision, _) = session::submission(repo, state, &task)?;
            let context = delivered("implementer");
            Action::Submitted {
                task,
                by: by.into(),
                revision,
                model,
                usage,
                family,
                context: context.records,
                context_omitted: context.omitted,
            }
        }
        ("implement", Answer::Split { child, tasks }) => {
            if !opts.recursive {
                return Err("split replies require --recursive".into());
            }
            let path = graph::delegate(repo, id, &task, &child, by, tasks, (model, usage))?;
            records(repo, state, head, "delegate task")?;
            let child_repo = Repo::open(&path)?;
            return draft(&child_repo, &child, &revision);
        }
        (
            "review",
            Answer::Reviewed {
                decision,
                by,
                note,
                family: reported,
            },
        ) => {
            view.task_health(spec)?;
            let families = session::families(repo, state, head)?;
            let context = delivered("reviewer");
            Action::Reviewed {
                family: crate::events::resolve_family(&families, &by, reported.as_deref())?,
                task,
                revision,
                by,
                decision,
                note,
                model,
                usage,
                context: context.records,
                context_omitted: context.omitted,
            }
        }
        ("verify", Answer::Verified { outcome, receipt }) => {
            view.task_health(spec)?;
            let check = req.context["check"].as_str().ok_or("missing check")?.into();
            Action::Verified {
                task,
                revision,
                check,
                outcome,
                receipt,
                evidence: None,
                model,
                usage,
            }
        }
        _ => return Err(format!("wrong result for {} request", req.request)),
    };
    let head = if direct {
        repo.rev("HEAD")?
    } else {
        head.clone()
    };
    record(repo, state, &head, action, req.request)
}

pub(super) fn execute(
    graph: &Graph,
    trees: &[Worktree],
    step: &Step,
    opts: &Execute,
) -> Result<()> {
    match step {
        Step::Dispatch { session, tasks } => {
            let mut view = snapshot(graph, trees, session)?;
            view.active()?;
            let count = view.state.count;
            view.dispatch_ids(tasks, opts.by.as_deref(), true)?;
            let current = crate::session::local(view.repo, session)?;
            if current.count != count + tasks.len() || current.last != view.state.last {
                return Err("incomplete dispatch; reconcile".into());
            }
            let dir = format!("{}/events", crate::session::prefix(session));
            let mut paths: Vec<_> = crate::session::entries(&view.repo.root.join(&dir))?
                .into_iter()
                .skip(count)
                .map(|name| format!("{dir}/{name}"))
                .collect();
            if current.workflow.is_some() {
                paths.push(format!("{}/status.md", crate::session::prefix(session)));
            }
            commit(
                view.repo,
                &view.head,
                &paths,
                &format!("chore: dispatch {} (forge: {session})", tasks.join(", ")),
                true,
            )
        }
        Step::Integrate {
            session,
            task,
            revision,
        } => {
            let view = snapshot(graph, trees, session)?;
            view.integrate(task, Some(revision.clone()), true)?;
            let head = view.repo.rev("HEAD")?;
            if view.state.progress(task)?.child.is_some() {
                records(view.repo, &view.state, &head, "accept child")
            } else {
                let (submitted, files) = crate::session::submission(view.repo, &view.state, task)?;
                if submitted != *revision {
                    return Err("submission moved during integration; reconcile".into());
                }
                view.repo.integrated(revision, &files, &head)?;
                record(
                    view.repo,
                    &view.state,
                    &head,
                    Action::Completed {
                        task: task.clone(),
                        integrated: head.clone(),
                    },
                    "complete task",
                )
            }
        }
        Step::Archive { session } => {
            let view = snapshot(graph, trees, session)?;
            record(
                view.repo,
                &view.state,
                &view.head,
                Action::Archived,
                "archive session",
            )
        }
        Step::Check { .. } => Err("checks must run outside the writer lock".into()),
    }
}
