//! Markdown file operations. Preparatory inputs remain editable until approval;
//! after that, only a currently assigned task can change its own attachments.
use super::{Artifact, briefed, combined, hash, preparation, read, write};
use crate::{
    Result,
    git::{self, Blobs, PLAN_LIMIT, Repo},
    legacy, model, session,
};
use clap::{Args, Subcommand};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Command {
    /// List session Markdown files and their content digests.
    List { session: String },
    /// Read one Markdown file and its current digest.
    #[command(visible_alias = "read")]
    Show { session: String, name: String },
    /// Create a new artifact from --file FILE (or - for stdin).
    #[command(visible_alias = "create")]
    Add {
        session: String,
        name: String,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        apply: bool,
    },
    /// Replace an editable artifact or regenerate validation.md.
    Update {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Remove one committed, recoverable artifact.
    #[command(visible_alias = "delete")]
    Remove(Edit),
}

#[derive(Args)]
pub struct Edit {
    session: String,
    name: String,
    /// Current content digest from show or preview.
    #[arg(long)]
    digest: Option<String>,
    #[arg(long)]
    apply: bool,
}

pub(super) fn input(file: &Path) -> Result<String> {
    let raw = if file == Path::new("-") {
        let mut raw = String::new();
        std::io::stdin()
            .take(PLAN_LIMIT as u64 + 1)
            .read_to_string(&mut raw)
            .map_err(|e| e.to_string())?;
        raw
    } else {
        session::read(file, PLAN_LIMIT)?
    };
    if raw.len() > PLAN_LIMIT || raw.trim().is_empty() || raw.contains('\0') {
        return Err("expected nonempty UTF-8 Markdown up to 2 MiB".into());
    }
    Ok(raw)
}

fn filename(name: &str) -> Result<String> {
    let stem = name.strip_suffix(".md").unwrap_or(name);
    if stem.len() > 200 || stem.split('.').any(|part| model::id(part).is_err()) {
        return Err("expected one session Markdown filename".into());
    }
    let name = format!("{stem}.md");
    let lower = name.to_ascii_lowercase();
    if name != lower && super::RECORDS.contains(&lower.as_str()) {
        return Err("use the canonical lowercase artifact name".into());
    }
    Ok(name)
}

fn phase(name: &str) -> bool {
    matches!(name, "brainstorm.md" | "research.md" | "plan.md")
}

fn names(repo: &Repo, id: &str, rev: Option<&str>) -> Result<Vec<String>> {
    let prefix = session::prefix(id);
    let files = if let Some(rev) = rev {
        let start = format!("{prefix}/");
        repo.run(&["ls-tree", "-z", "--name-only", rev, "--", &start])?
            .split_terminator('\0')
            .filter_map(|s| s.strip_prefix(&start))
            .map(String::from)
            .collect()
    } else {
        let dir = repo.root.join(prefix);
        crate::install::parents(&dir, false)?;
        session::entries(&dir)?
    };
    Ok(files.into_iter().filter(|s| s.ends_with(".md")).collect())
}

fn content(
    repo: &Repo,
    id: &str,
    rev: Option<&str>,
    file: &str,
    blobs: &mut Blobs,
) -> Result<String> {
    optional(repo, id, rev, file, blobs)?.ok_or_else(|| format!("missing {file}"))
}

fn optional(
    repo: &Repo,
    id: &str,
    rev: Option<&str>,
    file: &str,
    blobs: &mut Blobs,
) -> Result<Option<String>> {
    if let Some(rev) = rev {
        blobs.read(rev, &format!("{}/{file}", session::prefix(id)), PLAN_LIMIT)
    } else {
        read(&session::local_dir(repo, id, false)?, file)
    }
}

pub(super) fn attachments(
    repo: &Repo,
    id: &str,
    rev: Option<&str>,
) -> Result<BTreeMap<String, String>> {
    let mut blobs = Blobs::open(&repo.root)?;
    let mut extra = BTreeMap::new();
    for file in names(repo, id, rev)? {
        if !super::RECORDS.contains(&file.as_str()) {
            let raw = content(repo, id, rev, &file, &mut blobs)?;
            extra.insert(format!("{}/{file}", session::prefix(id)), hash(&raw));
        }
    }
    Ok(extra)
}

/// The path and text of every file that a person or an agent wrote for the
/// session: all but the generated report and records. A native plan is one.
pub(super) fn inputs(repo: &Repo, id: &str, rev: Option<&str>) -> Result<Vec<(String, String)>> {
    let mut blobs = Blobs::open(&repo.root)?;
    let mut files = names(repo, id, rev)?;
    files.retain(|file| !matches!(file.as_str(), "validation.md" | "status.md" | "aborted.md"));
    let mut inputs = files
        .into_iter()
        .map(|file| Ok((content(repo, id, rev, &file, &mut blobs)?, file)))
        .collect::<Result<Vec<_>>>()?;
    if rev.is_none() && !repo.root.join(session::prefix(id)).exists() {
        return Ok(vec![]);
    }
    // Only a delegated session has a link to its parent.
    for file in ["plan.toml", "parent.json"] {
        if let Some(raw) = optional(repo, id, rev, file, &mut blobs)? {
            inputs.push((raw, file.into()));
        }
    }
    let path = |file| format!("{}/{file}", session::prefix(id));
    Ok(inputs
        .into_iter()
        .map(|(raw, file)| (path(file), raw))
        .collect())
}

fn inspect(repo: &Repo, id: &str, name: Option<&str>, json: bool) -> Result<()> {
    model::id(id)?;
    let local = git::branch_session(&repo.branch).is_some_and(|(s, _)| s == id);
    let head = if local {
        repo.rev("HEAD")?
    } else {
        repo.rev(&format!("refs/heads/forge/{id}/session"))?
    };
    let rev = (!local).then_some(head.as_str());
    let mut blobs = Blobs::open(&repo.root)?;
    if let Some(name) = name {
        let file = filename(name)?;
        let raw = content(repo, id, rev, &file, &mut blobs)?;
        let digest = hash(&raw);
        session::emit(
            json,
            json!({"session":id,"revision":head,"local":local,"artifact":file,
            "content":raw,"digest":digest,"bytes":raw.len()}),
            format!("{file} · {digest}\n{raw}"),
        );
    } else {
        let mut rows = vec![];
        let mut text = String::new();
        for file in names(repo, id, rev)? {
            let raw = content(repo, id, rev, &file, &mut blobs)?;
            let digest = hash(&raw);
            text.push_str(&format!("{file}\t{}\t{digest}\n", raw.len()));
            rows.push(json!({"artifact":file,"digest":digest,"bytes":raw.len()}));
        }
        session::emit(
            json,
            json!({"session":id,"revision":head,"local":local,"artifacts":rows}),
            text,
        );
    }
    Ok(())
}

fn editable(repo: &Repo, id: &str, file: &str, dir: &Path, head: &str) -> Result<bool> {
    let (session, task) = git::branch_session(&repo.branch)
        .filter(|(s, _)| *s == id)
        .ok_or("use the matching dispatcher or assigned task checkout")?;
    let mut blobs = Blobs::open(&repo.root)?;
    for marker in ["plan.toml", "aborted.md"] {
        if read(dir, marker)?.is_some()
            || blobs
                .read(
                    head,
                    &format!("{}/{marker}", session::prefix(id)),
                    PLAN_LIMIT,
                )?
                .is_some()
        {
            return Err(format!("preserving session with {marker}"));
        }
    }
    if task.is_some()
        || !session::entries(&dir.join("events"))?.is_empty()
        || !session::event_names(repo, head, id, true)?.is_empty()
    {
        if super::RECORDS.contains(&file) {
            return Err("approved workflow inputs and records are frozen".into());
        }
        crate::operations::require_owned_edit(
            repo,
            session,
            &format!("{}/{file}", session::prefix(id)),
        )?;
        return Ok(false);
    }
    if read(dir, "status.md")?.is_some()
        || blobs
            .read(
                head,
                &format!("{}/status.md", session::prefix(id)),
                PLAN_LIMIT,
            )?
            .is_some()
        || read(dir, "validation.md")?.is_some_and(|s| !s.starts_with(super::validation::MARKER))
    {
        return Err("preserving historical session records".into());
    }
    if let Some(plan) = read(dir, "plan.md")? {
        // A combined brief replaces research.md; without either it is legacy.
        let prepared = match read(dir, "brainstorm.md")? {
            Some(brainstorm) => read(dir, "research.md")?.is_some() || combined(&brainstorm),
            None => false,
        };
        if !prepared
            || legacy::parse(&plan).is_ok_and(|plan| plan.statuses.values().any(|s| s != "pending"))
        {
            return Err("preserving historical plan".into());
        }
    }
    Ok(true)
}

fn check_change(dir: &Path, file: &str, after: Option<&str>) -> Result<()> {
    if let Some(raw) = after {
        match file {
            "brainstorm.md" => {
                preparation(raw, None)?;
                // A planned combined brief must keep its direction and code map.
                if read(dir, "plan.md")?.is_some() {
                    briefed(raw, read(dir, "research.md")?.as_deref())?;
                }
            }
            "research.md" => preparation(
                &read(dir, "brainstorm.md")?.ok_or("run brainstorm first")?,
                Some(raw),
            )?,
            "plan.md" => {
                let plan = legacy::parse(raw)?;
                if plan.statuses.values().any(|s| s != "pending") {
                    return Err("draft tasks must be pending".into());
                }
            }
            _ => {}
        }
    } else {
        let downstream: &[&str] = match file {
            "brainstorm.md" => &["research.md", "plan.md", "validation.md"],
            "research.md" => &["plan.md", "validation.md"],
            "plan.md" => &["validation.md"],
            _ => &[],
        };
        for other in downstream {
            if read(dir, other)?.is_some() {
                return Err(format!("remove dependent {other} first"));
            }
        }
    }
    Ok(())
}

pub fn run(path: &Path, cmd: Command, json: bool) -> Result<()> {
    let repo = Repo::open(path)?;
    command(path, &repo, cmd, json).map_err(|e| session::conceal(&repo, e))
}

fn command(path: &Path, repo: &Repo, cmd: Command, json: bool) -> Result<()> {
    let (edit, source, create, remove) = match cmd {
        Command::List { session } => return inspect(repo, &session, None, json),
        Command::Show { session, name } => return inspect(repo, &session, Some(&name), json),
        Command::Add {
            session,
            name,
            file,
            apply,
        } => (
            Edit {
                session,
                name,
                apply,
                digest: None,
            },
            file,
            true,
            false,
        ),
        Command::Update { edit, file } => (edit, file, false, false),
        Command::Remove(edit) => (edit, None, false, true),
    };
    let id = &edit.session;
    model::id(id)?;
    let file = filename(&edit.name)?;
    let name = file.as_str();
    if matches!(name, "status.md" | "aborted.md") {
        return Err("dispatcher-owned record; use execute or abort".into());
    }
    if create && phase(name) {
        return super::artifact(
            path,
            Artifact {
                session: edit.session,
                file: source.ok_or("provide --file FILE")?,
                apply: edit.apply,
            },
            name,
            json,
        );
    }
    let dir = repo.root.join(session::prefix(id));
    crate::install::parents(&dir, false)?;
    let generated = name == "validation.md" && !remove;
    let _guard = (edit.apply && !generated)
        .then(|| session::lock(repo))
        .transpose()?;
    let head = repo.rev("HEAD")?;
    let draft = editable(repo, id, name, &dir, &head)?;
    let before = read(&dir, name)?;
    if create && before.is_some() {
        return Err(format!("preserving existing {name}"));
    }
    if !create && before.is_none() {
        return Err(format!("missing {name}"));
    }
    let digest = before.as_deref().map(hash);
    if !create && edit.apply && edit.digest.is_none() {
        return Err("preview first; --apply requires --digest".into());
    }
    if edit.digest.is_some() && edit.digest != digest {
        return Err("stale artifact digest; preview again".into());
    }
    if generated {
        if source.is_some() {
            return Err("validation.md is generated; omit --file".into());
        }
        return super::validate(path, id, edit.apply, edit.digest.as_deref(), json);
    }
    let relative = format!("{}/{name}", session::prefix(id));
    let after = if remove {
        let committed = Blobs::open(&repo.root)?.read(&head, &relative, PLAN_LIMIT)?;
        if committed != before
            || !repo
                .run(&["status", "--porcelain", "--", &relative])?
                .is_empty()
        {
            return Err("removal requires a clean committed artifact".into());
        }
        None
    } else {
        let raw = input(&source.ok_or("provide --file FILE")?)?;
        Some(if phase(name) {
            raw.replace("\r\n", "\n")
        } else {
            raw
        })
    };
    if before == after {
        return Err("no changes to artifact".into());
    }
    if let Some(raw) = &after {
        session::scan_file(repo, id, name, raw)?;
    }
    check_change(&dir, name, after.as_deref())?;
    let diff = session::difference(
        repo,
        id,
        name,
        before.as_deref().unwrap_or_default(),
        after.as_deref().unwrap_or_default(),
    )?;
    let stale = draft && name != "validation.md" && read(&dir, "validation.md")?.is_some();
    if edit.apply {
        if repo.rev("HEAD")? != head
            || Repo::open(&repo.root)?.branch != repo.branch
            || read(&dir, name)? != before
        {
            return Err("checkout or artifact changed; preview again".into());
        }
        if let Some(raw) = &after {
            let dir = session::local_dir(repo, id, true)?;
            write(&dir, name, before.as_deref(), raw)?;
        } else {
            fs::remove_file(dir.join(name)).map_err(|e| e.to_string())?;
        }
    }
    let next = after.as_deref().map(hash);
    let mut text = format!(
        "{} · {relative}\n{} → {}\n{diff}",
        if edit.apply { "applied" } else { "preview" },
        digest.as_deref().unwrap_or("new"),
        next.as_deref().unwrap_or("removed")
    );
    if stale {
        text.push_str("\nRevalidate before approval.");
    }
    session::emit(
        json,
        json!({"session":id,"revision":head,"artifact":name,"path":relative,
        "applied":edit.apply,"digest":digest,"next_digest":next,"diff":diff,"revalidate":stale}),
        text,
    );
    Ok(())
}
