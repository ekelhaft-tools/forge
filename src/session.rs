use crate::events::{Action, State};
use crate::git::{Blobs, EVENT_LIMIT, PLAN_LIMIT, Repo};
use crate::secrets::{Exceptions, Report, Scanner};
use crate::{Command, Control, Result, model};
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const STARTER: &str = r#"version = 1
title = "First session"
supersedes = []

[[task]]
id = "T1"
title = "Document the change"
kind = "docs"
depends = []
owns = ["README.md"]
verify = ["docs"]
"#;

pub fn prefix(session: &str) -> String {
    format!(".forge/sessions/{session}")
}

pub(crate) fn local_dir(repo: &Repo, session: &str, create: bool) -> Result<PathBuf> {
    model::id(session)?;
    let mut path = repo.root.clone();
    for sub in [".forge", "sessions", session] {
        path.push(sub);
        if create && !path.try_exists().map_err(|e| e.to_string())? {
            fs::create_dir(&path).map_err(|e| e.to_string())?;
        }
        require_directory(&path)?;
    }
    Ok(path)
}

/// How many findings an error names.
const FINDINGS: usize = 5;

fn require_directory(path: &Path) -> Result<()> {
    if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        Ok(())
    } else {
        Err(format!(
            "expected a real session directory at {}",
            path.display()
        ))
    }
}

pub fn read(path: &Path, limit: usize) -> Result<String> {
    let metadata = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(format!("invalid or oversized record: {}", path.display()));
    }
    let mut raw = String::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(limit as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() > limit {
        return Err("record grew while reading".into());
    }
    Ok(raw)
}

pub fn read_reply(path: &Path) -> Result<String> {
    let limit = PLAN_LIMIT * 2;
    if path != Path::new("-") {
        return read(path, limit);
    }
    let mut raw = String::new();
    std::io::stdin()
        .take(limit as u64 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() > limit {
        return Err("oversized reply".into());
    }
    Ok(raw)
}

/// Publish an edit only while the reviewed regular file still matches.
pub fn replace(path: &Path, before: &str, after: &str) -> Result<()> {
    let dir = path.parent().ok_or("missing file parent")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    let mode = path
        .symlink_metadata()
        .map_err(|e| e.to_string())?
        .permissions();
    tmp.write_all(after.as_bytes())
        .and_then(|_| tmp.as_file().set_permissions(mode))
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if read(path, PLAN_LIMIT)? != before {
        return Err(format!(
            "{} changed; refresh before writing",
            path.display()
        ));
    }
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Whether [`write_new`] uses this name until a file is complete. A crash can
/// leave one behind.
fn unpublished(name: &str) -> bool {
    name.starts_with(".forge-") && name.ends_with(".tmp")
}

pub(crate) fn entries(dir: &Path) -> Result<Vec<String>> {
    if !dir.try_exists().map_err(|e| e.to_string())? {
        return Ok(vec![]);
    }
    require_directory(dir)?;
    let mut names = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|entry| {
            entry
                .map_err(|e| e.to_string())?
                .file_name()
                .into_string()
                .map_err(|_| "invalid event name".to_string())
        })
        .collect::<Result<Vec<_>>>()?;
    names.retain(|name| !unpublished(name));
    names.sort();
    Ok(names)
}

pub fn event_names(repo: &Repo, rev: &str, id: &str, markdown: bool) -> Result<Vec<String>> {
    let dir = format!("{}/events/", prefix(id));
    let legacy = format!(
        "{}/{}",
        prefix(id),
        if markdown { "plan.toml" } else { "plan.md" }
    );
    let out = repo.run(&["ls-tree", "-z", "--name-only", rev, "--", &dir, &legacy])?;
    out.split_terminator('\0')
        .filter(|s| !s.strip_prefix(&dir).is_some_and(unpublished))
        .map(|s| {
            if s == legacy {
                return Err("committed legacy sessions are read-only".into());
            }
            s.strip_prefix(&dir)
                .map(String::from)
                .ok_or_else(|| "unexpected event path".into())
        })
        .collect()
}

pub fn committed(repo: &Repo, blobs: &mut Blobs, id: &str, rev: &str, raw: &str) -> Result<State> {
    let mut state = State::draft(id, raw)?;
    for name in event_names(repo, rev, id, false)? {
        let path = format!("{}/events/{name}", prefix(id));
        let event = blobs
            .read(rev, &path, EVENT_LIMIT)?
            .ok_or("missing committed event")?;
        state.replay(&name, &event)?;
    }
    Ok(state)
}

pub fn local(repo: &Repo, id: &str) -> Result<State> {
    if repo
        .root
        .join(prefix(id))
        .join("plan.md")
        .symlink_metadata()
        .is_ok()
    {
        return crate::workflow::local(repo, id);
    }
    local_with_source(repo, id).map(|(state, _)| state)
}

pub fn local_with_source(repo: &Repo, id: &str) -> Result<(State, String)> {
    let dir = local_dir(repo, id, false)?;
    if dir.join("plan.md").symlink_metadata().is_ok() {
        return Err("legacy sessions are read-only; choose a fresh session name".into());
    }
    let raw = read(&dir.join("plan.toml"), PLAN_LIMIT)?;
    let mut state = State::draft(id, &raw)?;
    let events = dir.join("events");
    let names = entries(&events)?;
    if !names.starts_with(&event_names(repo, "HEAD", id, false)?) {
        return Err("committed event history was removed or rewritten".into());
    }
    for name in names {
        state.replay(&name, &read(&events.join(&name), EVENT_LIMIT)?)?;
    }
    Ok((state, raw))
}

pub fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    // A reader sees the complete immutable file or no entry, never a partial
    // JSON record. The temporary file is next to it, because the directory
    // can be a mount of its own.
    let mut builder = tempfile::Builder::new();
    builder.prefix(".forge-").suffix(".tmp");
    // Readable as any other new file: the umask still applies.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let failed = |e: std::io::Error| format!("could not publish {name}: {e}");
    let mut tmp = builder.tempfile_in(dir).map_err(failed)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(failed)?;
    tmp.persist_noclobber(dir.join(name))
        .map_err(|e| failed(e.error))?;
    Ok(())
}

pub fn lock(repo: &Repo) -> Result<File> {
    lock_named(repo, "forge-writer.lock")
}

/// Keep another run from issuing the same packets while the writer lock
/// is released for an external check. Pause and abort remain available.
pub fn run_lock(repo: &Repo) -> Result<File> {
    lock_named(repo, "forge-run.lock")
}

fn lock_named(repo: &Repo, name: &str) -> Result<File> {
    let common = repo.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(Path::new(common.trim_end_matches('\n')).join(name))
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("dispatcher lock: {name}: {e}"))?;
    Ok(file)
}

pub fn emit(json: bool, value: serde_json::Value, text: String) {
    if json {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

pub fn branch(id: &str, task: &str) -> String {
    format!("forge/{id}/task/{task}")
}

pub fn submission(repo: &Repo, state: &State, task: &str) -> Result<(String, Vec<String>)> {
    if state.progress(task)?.child.is_some() {
        return Err("delegated task: integrate its completed child instead".into());
    }
    let base = state
        .progress(task)?
        .base
        .as_deref()
        .ok_or("task has not been claimed")?;
    let revision = if state.direct(task) {
        direct_revision(repo, state, task, &repo.rev("HEAD")?)?
    } else {
        repo.rev(&format!("refs/heads/{}", branch(&state.session, task)))?
    };
    let files = delta(repo, state, task, base, &revision)?;
    Ok((revision, files))
}

/// Workflow commits are interleaved with code on a sequential branch.
/// Pin the last code commit, never a later verification/review record.
pub fn direct_revision(repo: &Repo, state: &State, task: &str, head: &str) -> Result<String> {
    let base = state
        .progress(task)?
        .base
        .as_deref()
        .ok_or("missing claim base")?;
    repo.ancestor(base, head)?;
    let range = format!("{base}..{head}");
    let excluded =
        crate::workflow::RECORDS.map(|file| format!(":(exclude){}/{file}", prefix(&state.session)));
    let mut args = vec!["log", "-1", "--format=%H", &range, "--", "."];
    args.extend(excluded.iter().map(String::as_str));
    let rev = repo.run(&args)?;
    Ok(if rev.trim().is_empty() {
        base.into()
    } else {
        rev.trim().into()
    })
}

pub fn delta(
    repo: &Repo,
    state: &State,
    name: &str,
    base: &str,
    revision: &str,
) -> Result<Vec<String>> {
    let task = state.plan.task(name)?;
    if !state.direct(name) {
        return repo.delta(base, revision, task);
    }
    let dir = prefix(&state.session);
    let mut files = repo.changed(base, revision)?;
    files.retain(|p| !crate::workflow::metadata(&dir, p));
    if files.is_empty() {
        return Err("empty task delta".into());
    }
    if let Some(path) = files.iter().find(|p| !task.owns.contains(p)) {
        return Err(format!("{name} does not own {path:?}"));
    }
    Ok(files)
}

/// Write one event. Its texts get no exceptions from the secret scan, because
/// whoever writes them can reword them.
pub fn record(repo: &Repo, state: &mut State, action: Action) -> Result<String> {
    let texts = action.texts()?;
    if !texts.is_empty() {
        let fields: Vec<_> = texts.iter().map(|(name, text)| (*name, &**text)).collect();
        Scanner::open(&crate::plugins::roots(repo)?)?.fields(&fields)?;
    }
    let phase = state.phase();
    let raw = state.encode(action)?;
    let digest = blake3::hash(raw.as_bytes()).to_hex();
    let filename = format!("{:08}-{digest}.json", state.count + 1);
    state.replay(&filename, &raw)?;
    if state.workflow.is_some() {
        let event: crate::events::Event = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        crate::workflow::project(repo, state, &event.action, phase)?;
    }
    let dir = local_dir(repo, &state.session, false)?.join("events");
    if !dir.try_exists().map_err(|e| e.to_string())? {
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    require_directory(&dir)?;
    write_new(&dir, &filename, raw.as_bytes())?;
    Ok(raw)
}

/// What the exceptions for an approval allow, without private names.
pub fn exceptions(exceptions: &[crate::secrets::Exception]) -> Vec<String> {
    let mut shown = vec![];
    for e in exceptions {
        for found in &e.findings {
            let place = crate::integration::printable(&found.place);
            shown.push(format!("{place}: {} allowed: {}", found.rule, e.reason));
        }
        if e.private > 0 {
            let names = if e.private == 1 { "name" } else { "names" };
            shown.push(format!(
                "{} private {names} allowed: {}",
                e.private, e.reason
            ));
        }
    }
    shown
}

/// Write an approval, then put the private names it counts in force.
fn approve(
    repo: &Repo,
    state: &mut State,
    action: Action,
    grant: Option<crate::secrets::Grant>,
    json: bool,
) -> Result<()> {
    let raw = record(repo, state, action)?;
    if let (Some(grant), Some(event)) = (grant, &state.last) {
        grant.recorded(event)?;
    }
    show(state, &raw, json);
    Ok(())
}

fn append(repo: &Repo, state: &mut State, action: Action, json: bool) -> Result<()> {
    let raw = record(repo, state, action)?;
    show(state, &raw, json);
    Ok(())
}

/// Print an event that was written.
fn show(state: &State, raw: &str, json: bool) {
    if json {
        print!("{raw}");
    } else {
        println!(
            "{} · {} · event {} · plan {}",
            state.session,
            state.phase(),
            state.count,
            state.digest
        );
    }
}

/// What providers delivered for a manual submission or review in the task's
/// current round, by handoff or execute. Never fails the command.
fn delivered(repo: &Repo, state: &State, task: &str, role: &str) -> crate::plugins::Context {
    let place = || {
        let trees = repo.worktrees(&Repo::refs(&repo.root)?)?;
        crate::placement::Placement::inspect(repo, &trees)
    };
    crate::plugins::context(
        place,
        &crate::plugins::Wanted {
            session: &state.session,
            task,
            role,
            round: state.round(task),
            request_id: None,
        },
    )
}

/// Only inspect evidence at the pinned commit. An advancing upstream is
/// fine, but a discarded pin or a missing integration is not.
fn gate(repo: &Repo, gate: &model::Gate, base: &str) -> Result<()> {
    let tip = repo.rev(&format!("refs/heads/forge/{}/session", gate.session))?;
    repo.ancestor(&gate.revision, &tip)?;
    let mut blobs = Blobs::open(&repo.root)?;
    let path = format!("{}/plan.toml", prefix(&gate.session));
    let raw = blobs
        .read(&gate.revision, &path, PLAN_LIMIT)?
        .ok_or("gate requires a native plan")?;
    let upstream = committed(repo, &mut blobs, &gate.session, &gate.revision, &raw)?;
    if matches!(upstream.phase(), "aborted" | "paused") {
        return Err(upstream.phase().into());
    }
    if let Some(task) = &gate.task {
        let progress = upstream.progress(task)?;
        let revision = progress.integrated.as_deref().ok_or("task not completed")?;
        repo.ancestor(
            progress.revision.as_deref().ok_or("missing submission")?,
            revision,
        )?;
        repo.ancestor(revision, &gate.revision)?;
        repo.ancestor(revision, base)?;
    } else {
        if !matches!(upstream.phase(), "complete" | "archived") {
            return Err("upstream session not complete".into());
        }
        repo.ancestor(&gate.revision, base)?;
    }
    Ok(())
}

pub fn blockers(repo: &Repo, state: &State, base: &str) -> Vec<String> {
    let mut out = vec![];
    if let Some(contract) = &state.workflow
        && state.approved_by.is_some()
    {
        out.extend(crate::workflow::dispatcher_delta(repo, state, base, &contract.base).err());
    }
    if let Some(reason) = &state.plan.hold {
        out.push(format!("plan on hold: {reason}"));
    }
    if state.count == 0 && state.workflow.is_none() {
        out.extend(state.plan.publication_blockers());
        // A native plan cannot pin the repository default, so it must declare it.
        match crate::review::Config::at(repo, base) {
            Ok(Some(config)) if config.cross_family && state.plan.review.is_none() => {
                out.push(format!(
                    "{} requires cross-family review; declare review = \"cross-family\"",
                    crate::review::FILE
                ));
            }
            Err(error) => out.push(error),
            _ => {}
        }
        // Answers live in plan.toml under [constitution]; the approved plan
        // digest covers exceptions, so only missing or invalid answers block.
        match crate::constitution::Constitution::at(repo, base) {
            Ok(found) => {
                let owned: Vec<String> = state
                    .plan
                    .tasks
                    .iter()
                    .flat_map(|t| t.owns.clone())
                    .collect();
                let answers = Some(&state.plan.constitution);
                out.extend(
                    crate::constitution::review(found.as_ref(), answers, &owned)
                        .into_iter()
                        .filter(|issue| issue.error)
                        .map(|issue| format!("{}: {}", crate::constitution::FILE, issue.message)),
                );
            }
            Err(error) => out.push(error),
        }
    }
    if state.workflow.is_none() && !matches!(state.phase(), "archived" | "complete" | "aborted") {
        match crate::workflow::requires_markdown(repo, base) {
            Ok(true) => out.push("the repository requires the validated plan.md workflow".into()),
            Err(error) => out.push(error),
            Ok(false) => {}
        }
    }
    for requirement in &state.plan.gates {
        if let Err(e) = gate(repo, requirement, base) {
            out.push(format!(
                "{} / {} @ {}: {e}",
                requirement.session,
                requirement.task.as_deref().unwrap_or("all"),
                requirement.revision
            ));
        }
    }
    if let Some(source) = &state.plan.migration {
        let check = || -> Result<()> {
            repo.ancestor(&source.revision, base)?;
            let path = format!("{}/plan.md", prefix(&source.source));
            let raw = Blobs::open(&repo.root)?
                .read(&source.revision, &path, PLAN_LIMIT)?
                .ok_or("missing source plan")?;
            if blake3::hash(raw.as_bytes()).to_hex().as_str() != source.digest {
                return Err("migration digest mismatch".into());
            }
            Ok(())
        };
        if let Err(e) = check() {
            out.push(e);
        }
    }
    out
}

/// The actor mapping that applies to a write: pinned at validation for a
/// Markdown session, otherwise committed at the dispatcher revision.
pub fn families(
    repo: &Repo,
    state: &State,
    head: &str,
) -> Result<std::collections::BTreeMap<String, String>> {
    if let Some(contract) = &state.workflow {
        return Ok(contract.families.clone());
    }
    Ok(crate::review::Config::at(repo, head)?
        .map(|config| config.families)
        .unwrap_or_default())
}

pub fn require_gates(repo: &Repo, state: &State, base: &str) -> Result<()> {
    let errors = blockers(repo, state, base);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub fn claim_base(repo: &Repo, state: &State, task: &str, head: &str) -> Result<()> {
    state.ready(task)?;
    task_gates(repo, state.plan.task(task)?, head)?;
    for d in state.before(task)? {
        let dependency = state.progress(d)?;
        let revision = dependency
            .integrated
            .as_deref()
            .ok_or("missing integration")?;
        if dependency.child.is_some() {
            repo.ancestor(
                dependency
                    .revision
                    .as_deref()
                    .ok_or("missing accepted child revision")?,
                revision,
            )?;
        }
        repo.ancestor(revision, head)
            .map_err(|_| format!("base does not contain {d}"))?;
    }
    Ok(())
}

pub fn task_gates(repo: &Repo, task: &model::Task, head: &str) -> Result<()> {
    for requirement in &task.gates {
        gate(repo, requirement, head).map_err(|e| {
            format!(
                "{} requires {} @ {}: {e}",
                task.id, requirement.session, requirement.revision
            )
        })?;
    }
    Ok(())
}

pub fn preflight_draft(repo: &Repo, id: &str) -> Result<()> {
    model::id(id)?;
    if repo.branch != format!("forge/{id}/session") {
        return Err(format!(
            "run from the dispatcher checkout on forge/{id}/session"
        ));
    }
    if !repo
        .run(&["ls-tree", "--name-only", "HEAD", "--", &prefix(id)])?
        .is_empty()
    {
        return Err("session already exists in HEAD; choose a fresh session name".into());
    }
    let dir = repo.root.join(prefix(id));
    crate::install::parents(&dir, false)?;
    if !entries(&dir)?.is_empty() {
        return Err("session directory is not empty".into());
    }
    Ok(())
}

/// Refuse a session file with a secret or private name in its path or text,
/// or in the session's name. Previews call it too, before they print it.
pub fn scan_file(repo: &Repo, id: &str, name: &str, text: &str) -> Result<()> {
    scan_files(
        repo,
        id,
        &[(format!("{}/{name}", prefix(id)), text.to_owned())],
    )
}

/// The same for several files with their whole paths, or only for the name.
pub fn scan_files(repo: &Repo, id: &str, files: &[(String, String)]) -> Result<()> {
    let roots = crate::plugins::roots(repo)?;
    let scanner = Scanner::open(&roots)?;
    let mut report = Report::default();
    report.names(&scanner, id, []);
    for (path, text) in files {
        report.path(&scanner, "path", path);
        report.text(&scanner, path, text);
    }
    if report.split(None).0.is_empty() {
        return Ok(());
    }
    refuse(&report, &excepted(repo, id, &roots)?, " --file")
}

/// The difference for a preview. The new text was scanned before, but the
/// change can remove a secret, and the preview must not repeat it.
pub fn difference(repo: &Repo, id: &str, name: &str, before: &str, after: &str) -> Result<String> {
    let roots = crate::plugins::roots(repo)?;
    let scanner = Scanner::open(&roots)?;
    let mut report = Report::default();
    report.text(&scanner, &format!("{}/{name}", prefix(id)), before);
    if !report.split(None).0.is_empty()
        && let Some(found) = listed(&report, &excepted(repo, id, &roots)?)
    {
        return Ok(format!(
            "The difference is not shown, because the old text has {found}\n"
        ));
    }
    crate::git::draft_diff(before, after)
}

/// The exceptions for the files of a session in this checkout.
fn excepted(repo: &Repo, id: &str, roots: &[String]) -> Result<Exceptions> {
    // A task's checkout does not have the events after its claim.
    let on_dispatcher = repo.branch == format!("forge/{id}/session");
    let events = repo.root.join(prefix(id)).join("events");
    let state = if on_dispatcher && !entries(&events)?.is_empty() {
        Some(local(repo, id)?)
    } else {
        None
    };
    // Another session that cannot be read must not replace the finding.
    let graph = crate::graph::Graph::open(repo).ok();
    let node = graph.as_ref().and_then(|graph| graph.node(id).ok());
    Exceptions::load(roots, id, state.as_ref().or(node.map(|n| &n.state)))
}

/// Refuse to go on with a session that has a secret or private name in its
/// names, its commits since `base` or its checkout.
pub fn scan_history(repo: &Repo, state: &State, base: Option<&str>) -> Result<()> {
    let roots = crate::plugins::roots(repo)?;
    let scanner = Scanner::open(&roots)?;
    let id = &state.session;
    let tasks = state.plan.tasks.iter().map(|t| t.id.as_str());
    let report = crate::secrets::scan_session(&scanner, repo, id, tasks, base)?;
    refuse(&report, &Exceptions::load(&roots, id, Some(state))?, "")
}

/// Refuse to submit a task that has a secret or private name in its commits
/// since the claim or in its checkout. `repo` is the dispatcher checkout.
pub fn scan_task(repo: &Repo, state: &State, task: &str) -> Result<()> {
    let roots = crate::plugins::roots(repo)?;
    let scanner = Scanner::open(&roots)?;
    let report = crate::secrets::scan_task(&scanner, repo, state, task)?;
    let allowed = Exceptions::load(&roots, &state.session, Some(state))?;
    refuse(&report, &allowed, &format!(" --task {task}"))
}

/// Turn findings that are not allowed into an error. It says where they are
/// and which rule matched, never what. `option` is what `forge secrets allow`
/// needs to find them again.
fn refuse(report: &Report, allowed: &Exceptions, option: &str) -> Result<()> {
    for skipped in &report.unscanned {
        let place = crate::integration::printable(&skipped.place);
        eprintln!("forge: {place}: not scanned: {}", skipped.reason);
    }
    let Some(found) = listed(report, allowed) else {
        return Ok(());
    };
    let (findings, _) = report.split(Some(allowed));
    let mut advice: Vec<_> = findings.iter().map(|f| remedy(&f.place, option)).collect();
    advice.sort();
    advice.dedup();
    Err(format!(
        "the secret scan found {found}; {}",
        advice.join("; ")
    ))
}

/// The findings that are not allowed: where they are and which rule matched.
fn listed(report: &Report, allowed: &Exceptions) -> Option<String> {
    let (findings, _) = report.split(Some(allowed));
    let mut shown: Vec<_> = findings
        .iter()
        .take(FINDINGS)
        .map(|f| {
            let place = crate::integration::printable(&f.place);
            match f.matches {
                1 => format!("{place}: {}", f.rule),
                n => format!("{place}: {} ({n} matches)", f.rule),
            }
        })
        .collect();
    if findings.len() > FINDINGS {
        shown.push(format!("{} more", findings.len() - FINDINGS));
    }
    (!findings.is_empty()).then(|| shown.join(", "))
}

/// What to do about a finding at `place`.
pub fn remedy(place: &str, option: &str) -> String {
    match place {
        // Branches, paths and records repeat such a name.
        "path" | "name:session" => "choose another name, or allow a private one in this repository with `forge secrets add --except-here`".into(),
        _ => format!("remove it, or allow it with `forge secrets allow{option}`"),
    }
}

/// An error of a command that reads or writes sessions, unless it repeats a
/// secret or a private name: from an argument, a path or a file that was not
/// scanned yet.
pub fn conceal(repo: &Repo, mut error: String) -> String {
    conceal_all(repo, [&mut error]);
    error
}

/// The same for several errors, such as the blockers of a run.
pub fn conceal_all<'a>(repo: &Repo, errors: impl IntoIterator<Item = &'a mut String>) {
    // Without root commits the deny list applies in full.
    let roots = crate::plugins::roots(repo).unwrap_or_default();
    let scanner = Scanner::open(&roots);
    for error in errors {
        let scanner = match &scanner {
            Ok(scanner) => scanner,
            Err(broken) => {
                error.clone_from(broken);
                continue;
            }
        };
        let mut found = scanner.matches(error);
        // An escape in a quoted word can hide a name.
        found.extend(scanner.matches(&unescaped(error)));
        if let Some(found) = found.first() {
            *error = format!(
                "this error has a finding ({}) and is not shown; it can be in an argument, and `forge secrets check SESSION [TASK]` says where a session has one",
                found.rule
            );
        }
    }
}

/// The text without the numeric escapes of `{:?}`.
fn unescaped(text: &str) -> String {
    let mut parts = text.split("\\u{");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let escape = part.split_once('}').and_then(|(code, rest)| {
            let code = u32::from_str_radix(code, 16).ok()?;
            Some((char::from_u32(code)?, rest))
        });
        match escape {
            Some((c, rest)) => {
                // Quoting an error that quotes a path escapes the escape.
                out.truncate(out.trim_end_matches('\\').len());
                out.push(c);
                out += rest;
            }
            None => out += part,
        }
    }
    out.replace("\\0", "\0")
}

pub fn create_draft(repo: &Repo, id: &str, raw: &str) -> Result<String> {
    preflight_draft(repo, id)?;
    scan_file(repo, id, "plan.toml", raw)?;
    let dir = local_dir(repo, id, true)?;
    write_new(&dir, "plan.toml", raw.as_bytes())?;
    Ok(format!("{}/plan.toml", prefix(id)))
}

pub fn execute(repo: &Repo, cmd: Command, json: bool) -> Result<()> {
    perform(repo, cmd, json).map_err(|e| conceal(repo, e))
}

fn perform(repo: &Repo, cmd: Command, json: bool) -> Result<()> {
    use Command::*;
    let id = match &cmd {
        Init { session }
        | Plan {
            session: Some(session),
            action: None,
            ..
        }
        | Ready { session }
        | Approve { session, .. }
        | Claim { session, .. }
        | Worktree { session, .. }
        | Diff { session, .. }
        | Submit { session, .. }
        | Review { session, .. }
        | Verify { session, .. }
        | Complete { session, .. }
        | Archive { session }
        | Pause(Control { session, .. })
        | Resume(Control { session, .. })
        | Abort(Control { session, .. })
        | Release {
            control: Control { session, .. },
            ..
        } => session.clone(),
        _ => return Err("not a session command".into()),
    };
    model::id(&id)?;
    let expected = format!("forge/{id}/session");
    if repo.branch != expected {
        return Err(format!("run from the dispatcher checkout on {expected}"));
    }
    let _guard = if matches!(cmd, Ready { .. } | Diff { .. }) {
        None
    } else {
        Some(lock(repo)?)
    };
    if let Init { .. } = cmd {
        let path = create_draft(repo, &id, STARTER)?;
        emit(
            json,
            json!({"session":id,"path":path}),
            format!("Edit {path}, then run forge validate {id}"),
        );
        return Ok(());
    }
    let dir = local_dir(repo, &id, false)?;
    if let Abort(ref c) = cmd
        && dir.join("plan.toml").symlink_metadata().is_err()
        && entries(&dir.join("events"))?.is_empty()
        && event_names(repo, "HEAD", &id, true)?.is_empty()
    {
        return crate::workflow::abort(repo, c, json);
    }
    let mut state = local(repo, &id)?;
    if state.workflow.is_some() {
        match cmd {
            Approve {
                by,
                digest,
                base,
                ack_warnings,
                single_branch,
                gate_receipt,
                ..
            } => {
                let base =
                    base.ok_or("Markdown approval requires --base with the original commit")?;
                crate::workflow::approve(repo, &state, &base)?;
                let grant = crate::secrets::grant(repo, &state, &by)?;
                let action = Action::Authorized {
                    by,
                    digest,
                    base,
                    ack_warnings,
                    single_branch,
                    gate_receipt,
                    exceptions: grant.as_ref().map_or(vec![], |g| g.exceptions.clone()),
                };
                return approve(repo, &mut state, action, grant, json);
            }
            Pause(_) | Abort(_) | Resume(_) | Ready { .. } | Diff { .. } => {}
            _ => return Err("use execute for validated Markdown sessions".into()),
        }
    }
    if let Claim { task, .. } = &cmd {
        state.ready(task)?;
    }
    let graph = crate::graph::Graph::open(repo)?;
    let head = repo.rev("HEAD")?;
    let parent_check = graph.check_parents(repo, &state, &head);
    if !matches!(
        cmd,
        Ready { .. } | Diff { .. } | Pause(_) | Abort(_) | Release { .. }
    ) {
        parent_check.clone()?;
    }
    if let Claim { task, .. }
    | Worktree { task, .. }
    | Submit { task, .. }
    | Complete { task, .. }
    | Review { task, .. }
    | Verify { task, .. } = &cmd
    {
        let spec = state.plan.task(task)?;
        graph.check_scope(&state, spec)?;
        task_gates(repo, spec, &head)?;
    }
    if matches!(
        cmd,
        Plan { .. } | Approve { .. } | Claim { .. } | Worktree { .. } | Resume(_) | Complete { .. }
    ) {
        require_gates(repo, &state, &repo.rev("HEAD")?)?;
    }
    if let Review { task, revision, .. } | Verify { task, revision, .. } = &cmd
        && repo.rev(&format!("refs/heads/{}", branch(&id, task)))? != *revision
    {
        return Err("not the active submission: task branch has moved".into());
    }
    // What a plan and its approval take over stays in the history, and an
    // archived session is finished.
    if matches!(cmd, Plan { .. } | Approve { .. } | Archive { .. }) {
        scan_history(repo, &state, None)?;
    }
    let action = match cmd {
        Pause(c) => Action::Paused {
            by: c.by,
            reason: c.reason,
        },
        Resume(c) => Action::Resumed {
            by: c.by,
            reason: c.reason,
        },
        Abort(c) => Action::Aborted {
            by: c.by,
            reason: c.reason,
        },
        Release { control: c, task } => {
            if repo.task_refs(&id)?.contains_key(&task)
                || repo
                    .worktrees(&Repo::refs(&repo.root)?)?
                    .iter()
                    .any(|w| w.branch.as_deref() == Some(&branch(&id, &task)))
            {
                return Err(
                    "task branch or checkout still exists; preserve and reconcile it".into(),
                );
            }
            Action::Released {
                by: c.by,
                reason: c.reason,
                task,
            }
        }
        Ready { .. } => {
            let mut blockers = blockers(repo, &state, &head);
            blockers.extend(parent_check.err());
            let refs = repo.task_refs(&id)?;
            let mut ready = vec![];
            let mut waiting = std::collections::BTreeMap::new();
            for name in state.tasks.keys() {
                match claim_base(repo, &state, name, &head).and_then(|_| {
                    graph.check_scope(&state, state.plan.task(name)?)?;
                    if refs.contains_key(name) {
                        return Err("existing task branch; reconcile before claiming".into());
                    }
                    if blockers.is_empty() {
                        Ok(())
                    } else {
                        Err("blocked".into())
                    }
                }) {
                    Ok(()) => ready.push(name),
                    Err(reason) => {
                        waiting.insert(name, reason);
                    }
                }
            }
            if json {
                println!(
                    "{}",
                    json!({"session":id,"hold":state.plan.hold,"blockers":blockers,"ready":ready,"unavailable":waiting})
                );
            } else {
                for reason in blockers {
                    println!("{reason}");
                }
                for t in ready {
                    println!("{t}\tready");
                }
                for (t, reason) in waiting {
                    println!("{t}\t{reason}");
                }
            }
            return Ok(());
        }
        Plan { .. } => Action::Published,
        Approve {
            by,
            digest,
            ack_warnings,
            ..
        } => {
            let grant = crate::secrets::grant(repo, &state, &by)?;
            if !ack_warnings && let Some(grant) = &grant {
                let allowed = exceptions(&grant.exceptions).join(", ");
                return Err(format!(
                    "the approval takes over exceptions, so it needs --ack-warnings: {allowed}"
                ));
            }
            let action = Action::Approved {
                by,
                digest,
                exceptions: grant.as_ref().map_or(vec![], |g| g.exceptions.clone()),
            };
            return approve(repo, &mut state, action, grant, json);
        }
        Claim { task, by, .. } => {
            let base = repo.rev("HEAD")?;
            claim_base(repo, &state, &task, &base)?;
            if repo.task_refs(&id)?.contains_key(&task) {
                return Err("existing task branch; reconcile before claiming".into());
            }
            let dir = prefix(&id);
            if repo
                .changes()?
                .iter()
                .any(|path| !path.starts_with(&format!("{dir}/events/")))
            {
                return Err("dirty dispatcher; commit the approved plan first".into());
            }
            let mut blobs = Blobs::open(&repo.root)?;
            let raw = blobs
                .read(&base, &format!("{dir}/plan.toml"), PLAN_LIMIT)?
                .ok_or("uncommitted plan")?;
            if committed(repo, &mut blobs, &id, &base, &raw)?.phase() != "active" {
                return Err("commit the approved plan before claiming".into());
            }
            Action::Claimed { task, by, base }
        }
        Worktree {
            task,
            path,
            reattach,
            ..
        } => {
            if state.phase() != "active" {
                return Err(state.phase().into());
            }
            let progress = state.progress(&task)?;
            if progress.status() != "claimed" && !(reattach && progress.changes.is_some()) {
                return Err("requires a claimed task".into());
            }
            let branch = branch(&id, &task);
            let base = progress.base.as_deref().ok_or("missing base")?;
            repo.ancestor(base, &repo.rev("HEAD")?)?;
            let trees = repo.worktrees(&Repo::refs(&repo.root)?)?;
            if trees.iter().any(|t| t.branch.as_ref() == Some(&branch)) {
                return Err("checkout already registered; reconcile it first".into());
            }
            match (repo.task_refs(&id)?.get(&task), reattach) {
                (Some(tip), true) => {
                    repo.ancestor(base, tip)?;
                    if tip != base {
                        repo.delta(base, tip, state.plan.task(&task)?)?;
                    }
                }
                (Some(_), false) => {
                    return Err("task branch exists; inspect before --reattach".into());
                }
                (None, true) => return Err("no existing task branch to reattach".into()),
                _ => {}
            }
            let path = if let Some(path) = path {
                path
            } else {
                let place = crate::placement::Placement::inspect(repo, &trees)?;
                let parent = place.batch(&state);
                let path = parent.join(&task);
                place.check(&path, &trees)?;
                place.prepare(&parent)?;
                path
            };
            if reattach {
                repo.check_destination(&path)?;
                repo.run(&[
                    "worktree",
                    "add",
                    "--",
                    path.to_str().ok_or("invalid path")?,
                    &branch,
                ])?;
            } else {
                repo.create_worktree(&branch, &path, base)?;
            }
            emit(
                json,
                json!({"path":path,"branch":branch}),
                format!("{branch} · {}", path.display()),
            );
            return Ok(());
        }
        Diff {
            task: Some(task), ..
        } => {
            let (revision, files) = submission(repo, &state, &task)?;
            emit(
                json,
                json!({"revision":revision,"files":files}),
                format!("{revision}\n{}", files.join("\n")),
            );
            return Ok(());
        }
        Submit {
            task, by, family, ..
        } => {
            // The scan first: other errors can name a path that has a finding.
            // A delegated task has no branch, and its submission is refused.
            if state.progress(&task)?.child.is_none() {
                scan_task(repo, &state, &task)?;
            }
            let (revision, _) = submission(repo, &state, &task)?;
            let families = families(repo, &state, &head)?;
            let family = crate::events::resolve_family(&families, &by, family.as_deref())?;
            let context = delivered(repo, &state, &task, "implementer");
            Action::Submitted {
                task,
                by,
                revision,
                model: None,
                usage: None,
                family,
                context: context.records,
                context_omitted: context.omitted,
            }
        }
        Review {
            task,
            by,
            revision,
            decision,
            note,
            family,
            ..
        } => {
            let families = families(repo, &state, &head)?;
            let family = crate::events::resolve_family(&families, &by, family.as_deref())?;
            let context = delivered(repo, &state, &task, "reviewer");
            Action::Reviewed {
                task,
                by,
                revision,
                decision,
                note,
                model: None,
                usage: None,
                family,
                context: context.records,
                context_omitted: context.omitted,
            }
        }
        Verify {
            task,
            revision,
            check,
            outcome,
            receipt,
            receipt_file,
            ..
        } => {
            let evidence = receipt_file
                .map(|p| crate::evidence::Envelope::read(&repo.root.join(p)).map(Box::new))
                .transpose()?;
            let receipt = match &evidence {
                Some(record) => record.reference(&revision, &check, outcome)?,
                None => receipt.ok_or("missing receipt")?,
            };
            Action::Verified {
                task,
                revision,
                check,
                outcome,
                receipt,
                evidence,
                model: None,
                usage: None,
            }
        }
        Complete { task, .. } => {
            let (revision, files) = submission(repo, &state, &task)?;
            if state.progress(&task)?.revision.as_ref() != Some(&revision) {
                return Err("task branch has moved since submission".into());
            }
            let integrated = repo.rev("HEAD")?;
            repo.integrated(&revision, &files, &integrated)?;
            Action::Completed { task, integrated }
        }
        Archive { .. } => Action::Archived,
        _ => return Err("unsupported command".into()),
    };
    append(repo, &mut state, action, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_is_complete_readable_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        write_new(dir, "event", b"first").unwrap();
        let error = write_new(dir, "event", b"second").unwrap_err();
        assert!(error.starts_with("could not publish event: "), "{error}");
        assert_eq!(fs::read(dir.join("event")).unwrap(), b"first");
        // Nothing temporary is left, and the mode follows the umask.
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        File::create(dir.join("other")).unwrap();
        let mode = |name| dir.join(name).metadata().unwrap().permissions();
        assert_eq!(mode("event"), mode("other"));
        // What a crash leaves behind is no entry.
        File::create(dir.join(".forge-a1b2c3.tmp")).unwrap();
        assert_eq!(entries(dir).unwrap(), ["event", "other"]);
    }
}
