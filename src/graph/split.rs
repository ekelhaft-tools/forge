use super::{Graph, MAX_DEPTH};
use crate::{
    Result, draft,
    events::Action,
    git::{Blobs, PLAN_LIMIT, Repo},
    model::{self, Parent, Plan},
    placement::{self, Placement},
    plugins,
    secrets::Scanner,
    session,
};
use clap::{Args, Subcommand};
use serde_json::json;
use std::path::PathBuf;

#[derive(Args)]
pub struct SplitOptions {
    #[arg(long)]
    by: Option<String>,
    /// Optional new absolute child dispatcher path.
    #[arg(long)]
    worktree: Option<PathBuf>,
    #[arg(long)]
    apply: bool,
}

#[derive(Subcommand)]
pub enum SessionCommand {
    /// Create a starter draft, or delegate a parent task to this session.
    Add {
        session: String,
        #[arg(long, requires = "task")]
        parent: Option<String>,
        #[arg(long, requires = "parent")]
        task: Option<String>,
        #[command(flatten)]
        opts: SplitOptions,
    },
}

pub fn session_command(repo: &Repo, cmd: SessionCommand, json: bool) -> Result<()> {
    let SessionCommand::Add {
        session,
        parent,
        task,
        opts,
    } = cmd;
    match (parent, task) {
        (Some(id), Some(task)) => split(repo, &id, &task, &session, &opts, json),
        (None, None) if opts.worktree.is_none() && opts.by.is_none() => draft::plan(
            repo,
            draft::PlanCommand::Add {
                session,
                title: None,
                hold: None,
                apply: opts.apply,
            },
            json,
        ),
        _ => Err("provide --parent and --task for delegation".into()),
    }
}

pub fn split(
    repo: &Repo,
    id: &str,
    key: &str,
    child: &str,
    opts: &SplitOptions,
    json: bool,
) -> Result<()> {
    let _lock = opts.apply.then(|| session::lock(repo)).transpose()?;
    let (value, text) = prepare(repo, id, key, child, opts, None, Report::default())
        .map_err(|e| session::conceal(repo, e))?;
    session::emit(json, value, text);
    Ok(())
}

/// The model and usage a harness reported with a reply, both optional.
pub type Report = (Option<String>, Option<crate::usage::Usage>);

/// The runner already owns the repository writer lock.
pub fn delegate(
    repo: &Repo,
    id: &str,
    key: &str,
    child: &str,
    by: &str,
    tasks: Vec<model::Task>,
    report: Report,
) -> Result<PathBuf> {
    let opts = SplitOptions {
        by: Some(by.into()),
        worktree: None,
        apply: true,
    };
    let (value, _) = prepare(repo, id, key, child, &opts, Some(tasks), report)?;
    Ok(PathBuf::from(
        value["path"].as_str().ok_or("missing child path")?,
    ))
}

fn prepare(
    repo: &Repo,
    id: &str,
    key: &str,
    child: &str,
    opts: &SplitOptions,
    tasks: Option<Vec<model::Task>>,
    report: Report,
) -> Result<(serde_json::Value, String)> {
    let (mut model, mut usage) = report;
    for name in [id, key, child] {
        model::id(name)?;
    }
    if repo.branch != format!("forge/{id}/session") {
        return Err("split requires the parent dispatcher".into());
    }
    repo.clean()?;
    let head = repo.rev("HEAD")?;
    let refs = Repo::refs(&repo.root)?;
    let trees = repo.worktrees(&refs)?;
    let graph = Graph::load(repo, &refs, &trees)?;
    let mut state = session::local(repo, id)?;
    let markdown = state.workflow.is_some();
    if markdown && (tasks.is_some() || opts.worktree.is_some()) {
        return Err(
            "delegate Markdown work with task split and prepare the child in its own dispatcher"
                .into(),
        );
    }
    if state.phase() != "active" {
        return Err("split requires a committed active session".into());
    }
    graph.require_committed(&state, &head)?;
    if child == id || refs.contains_key(child) || graph.incoming.contains_key(child) {
        return Err("choose a fresh child session".into());
    }
    if graph.lineage(&state)?.len() >= MAX_DEPTH {
        return Err("maximum delegation depth reached".into());
    }
    graph.check_parents(repo, &state, &head)?;
    session::require_gates(repo, &state, &head)?;
    let mut task = state.plan.task(key)?.clone();
    graph.check_scope(&state, &task)?;
    session::task_gates(repo, &task, &head)?;
    let p = state.progress(key)?;
    let base = match p.status() {
        "pending" => {
            session::claim_base(repo, &state, key, &head)?;
            if repo.task_refs(id)?.contains_key(key) {
                return Err("existing branch; reconcile before split".into());
            }
            head.clone()
        }
        "claimed" => {
            let base = p.base.as_ref().ok_or("missing claim base")?;
            repo.ancestor(base, &head)?;
            if state.direct(key) && session::direct_revision(repo, &state, key, &head)? != *base {
                return Err("task already has changes; reconcile before split".into());
            }
            if opts
                .by
                .as_ref()
                .is_some_and(|by| Some(by) != p.owner.as_ref())
            {
                return Err("only the current owner can delegate".into());
            }
            if repo.task_refs(id)?.get(key).is_some_and(|rev| rev != base) {
                return Err("task already has changes; reconcile before split".into());
            }
            let branch = session::branch(id, key);
            if let Some(tree) = trees.iter().find(|t| t.branch.as_ref() == Some(&branch)) {
                placement::registered(repo, tree)?.clean()?;
            }
            base.clone()
        }
        _ => return Err("only pending or untouched claimed tasks can be split".into()),
    };
    if let Some(by) = &opts.by {
        model::id(by)?;
        // The event is scanned too, but only after the child exists.
        Scanner::open(&plugins::roots(repo)?)?.fields(&[("by", by)])?;
    } else if opts.apply {
        return Err("split --apply requires --by".into());
    }
    // The namespace only matters for a checkout that goes into it.
    let (path, place) = match &opts.worktree {
        Some(path) => {
            repo.check_destination(path)?;
            (path.clone(), None)
        }
        None => {
            let place = Placement::inspect(repo, &trees)?;
            let path = place.root.join(child).join("session");
            place.check(&path, &trees)?;
            (path, Some(place))
        }
    };
    if !repo
        .run(&[
            "ls-tree",
            "--name-only",
            &base,
            "--",
            &session::prefix(child),
        ])?
        .is_empty()
    {
        return Err("child metadata already exists in base".into());
    }
    let mut blobs = Blobs::open(&repo.root)?;
    let filename = if markdown { "plan.md" } else { "plan.toml" };
    let parent_path = format!("{}/{filename}", session::prefix(id));
    if blobs.read(&base, &parent_path, PLAN_LIMIT)?.is_none() {
        return Err("missing parent plan at base".into());
    }
    task.id = "T1".into();
    task.depends.clear();
    task.tests.clear();
    task.gates.clear();
    let mut plan = Plan {
        version: 1,
        title: task.title.clone(),
        hold: None,
        // A delegated child keeps its parent's review policy.
        review: state.plan.review,
        supersedes: vec![],
        gates: vec![],
        constitution: Default::default(),
        criteria: task.criteria.clone(),
        batches: vec![],
        migration: None,
        parent: Some(Parent {
            session: id.into(),
            task: key.into(),
            digest: state.digest.clone(),
            base: base.clone(),
        }),
        tasks: vec![task],
    };
    if let Some(tasks) = tasks {
        plan.tasks = tasks;
        super::inherited(state.plan.task(key)?, &plan)?;
        let blockers = plan.publication_blockers();
        if !blockers.is_empty() {
            return Err(blockers.join("; "));
        }
    }
    // The parent link is the only input generated for a Markdown child.
    // The architect supplies its own brainstorm, research and ordered plan.
    let raw = if markdown {
        serde_json::to_string_pretty(&plan.parent).map_err(|e| e.to_string())?
    } else {
        toml::to_string(&plan).map_err(|e| e.to_string())?
    };
    if raw.len() > PLAN_LIMIT {
        return Err("child draft exceeds plan limit".into());
    }
    if !markdown {
        Plan::parse(&raw, child)?;
    }
    let artifact = if markdown { "parent.json" } else { "plan.toml" };
    session::scan_file(repo, child, artifact, &raw)?;
    let branch = format!("forge/{child}/session");
    if opts.apply {
        if repo.rev("HEAD")? != head {
            return Err("parent moved; preview again".into());
        }
        if let Some(place) = &place {
            place.prepare(path.parent().ok_or("missing parent directory")?)?;
        }
        repo.create_worktree(&branch, &path, &base)?;
        let mut create = || -> Result<()> {
            let checkout = Repo::open(&path)?;
            if markdown {
                let dir = session::local_dir(&checkout, child, true)?;
                session::write_new(&dir, "parent.json", raw.as_bytes())?;
            } else {
                session::create_draft(&checkout, child, &raw)?;
            }
            session::record(
                repo,
                &mut state,
                Action::Delegated {
                    task: key.into(),
                    child: child.into(),
                    base: base.clone(),
                    by: opts.by.clone().ok_or("missing --by")?,
                    model: model.take(),
                    usage: usage.take(),
                },
            )?;
            Ok(())
        };
        create().map_err(|e| {
            format!(
                "child {} created but not fully linked: {e}; reconcile before retrying",
                path.display()
            )
        })?;
    }
    let text = format!(
        "{id}/{key} → {child} · {}\n{raw}\nCommit the parent event before publishing the child.",
        path.display()
    );
    Ok((
        json!({"session":id,"task":key,"child":child,"branch":branch,"base":base,
        "path":path,"artifact":artifact,
        "draft":raw,"applied":opts.apply,"commit_required":opts.apply}),
        text,
    ))
}
