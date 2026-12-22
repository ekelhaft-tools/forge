//! Edit draft TOML without rewriting published workflow history.
use crate::{
    Result,
    events::State,
    git::{Blobs, PLAN_LIMIT, Repo},
    model,
    placement::Placement,
    session,
};
use clap::{Args, Subcommand, ValueEnum};
use serde_json::json;
use std::{fs, io::Write};
use toml_edit::{Array, DocumentMut, Table, Value};

#[derive(Args)]
pub struct EditOptions {
    /// Write the previewed change. Existing drafts require --digest.
    #[arg(long)]
    apply: bool,
    /// Current plan digest returned by show or preview.
    #[arg(long)]
    digest: Option<String>,
}

#[derive(Subcommand)]
pub enum PlanCommand {
    /// Preview a starter plan, creating a dedicated dispatcher on apply if needed.
    Add {
        session: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        hold: Option<String>,
        #[arg(long)]
        apply: bool,
    },
    /// Read the native plan and current digest.
    Show { session: String },
    /// Edit the title or publication hold of an unpublished plan.
    Update {
        session: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, conflicts_with = "clear_hold")]
        hold: Option<String>,
        #[arg(long)]
        clear_hold: bool,
        #[command(flatten)]
        write: EditOptions,
    },
    /// Remove only a clean, committed, unpublished plan.toml (recoverable in Git).
    #[command(visible_alias = "delete")]
    Remove {
        session: String,
        #[command(flatten)]
        write: EditOptions,
    },
}

#[derive(Subcommand)]
pub enum TaskCommand {
    /// Delegate a ready task to an independently approved child session.
    Split {
        session: String,
        task: String,
        #[arg(long)]
        into: String,
        #[command(flatten)]
        opts: crate::graph::SplitOptions,
    },
    /// Show all task IDs, titles and states in declaration order.
    List { session: String },
    /// Read one native task with its progress.
    Show { session: String, task: String },
    /// Append a task. Requires --title, --kind, --owns and --verify.
    Add(Box<Fields>),
    /// Replace supplied fields only. Repeat a list flag for each value.
    Update(Box<Fields>),
    /// Remove a task. Dependencies and test references must be resolved first.
    #[command(visible_alias = "delete")]
    Remove {
        session: String,
        task: String,
        #[command(flatten)]
        write: EditOptions,
    },
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Clear {
    Depends,
    Tests,
    Issues,
    Criteria,
    Brief,
    Effort,
}

#[derive(Args)]
pub struct Fields {
    session: String,
    task: String,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    kind: Option<String>,
    #[arg(long)]
    brief: Option<String>,
    /// Hint for the caller's routing; FORGE never acts on it.
    #[arg(long, value_enum)]
    effort: Option<model::Effort>,
    #[arg(long)]
    owns: Vec<String>,
    #[arg(long)]
    verify: Vec<String>,
    #[arg(long)]
    depends: Vec<String>,
    #[arg(long)]
    tests: Vec<String>,
    #[arg(long)]
    issues: Vec<String>,
    #[arg(long)]
    criteria: Vec<String>,
    /// Explicitly empty an optional field.
    #[arg(long, value_enum)]
    clear: Vec<Clear>,
    #[command(flatten)]
    write: EditOptions,
}

fn set(table: &mut Table, key: &str, mut value: Value) {
    if let Some(old) = table.get(key).and_then(|item| item.as_value()) {
        *value.decor_mut() = old.decor().clone();
    }
    table[key] = toml_edit::value(value);
}

impl Fields {
    fn patch(&self, table: &mut Table, add: bool) -> Result<()> {
        if add {
            if self.title.is_none()
                || self.kind.is_none()
                || self.owns.is_empty()
                || self.verify.is_empty()
            {
                return Err("task add requires --title, --kind, --owns and --verify".into());
            }
            if !self.clear.is_empty() {
                return Err("--clear is only for updates".into());
            }
            set(table, "id", self.task.as_str().into());
        }
        for (key, value) in [
            ("title", &self.title),
            ("kind", &self.kind),
            ("brief", &self.brief),
        ] {
            if let Some(value) = value {
                set(table, key, value.as_str().into());
            }
        }
        if self.clear.contains(&Clear::Brief) {
            if self.brief.is_some() {
                return Err("cannot set and clear brief".into());
            }
            table.remove("brief");
        }
        if let Some(effort) = self.effort {
            set(table, "effort", effort.as_str().into());
        }
        if self.clear.contains(&Clear::Effort) {
            if self.effort.is_some() {
                return Err("cannot set and clear effort".into());
            }
            table.remove("effort");
        }
        for (key, values, clear) in [
            ("depends", &self.depends, Some(Clear::Depends)),
            ("owns", &self.owns, None),
            ("verify", &self.verify, None),
            ("tests", &self.tests, Some(Clear::Tests)),
            ("issues", &self.issues, Some(Clear::Issues)),
            ("criteria", &self.criteria, Some(Clear::Criteria)),
        ] {
            let empty = clear.is_some_and(|field| self.clear.contains(&field));
            if empty && !values.is_empty() {
                return Err(format!("cannot set and clear {key}"));
            }
            if empty || !values.is_empty() || (add && key == "depends") {
                let array: Array = values.iter().map(String::as_str).collect();
                set(table, key, array.into());
            }
        }
        Ok(())
    }
}

fn load(repo: &Repo, id: &str) -> Result<(State, String)> {
    model::id(id)?;
    let path = format!("{}/plan.toml", session::prefix(id));
    if repo.branch == format!("forge/{id}/session") {
        return session::local_with_source(repo, id);
    }
    let revision = repo.rev(&format!("refs/heads/forge/{id}/session"))?;
    let mut blobs = Blobs::open(&repo.root)?;
    let raw = blobs
        .read(&revision, &path, PLAN_LIMIT)?
        .ok_or("no committed native plan")?;
    Ok((
        session::committed(repo, &mut blobs, id, &revision, &raw)?,
        raw,
    ))
}

fn metadata(doc: &mut DocumentMut, title: Option<String>, hold: Option<String>) {
    for (key, value) in [("title", title), ("hold", hold)] {
        if let Some(v) = value {
            set(doc.as_table_mut(), key, v.into());
        }
    }
}

#[derive(PartialEq)]
enum Operation {
    Create,
    Update,
    Remove,
}

pub fn plan(repo: &Repo, cmd: PlanCommand, json: bool) -> Result<()> {
    plan_command(repo, cmd, json).map_err(|e| session::conceal(repo, e))
}

fn plan_command(repo: &Repo, cmd: PlanCommand, json: bool) -> Result<()> {
    use PlanCommand::*;
    match cmd {
        Show { session: id } => {
            let (s, raw) = load(repo, &id)?;
            session::emit(
                json,
                json!({"session":id,"phase":s.phase(),"digest":s.digest,"plan":s.plan}),
                format!("{} · {} · {}\n{raw}", id, s.phase(), s.digest),
            );
            Ok(())
        }
        Add {
            session,
            title,
            hold,
            apply,
        } => edit(
            repo,
            &session,
            &EditOptions {
                apply,
                digest: None,
            },
            Operation::Create,
            json,
            |doc| {
                metadata(doc, title, hold);
                Ok(())
            },
        ),
        Update {
            session,
            title,
            hold,
            clear_hold,
            write,
        } => edit(repo, &session, &write, Operation::Update, json, |doc| {
            metadata(doc, title, hold);
            if clear_hold {
                doc.remove("hold");
            }
            Ok(())
        }),
        Remove { session, write } => {
            edit(repo, &session, &write, Operation::Remove, json, |_| Ok(()))
        }
    }
}

pub fn task(repo: &Repo, cmd: TaskCommand, json: bool) -> Result<()> {
    task_command(repo, cmd, json).map_err(|e| session::conceal(repo, e))
}

fn task_command(repo: &Repo, cmd: TaskCommand, json: bool) -> Result<()> {
    use TaskCommand::*;
    let add = matches!(cmd, Add(_));
    let (id, name, write, fields) = match &cmd {
        Split {
            session,
            task,
            into,
            opts,
        } => return crate::graph::split(repo, session, task, into, opts, json),
        List { session: id } => {
            let (s, _) = load(repo, id)?;
            let mut rows = Vec::new();
            let mut text = String::new();
            for t in &s.plan.tasks {
                let status = s.progress(&t.id)?.status();
                rows.push(json!({"id":t.id,"title":t.title,"kind":t.kind,"status":status}));
                text.push_str(&format!("{}\t{status}\t{}\n", t.id, t.title));
            }
            session::emit(
                json,
                json!({"session":id,"phase":s.phase(),"digest":s.digest,"tasks":rows}),
                text,
            );
            return Ok(());
        }
        Show { session: id, task } => {
            let (s, _) = load(repo, id)?;
            let t = s.plan.task(task)?;
            let p = s.progress(task)?;
            session::emit(
                json,
                json!({"session":id,"phase":s.phase(),"digest":s.digest,"task":t,"status":p.status(),"progress":p}),
                format!(
                    "{id} · {} · {}\n{}",
                    p.status(),
                    s.digest,
                    toml::to_string(t).map_err(|e| e.to_string())?
                ),
            );
            return Ok(());
        }
        Add(f) | Update(f) => (&f.session, &f.task, &f.write, Some(f)),
        Remove {
            session,
            task,
            write,
        } => (session, task, write, None),
    };
    model::id(name)?;
    edit(repo, id, write, Operation::Update, json, |doc| {
        let tasks = doc
            .get_mut("task")
            .and_then(|item| item.as_array_of_tables_mut())
            .ok_or("task edits require [[task]] tables")?;
        let idx = tasks
            .iter()
            .position(|t| t.get("id").and_then(|v| v.as_str()) == Some(name));
        if add {
            if idx.is_some() {
                return Err(format!("duplicate task {name}"));
            }
            let mut table = Table::new();
            fields
                .ok_or("missing task fields")?
                .patch(&mut table, true)?;
            tasks.push(table);
        } else {
            let idx = idx.ok_or_else(|| format!("unknown task: {name}"))?;
            if let Some(f) = fields {
                f.patch(tasks.get_mut(idx).ok_or("missing task")?, false)?;
            } else {
                if tasks.len() == 1 {
                    return Err("cannot remove the last task".into());
                }
                tasks.remove(idx);
            }
        }
        Ok(())
    })
}

fn edit(
    repo: &Repo,
    id: &str,
    write: &EditOptions,
    operation: Operation,
    json: bool,
    change: impl FnOnce(&mut DocumentMut) -> Result<()>,
) -> Result<()> {
    let create = operation == Operation::Create;
    let keep = operation != Operation::Remove;
    model::id(id)?;
    let _guard = write.apply.then(|| session::lock(repo)).transpose()?;
    let branch = format!("forge/{id}/session");
    let new_dispatcher = if repo.branch == branch {
        None
    } else {
        if !create {
            return Err(format!("edit on the dispatcher checkout {branch}"));
        }
        repo.clean()?;
        let refs = Repo::refs(&repo.root)?;
        if refs.contains_key(id) {
            return Err(format!("use the existing dispatcher checkout {branch}"));
        }
        let head = repo.rev("HEAD")?;
        if !repo
            .run(&["ls-tree", "--name-only", &head, "--", &session::prefix(id)])?
            .is_empty()
        {
            return Err("session metadata already exists at base".into());
        }
        let trees = repo.worktrees(&refs)?;
        let place = Placement::inspect(repo, &trees)?;
        let path = place.root.join(id).join("session");
        place.check(&path, &trees)?;
        Some((place, path, head))
    };
    let dispatcher = new_dispatcher
        .as_ref()
        .map_or(&repo.root, |(_, path, _)| path);
    let relative = format!("{}/plan.toml", session::prefix(id));
    let path = repo.root.join(&relative);
    let (before, digest) = if create {
        if new_dispatcher.is_none() {
            session::preflight_draft(repo, id)?;
        }
        (String::new(), None)
    } else {
        let (s, raw) = load(repo, id)?;
        if s.count != 0 {
            return Err("published plan is frozen; start a successor".into());
        }
        if write.apply && write.digest.is_none() {
            return Err("preview first; --apply requires --digest".into());
        }
        if write.digest.as_ref().is_some_and(|v| v != &s.digest) {
            return Err("stale plan digest; preview again".into());
        }
        (raw, Some(s.digest))
    };
    let input = if create { session::STARTER } else { &before };
    let mut doc = input.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    let original = doc.to_string();
    change(&mut doc)?;
    let mut after = if keep { doc.to_string() } else { String::new() };
    if !create && after == original {
        return Err("no changes to draft".into());
    }
    if before.contains("\r\n") && !before.replace("\r\n", "").contains('\n') {
        after = after.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if after.len() > PLAN_LIMIT {
        return Err("edited plan too large".into());
    }
    if after == before {
        return Err("no changes to draft".into());
    }
    if keep {
        session::scan_file(repo, id, "plan.toml", &after)?;
    }
    let next = if keep {
        let candidate = State::draft(id, &after)?;
        if candidate.plan.parent.is_some() {
            crate::graph::Graph::open(repo)?.lineage(&candidate)?;
        }
        Some(candidate)
    } else {
        let rev = repo.rev("HEAD")?;
        if Blobs::open(&repo.root)?
            .read(&rev, &relative, PLAN_LIMIT)?
            .as_ref()
            != Some(&before)
            || !repo
                .run(&["status", "--porcelain", "--", &relative])?
                .is_empty()
        {
            return Err("plan removal requires a clean committed draft".into());
        }
        None
    };
    let diff = session::difference(repo, id, "plan.toml", &before, &after)?;
    if write.apply {
        if let Some((place, path, head)) = &new_dispatcher {
            place.prepare(path.parent().ok_or("missing session directory")?)?;
            repo.create_worktree(&branch, path, head)?;
            session::create_draft(&Repo::open(path)?, id, &after)?;
        } else if create {
            session::create_draft(repo, id, &after)?;
        } else {
            let (current, raw) = load(repo, id)?;
            if current.count != 0 || raw != before {
                return Err("draft changed; preview again".into());
            }
            if keep {
                let mut tmp =
                    tempfile::NamedTempFile::new_in(path.parent().ok_or("missing plan directory")?)
                        .map_err(|e| e.to_string())?;
                let mode = path.metadata().map_err(|e| e.to_string())?.permissions();
                tmp.write_all(after.as_bytes())
                    .and_then(|_| tmp.as_file().set_permissions(mode))
                    .and_then(|_| tmp.as_file().sync_all())
                    .map_err(|e| e.to_string())?;
                tmp.persist(path).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(path).map_err(|e| e.to_string())?;
            }
        }
    }
    let next_digest = next.as_ref().map(|s| &s.digest);
    let mode = if write.apply { "applied" } else { "preview" };
    let text = format!(
        "{mode} · {} · {relative}\n{} → {}\n{diff}",
        dispatcher.display(),
        digest.as_deref().unwrap_or("new"),
        next_digest.map(String::as_str).unwrap_or("removed")
    );
    session::emit(
        json,
        json!({"session":id,"dispatcher":dispatcher,"path":relative,"applied":write.apply,"digest":digest,
        "next_digest":next_digest,"diff":diff}),
        text,
    );
    Ok(())
}
