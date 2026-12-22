//! Project a committed legacy plan into a new, unapproved dispatcher draft.
use crate::git::{Blobs, PLAN_LIMIT, Repo};
use crate::model::{self, Migration, Plan};
use crate::{Result, legacy, session};
use clap::Args;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Args)]
pub struct Options {
    /// Legacy dispatcher session ID.
    #[arg(required_unless_present = "all", conflicts_with = "all")]
    source: Option<String>,
    /// Read .forge/sessions from this Git revision instead of dispatcher refs.
    #[arg(long)]
    from: Option<String>,
    /// Inventory all source sessions without writing.
    #[arg(long, conflicts_with_all = ["to", "apply", "revision", "worktree"])]
    all: bool,
    /// New session ID (default: <source>-v2).
    #[arg(long)]
    to: Option<String>,
    /// Require the source to still point at this full commit ID.
    #[arg(long)]
    revision: Option<String>,
    /// Keep publication blocked until this prerequisite is resolved in the draft.
    #[arg(long, conflicts_with = "all", value_name = "REASON")]
    hold: Option<String>,
    /// Explicitly return unfinished claims, blocked and failed tasks to pending.
    #[arg(long)]
    requeue: bool,
    /// Preview only (default).
    #[arg(long, conflicts_with = "apply")]
    dry_run: bool,
    /// Write the draft on the destination dispatcher branch.
    #[arg(long)]
    apply: bool,
    /// Create a new dispatcher worktree at this absolute path from the source.
    #[arg(long, requires = "apply")]
    worktree: Option<PathBuf>,
}

#[derive(Serialize)]
struct Report {
    source: String,
    revision: String,
    target: String,
    phase: &'static str,
    total: usize,
    carried: usize,
    notes: Vec<String>,
    plan: Option<String>,
    written: Option<PathBuf>,
}

fn project(blobs: &mut Blobs, report: &mut Report, opts: &Options) -> Result<()> {
    let source = &report.source;
    let target = &report.target;
    model::id(source)?;
    let prefix = session::prefix(source);
    let read = |blobs: &mut Blobs, name: &str| {
        blobs.read(&report.revision, &format!("{prefix}/{name}"), PLAN_LIMIT)
    };
    let old = read(blobs, "plan.md")?;
    if read(blobs, "plan.toml")?.is_some() {
        if old.is_some() {
            return Err("both native and legacy plans present".into());
        }
        report.phase = "native";
        return Ok(());
    }
    let Some(raw) = old else {
        report.phase = "no_plan";
        return Ok(());
    };
    let old = legacy::parse(&raw)?;
    report.total = old.tasks.len();
    report.notes = old.notes;
    let mut tasks = Vec::new();
    let mut prior_dependencies = BTreeMap::<String, Vec<String>>::new();
    let mut blocked = false;
    for mut task in old.tasks {
        let id = &task.id;
        match old.statuses[id].as_str() {
            "done" | "skipped" | "aborted" | "dropped" => continue,
            "pending" => {}
            status if opts.requeue => report.notes.push(format!("{id}: requeued from {status}")),
            status => {
                blocked = true;
                report.notes.push(format!(
                    "{id}: {status}; resolve first or explicitly --requeue"
                ));
            }
        }
        if old.annotated.contains(id) {
            blocked = true;
            report
                .notes
                .push(format!("{id}: ambiguous scope requires manual planning"));
        }
        for dep in &task.depends {
            match old.statuses[dep].as_str() {
                "done" => {
                    prior_dependencies
                        .entry(id.clone())
                        .or_default()
                        .push(dep.clone());
                    report.notes.push(format!(
                        "{id}: {dep} recorded done in source; confirm its integration"
                    ));
                }
                "skipped" | "aborted" | "dropped" => {
                    blocked = true;
                    report.notes.push(format!(
                        "{id}: cannot satisfy dependency {dep} ({})",
                        old.statuses[dep]
                    ));
                }
                _ => {}
            }
        }
        task.depends.retain(|d| old.statuses[d] != "done");
        for path in &mut task.owns {
            if let Some(tail) = path.strip_prefix(&format!("{prefix}/"))
                && tail.ends_with(".md")
                && tail != "plan.md"
                && !tail.starts_with("events/")
            {
                let new = format!("docs/forge/{target}/{tail}");
                report.notes.push(format!("{id}: {path} -> {new}"));
                *path = new;
            }
        }
        let kind = match task.kind.as_str() {
            "test:unit" | "test:integration" | "test:e2e" => "test",
            "wiring" => "implementation",
            other => other,
        };
        if kind != task.kind {
            report.notes.push(format!("{id}: {} -> {kind}", task.kind));
            task.kind = kind.into();
        }
        task.verify = vec!["checks".into()];
        tasks.push(task);
    }
    report.carried = tasks.len();
    if tasks.is_empty() || blocked {
        report.phase = if blocked { "blocked" } else { "history_only" };
        return Ok(());
    }
    model::id(target)?;
    let mut batches = old.order;
    for batch in &mut batches {
        batch
            .tasks
            .retain(|name| tasks.iter().any(|task| task.id == *name));
    }
    batches.retain(|b| !b.tasks.is_empty());
    let plan = Plan {
        version: 1,
        title: if old.title.is_empty() {
            source.clone()
        } else {
            old.title
        },
        hold: opts.hold.clone(),
        // A reviewed policy is a new decision, never imported from history.
        review: None,
        supersedes: vec![source.clone()],
        gates: vec![],
        constitution: BTreeMap::new(),
        parent: None,
        criteria: vec![],
        batches,
        migration: Some(Migration {
            source: source.clone(),
            revision: report.revision.clone(),
            digest: blake3::hash(raw.as_bytes()).to_hex().to_string(),
            statuses: old.statuses,
            batches: old.batches,
            prior_dependencies,
        }),
        tasks,
    };
    report.notes.extend(plan.publication_blockers());
    let mut draft = String::from(
        "# Review legacy gates, prior integrations, file scope and required checks before publication.\n",
    );
    draft.push_str(&toml::to_string(&plan).map_err(|e| e.to_string())?);
    if draft.len() > PLAN_LIMIT {
        return Err("generated draft exceeds plan size limit".into());
    }
    Plan::parse(&draft, target)?;
    report.plan = Some(draft);
    report.phase = "draftable";
    Ok(())
}

fn apply(repo: &Repo, report: &mut Report, opts: &Options) -> Result<()> {
    let raw = report
        .plan
        .as_deref()
        .ok_or_else(|| format!("{}: {}", report.phase, report.notes.join("; ")))?;
    let _guard = session::lock(repo)?;
    let source_ref = format!("refs/heads/forge/{}/session", report.source);
    if repo.rev(opts.from.as_deref().unwrap_or(&source_ref))? != report.revision {
        return Err("source changed during migration; preview again".into());
    }
    let id = &report.target;
    let created;
    let dest = if let Some(path) = &opts.worktree {
        if !repo
            .run(&[
                "ls-tree",
                "--name-only",
                &report.revision,
                "--",
                &session::prefix(id),
            ])?
            .is_empty()
        {
            return Err("destination session already exists in source tree".into());
        }
        repo.create_worktree(&format!("forge/{id}/session"), path, &report.revision)?;
        created = Repo::open(path)?;
        &created
    } else {
        repo.run(&["merge-base", "--is-ancestor", &report.revision, "HEAD"])
            .map_err(|_| "destination HEAD must contain the source revision")?;
        repo
    };
    let draft = session::create_draft(dest, id, raw)?;
    report.written = Some(dest.root.join(draft));
    report.phase = "draft";
    Ok(())
}

fn sources(repo: &Repo, opts: &Options) -> Result<BTreeMap<String, String>> {
    let mut refs = if let Some(reference) = &opts.from {
        let revision = repo.rev(reference)?;
        let prefix = ".forge/sessions/";
        // Only direct child trees are sessions. Keep validating their names.
        let paths = repo.run(&[
            "ls-tree",
            "-d",
            "-z",
            "--name-only",
            &revision,
            "--",
            prefix,
        ])?;
        paths
            .split_terminator('\0')
            .filter_map(|path| path.strip_prefix(prefix))
            .map(|name| (name.to_owned(), revision.clone()))
            .collect()
    } else {
        Repo::refs(&repo.root)?
    };
    if let Some(source) = &opts.source {
        model::id(source)?;
        if let Some(target) = &opts.to {
            model::id(target)?;
            if target.eq_ignore_ascii_case(source) {
                return Err("choose a new destination session".into());
            }
        }
        let rev = refs
            .get(source)
            .ok_or_else(|| format!("unknown session {source}"))?;
        if opts
            .revision
            .as_ref()
            .is_some_and(|expected| expected != rev)
        {
            return Err(format!("source revision mismatch; current tip is {rev}"));
        }
        refs.retain(|name, _| name == source);
    }
    Ok(refs)
}

pub fn run(repo: &Repo, opts: Options, json: bool) -> Result<()> {
    migrate(repo, opts, json).map_err(|e| session::conceal(repo, e))
}

fn migrate(repo: &Repo, opts: Options, json: bool) -> Result<()> {
    let refs = sources(repo, &opts)?;
    let mut blobs = Blobs::open(&repo.root)?;
    let mut reports = Vec::new();
    let mut counts = BTreeMap::new();
    for (source, revision) in refs {
        let mut report = Report {
            target: opts.to.clone().unwrap_or_else(|| format!("{source}-v2")),
            source,
            revision,
            phase: "incompatible",
            total: 0,
            carried: 0,
            notes: vec![],
            plan: None,
            written: None,
        };
        if let Err(e) = project(&mut blobs, &mut report, &opts) {
            if !opts.all {
                return Err(e);
            }
            report.notes.push(e);
        }
        if let Some(plan) = &report.plan
            && let Err(e) = session::scan_file(repo, &report.target, "plan.toml", plan)
        {
            if !opts.all {
                return Err(e);
            }
            report.phase = "incompatible";
            report.notes.push(e);
        }
        // They quote the old plan, also when no new one comes of it.
        for note in &mut report.notes {
            *note = session::conceal(repo, std::mem::take(note));
        }
        if opts.apply {
            apply(repo, &mut report, &opts)?;
        }
        if !opts.all {
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "{} @ {} -> {} · {} · {}/{} tasks",
                    report.source,
                    report.revision,
                    report.target,
                    report.phase,
                    report.carried,
                    report.total
                );
                for note in report.notes {
                    println!("{note}");
                }
                if let Some(path) = report.written {
                    println!("Review {}", path.display());
                } else if let Some(raw) = report.plan {
                    print!("{raw}");
                }
            }
            return Ok(());
        }
        report.plan = None;
        *counts.entry(report.phase).or_insert(0usize) += 1;
        reports.push(report);
    }
    if json {
        println!(
            "{}",
            json!({"total":reports.len(),"phases":counts,"sessions":reports})
        );
    } else {
        println!("{} committed sessions · {counts:?}", reports.len());
        for row in reports {
            println!(
                "{}\t{}\t{}/{}\t{}",
                row.source,
                row.phase,
                row.carried,
                row.total,
                row.notes.join("; ")
            );
        }
    }
    Ok(())
}
