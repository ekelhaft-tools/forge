//! The scan for secrets and private names in what FORGE makes permanent.
//!
//! A finding names a rule and a place, never the matched text: neither text
//! nor JSON output, errors and logs may repeat a secret.
mod commits;
mod exceptions;
mod names;
mod rules;

use crate::{
    Result,
    events::State,
    git::Repo,
    integration::printable,
    model, plugins,
    session::{self, emit},
};
use serde::Serialize;
use serde_json::json;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
};

pub use exceptions::{Exception, Exceptions, Grant};

const PRIVATE_NAME: &str = "private-name";
/// The largest text the scan reads.
const TEXT_LIMIT: usize = 16 * 1024 * 1024;
/// The largest list of names on stdin.
const NAMES_LIMIT: u64 = 1024 * 1024;

#[derive(clap::Subcommand)]
pub enum Action {
    /// Add private names to the deny list, one per line on stdin.
    Add {
        /// Allow the names in this repository, also when they are known.
        #[arg(long)]
        except_here: bool,
    },
    /// Remove private names from the deny list, one per line on stdin.
    Remove,
    /// Scan for secrets and private names. Read-only; fails on a finding.
    /// Run a session's scan from its dispatcher checkout.
    #[command(
        override_usage = "forge secrets check [OPTIONS] <SESSION> [TASK]\n       forge secrets check [OPTIONS] --file <FILE>"
    )]
    Check {
        /// Scan this file instead of a session.
        #[arg(long, required_unless_present = "session", conflicts_with = "session")]
        file: Option<PathBuf>,
        /// Scan what this session adds: its artifacts, commits and names.
        /// Required without `--file`.
        session: Option<String>,
        /// Scan only this task's commits and uncommitted changes.
        task: Option<String>,
    },
    /// Allow one finding of `forge secrets check` with a reason. After the
    /// approval only the approver can, and the event log records it.
    Allow {
        session: String,
        /// The rule and the place as the finding shows them.
        rule: String,
        place: String,
        #[arg(long)]
        by: String,
        #[arg(long)]
        reason: String,
        /// Find the place in this task's commits and uncommitted changes.
        #[arg(long)]
        task: Option<String>,
        /// Find the place in the draft of an artifact that was refused.
        #[arg(long, conflicts_with = "task")]
        file: Option<PathBuf>,
    },
}

/// A rule that matched, and where. All that output ever shows of a match.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    /// `FILE:LINE`, `COMMIT:FILE:LINE`, `COMMIT:message:LINE`, `COMMIT:path`,
    /// `name:session` or `name:task`.
    pub place: String,
    pub rule: &'static str,
    /// How many matches this place has: secrets can share a line, and files
    /// whose paths are not shown share a place.
    #[serde(skip_serializing_if = "single")]
    pub matches: usize,
}

fn single(matches: &usize) -> bool {
    *matches == 1
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}\t{}", printable(&self.place), self.rule)?;
        if self.matches > 1 {
            write!(f, "\t{} matches", self.matches)?;
        }
        Ok(())
    }
}

/// A match in a text. It has no `Debug`, because it holds the secret.
pub struct Match {
    line: usize,
    pub rule: &'static str,
    text: String,
}

impl Match {
    fn same(&self, other: &Self) -> bool {
        self.rule == other.rule && self.text == other.text
    }
}

/// What a match was in.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    File,
    Path,
    Message,
    Session,
    Task,
}

/// The source and the text of a match: what an exception is for. It has no
/// `Debug`, because it holds the secret.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Mark {
    kind: Kind,
    /// The real path, also when a place cannot show it.
    path: String,
    text: String,
}

/// What a scan found, and what it could not read.
#[derive(Default)]
pub struct Report {
    /// In order, with the matches behind each finding.
    findings: Vec<(Finding, Vec<Mark>)>,
    pub unscanned: Vec<Unscanned>,
    /// The places in `unscanned`.
    skipped: HashSet<String>,
    /// Where each place and rule is in `findings`.
    index: HashMap<(String, &'static str), usize>,
    /// A match that comes again, in a later commit for example, counts once.
    seen: HashSet<(&'static str, Mark)>,
}

#[derive(Serialize)]
pub struct Unscanned {
    pub place: String,
    pub reason: &'static str,
}

impl Report {
    /// Scan a text as the content of the file at `path`.
    pub fn text(&mut self, scanner: &Scanner, path: &str, text: &str) {
        let shown = scanner.shown(path);
        for found in scanner.matches(text) {
            let place = format!("{shown}:{}", found.line);
            self.add(place, Kind::File, path, &found);
        }
    }

    /// Scan the path of a file that is added.
    pub fn path(&mut self, scanner: &Scanner, place: &str, path: &str) {
        for found in scanner.matches(path) {
            self.add(place.to_owned(), Kind::Path, path, &found);
        }
    }

    /// Scan the names that a session or task puts into branches, paths and
    /// commit messages.
    pub fn names<'n>(
        &mut self,
        scanner: &Scanner,
        session: &'n str,
        tasks: impl IntoIterator<Item = &'n str>,
    ) {
        for (place, kind, name) in std::iter::once(("name:session", Kind::Session, session))
            .chain(tasks.into_iter().map(|t| ("name:task", Kind::Task, t)))
        {
            for found in scanner.matches(name) {
                self.add(place.to_owned(), kind, name, &found);
            }
        }
    }

    /// Add a match, unless the same source had it before.
    fn add(&mut self, place: String, kind: Kind, path: &str, found: &Match) {
        let rule = found.rule;
        let mark = Mark {
            kind,
            path: path.to_owned(),
            text: found.text.clone(),
        };
        if !self.seen.insert((rule, mark.clone())) {
            return;
        }
        let next = self.findings.len();
        let at = *self.index.entry((place.clone(), rule)).or_insert(next);
        if let Some((finding, marks)) = self.findings.get_mut(at) {
            finding.matches += 1;
            marks.push(mark);
        } else {
            let finding = Finding {
                place,
                rule,
                matches: 1,
            };
            self.findings.push((finding, vec![mark]));
        }
    }

    fn skip(&mut self, place: String, reason: &'static str) {
        if self.skipped.insert(place.clone()) {
            self.unscanned.push(Unscanned { place, reason });
        }
    }

    /// The matches behind a finding.
    fn marks(&self, place: &str, rule: &str) -> Option<&[Mark]> {
        let mut all = self.findings.iter();
        let (_, marks) = all.find(|(f, _)| f.place == place && f.rule == rule)?;
        Some(marks)
    }

    /// The findings that stand, and those that are allowed with the reason.
    pub fn split<'r>(
        &'r self,
        allowed: Option<&'r Exceptions>,
    ) -> (Vec<&'r Finding>, Vec<(&'r Finding, &'r str)>) {
        let (mut findings, mut excepted) = (vec![], vec![]);
        for (finding, marks) in &self.findings {
            match allowed.and_then(|a| a.reason(finding.rule, marks)) {
                Some(reason) => excepted.push((finding, reason)),
                None => findings.push(finding),
            }
        }
        (findings, excepted)
    }

    /// Print the report and return whether every finding is allowed.
    fn print(&self, allowed: Option<&Exceptions>, json: bool) -> bool {
        let mut text = String::new();
        let (findings, excepted) = self.split(allowed);
        for finding in &findings {
            text += &format!("{finding}\n");
        }
        for (finding, reason) in &excepted {
            text += &format!("{finding}\tallowed: {}\n", printable(reason));
        }
        for skipped in &self.unscanned {
            let place = printable(&skipped.place);
            text += &format!("{place}\tnot scanned: {}\n", skipped.reason);
        }
        text += &match findings.len() {
            0 => "No findings".to_owned(),
            1 => "1 finding".to_owned(),
            n => format!("{n} findings"),
        };
        if !excepted.is_empty() {
            text += &format!(", {} allowed", excepted.len());
        }
        let excepted: Vec<_> = excepted
            .iter()
            .map(|(finding, reason)| {
                let mut row = json!(finding);
                row["reason"] = json!(reason);
                row
            })
            .collect();
        emit(
            json,
            json!({"findings": findings, "excepted": excepted, "unscanned": self.unscanned}),
            text,
        );
        findings.is_empty()
    }
}

/// The rules and the names that apply to one repository.
pub struct Scanner {
    names: names::Matcher,
}

impl Scanner {
    /// Fails when the deny list cannot be used, so nothing passes unscanned.
    pub fn open(roots: &[String]) -> Result<Self> {
        let names = names::List::load()?.matcher(roots);
        Ok(Self { names })
    }

    /// Every match in `text`, in order.
    pub fn matches(&self, text: &str) -> Vec<Match> {
        let shapes = rules::scan(text).into_iter().map(|hit| (hit.at, hit.rule));
        let names = self.names.scan(text).into_iter();
        let mut hits: Vec<_> = shapes.chain(names.map(|at| (at, PRIVATE_NAME))).collect();
        hits.sort_by_key(|(at, _)| at.start);
        // Count lines from hit to hit: a large text can have many.
        let (mut at, mut current) = (0, 1);
        hits.into_iter()
            .map(|(hit, rule)| {
                current += line(&text[at..hit.start], hit.start - at) - 1;
                at = hit.start;
                Match {
                    line: current,
                    rule,
                    text: text[hit].to_owned(),
                }
            })
            .collect()
    }

    /// Refuse free text that is about to be written down. It has no
    /// exceptions: whoever writes it can reword it.
    pub fn fields(&self, fields: &[(&str, &str)]) -> Result<()> {
        for (name, text) in fields {
            if let Some(found) = self.matches(text).first() {
                return Err(format!("field:{name}: {}; reword it", found.rule));
            }
        }
        Ok(())
    }

    /// An error, unless it repeats a secret or a private name, such as an
    /// argument or the path of a checkout.
    fn error(&self, error: String) -> String {
        match self.matches(&error).first() {
            Some(found) => format!(
                "the command failed; its error has a finding ({}) and is not shown",
                found.rule
            ),
            None => error,
        }
    }

    /// `path` for a place, unless the path itself has a finding.
    fn shown<'a>(&self, path: &'a str) -> &'a str {
        if self.matches(path).is_empty() {
            path
        } else {
            "path"
        }
    }
}

/// The 1-based line at a byte offset.
fn line(text: &str, at: usize) -> usize {
    1 + text.as_bytes()[..at]
        .iter()
        .filter(|c| **c == b'\n')
        .count()
}

/// `forge secrets`: the state of the deny list, its commands and the scan.
/// Returns whether nothing was found.
pub fn run(dir: &Path, action: Option<Action>, json: bool) -> Result<bool> {
    let repo = plugins::open(dir)?;
    let roots = plugins::roots(&repo)?;
    match action {
        None => show(&roots, json),
        Some(Action::Add { except_here }) => add(&roots, except_here, json),
        Some(Action::Remove) => {
            let removed = names::remove(&stdin()?)?;
            emit(
                json,
                json!({"removed": removed}),
                format!("{removed} removed from the deny list"),
            );
            Ok(true)
        }
        Some(Action::Check {
            file,
            session,
            task,
        }) => {
            let scanner = Scanner::open(&roots)?;
            if let Some(file) = file {
                let report = check_file(&scanner, &file).map_err(|e| scanner.error(e))?;
                return Ok(report.print(None, json));
            }
            let id = session.ok_or("name a session or a file to scan")?;
            let (report, allowed) =
                check(dir, &scanner, &roots, &id, task.as_deref()).map_err(|e| scanner.error(e))?;
            Ok(report.print(Some(&allowed), json))
        }
        Some(Action::Allow {
            session,
            rule,
            place,
            by,
            reason,
            task,
            file,
        }) => {
            let request = exceptions::Request {
                session: &session,
                rule: &rule,
                place: &place,
                by: &by,
                reason: &reason,
            };
            let scanner = Scanner::open(&roots)?;
            let (task, file) = (task.as_deref(), file.as_deref());
            let (count, recorded) =
                allow(dir, &scanner, &roots, &request, task, file).map_err(|e| scanner.error(e))?;
            let mut text = match count {
                0 => "already allowed".to_owned(),
                1 => format!("{}\t{rule}\tallowed", printable(&place)),
                n => format!("{}\t{rule}\t{n} matches allowed", printable(&place)),
            };
            if recorded {
                text += "\nCommit the new event before the next step";
            }
            emit(json, json!({"allowed": count, "recorded": recorded}), text);
            Ok(true)
        }
    }
}

fn show(roots: &[String], json: bool) -> Result<bool> {
    let list = names::List::load()?;
    let (total, exempt) = (list.len(), list.exempt(roots));
    let exceptions = exceptions::count(roots)?;
    let mut text = if list.present() {
        format!("Private names: {total}, {exempt} of them allowed in this repository")
    } else {
        "Private names: none, no deny list yet; add names with `forge secrets add`".into()
    };
    text += &format!("\nExceptions of this repository on this computer: {exceptions}");
    emit(
        json,
        json!({
            "names": total,
            "exempt": exempt,
            "exceptions": exceptions,
            "key": if list.present() { "ok" } else { "unused" },
        }),
        text,
    );
    Ok(true)
}

fn add(roots: &[String], except_here: bool, json: bool) -> Result<bool> {
    if except_here && roots.is_empty() {
        return Err("this repository has no commits, so no root commit identifies it".into());
    }
    let added = names::add(&stdin()?, except_here.then_some(roots))?;
    let text = format!(
        "{} added to the deny list, {} newly allowed in this repository, {} already known",
        added.added, added.exempted, added.unchanged
    );
    emit(json, json!(added), text);
    Ok(true)
}

/// Names come only from stdin: arguments end up in shell histories and
/// process lists.
fn stdin() -> Result<String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprintln!("One name per line, then Ctrl-D:");
    }
    let mut raw = String::new();
    stdin
        .take(NAMES_LIMIT + 1)
        .read_to_string(&mut raw)
        .map_err(|e| format!("stdin: {e}"))?;
    if raw.len() as u64 > NAMES_LIMIT {
        return Err("stdin: more than 1 MiB of names".into());
    }
    Ok(raw)
}

fn check_file(scanner: &Scanner, file: &Path) -> Result<Report> {
    check_text(scanner, file, &file.to_string_lossy())
}

/// Scan a file as if it was at `path`.
pub fn check_text(scanner: &Scanner, file: &Path, path: &str) -> Result<Report> {
    let mut raw = vec![];
    std::fs::File::open(file)
        .and_then(|file| file.take(TEXT_LIMIT as u64 + 1).read_to_end(&mut raw))
        .map_err(|e| format!("{}: {e}", printable(scanner.shown(&file.to_string_lossy()))))?;
    let mut report = Report::default();
    match content(&raw) {
        Ok(text) => report.text(scanner, path, &text),
        Err(reason) => report.skip(scanner.shown(path).to_owned(), reason),
    }
    Ok(report)
}

/// The text of a file, or why it is not scanned. Bytes that are not UTF-8
/// are replaced, which keeps lines and ASCII.
fn content(raw: &[u8]) -> std::result::Result<Cow<'_, str>, &'static str> {
    if raw.len() > TEXT_LIMIT {
        Err("larger than 16 MiB")
    } else if raw.contains(&0) {
        Err("binary")
    } else {
        Ok(String::from_utf8_lossy(raw))
    }
}

/// The exceptions of a session that wait for its approval, by reason.
pub fn waiting(repo: &Repo, session: &str) -> Result<Vec<Exception>> {
    exceptions::waiting(&plugins::roots(repo)?, session)
}

/// What an approval by `by` takes over from this computer, if anything. All
/// of it must be allowed by the person who approves.
pub fn grant(repo: &Repo, state: &State, by: &str) -> Result<Option<Grant>> {
    let id = &state.session;
    if waiting(repo, id)?.is_empty() {
        return Ok(None);
    }
    let roots = plugins::roots(repo)?;
    let scan = || {
        let scanner = Scanner::open(&roots)?;
        let tasks = state.plan.tasks.iter().map(|t| &*t.id);
        scan_session(&scanner, repo, id, tasks, None)
    };
    Grant::new(&roots, id, by, scan).map(Some)
}

/// Scan the place of a request again and allow what is there. Returns how
/// many matches are newly allowed, and whether an event records them.
fn allow(
    dir: &Path,
    scanner: &Scanner,
    roots: &[String],
    request: &exceptions::Request<'_>,
    task: Option<&str>,
    file: Option<&Path>,
) -> Result<(usize, bool)> {
    // Both are written down, so they need to be clean themselves. The scan
    // comes first: other errors can repeat them.
    scanner.fields(&[("by", request.by), ("reason", request.reason)])?;
    model::id(request.by)?;
    model::text(request.reason)?;
    let repo = Repo::open(dir)?;
    let _lock = session::lock(&repo)?;
    // The first artifact of a session can be refused before it has a checkout.
    let new = file.is_some() && !Repo::refs(&repo.root)?.contains_key(request.session);
    let mut state = if new {
        session_id(request.session)?;
        None
    } else {
        state(&repo, request.session)?
    };
    let approved = state.as_ref().is_some_and(|s| s.approved_by.is_some());
    if approved && let Some(state) = &state {
        state.may_except(request.by)?;
    }
    let report = match file {
        Some(file) => check_text(scanner, file, artifact(request)?)?,
        None => check_session(scanner, &repo, request.session, state.as_ref(), task)?,
    };
    let allowed = Exceptions::load(roots, request.session, state.as_ref())?;
    let record = state.as_mut().filter(|_| approved).map(|state| {
        |exception| {
            let by = request.by.to_owned();
            let action = crate::events::Action::Excepted { by, exception };
            session::record(&repo, state, action)?;
            Ok(state.last.clone().ok_or("the event has no digest")?)
        }
    });
    let count = exceptions::allow(roots, &report, request, &allowed, record)?;
    Ok((count, approved && count > 0))
}

/// Refuse an invalid session ID without repeating it: it can be a private
/// name, and quoting it can hide that from the scan of the error.
fn session_id(id: &str) -> Result<()> {
    let form = "a session ID has only letters, digits, `_` and `-`";
    model::id(id).map_err(|_| form.into())
}

/// The path in the place of a finding in an artifact. An exception for any
/// other path could never match one.
fn artifact<'a>(request: &exceptions::Request<'a>) -> Result<&'a str> {
    let dir = session::prefix(request.session);
    let path = request.place.rsplit_once(':').map(|(path, _)| path);
    path.filter(|path| {
        let name = path.strip_prefix(&dir).and_then(|p| p.strip_prefix('/'));
        name.is_some_and(|name| name.split('/').all(|part| !matches!(part, "" | "." | "..")))
    })
    .ok_or_else(|| "with --file, the place is `.forge/sessions/SESSION/FILE:LINE`".into())
}

/// Scan a session or a task, and load the exceptions in force.
fn check(
    dir: &Path,
    scanner: &Scanner,
    roots: &[String],
    id: &str,
    task: Option<&str>,
) -> Result<(Report, Exceptions)> {
    let repo = Repo::open(dir)?;
    let state = state(&repo, id)?;
    let report = check_session(scanner, &repo, id, state.as_ref(), task)?;
    Ok((report, Exceptions::load(roots, id, state.as_ref())?))
}

/// The replayed state of a session, from its dispatcher checkout. Without
/// events there is none: no approved plan, so no base and no claim.
fn state(repo: &Repo, id: &str) -> Result<Option<State>> {
    if repo.branch != format!("forge/{id}/session") {
        // The argument can be a name that belongs on stdin.
        return Err("run from the dispatcher checkout of the session".into());
    }
    session_id(id)?;
    // The directory comes with the first artifact. Events that only the
    // commit has are for the replay to refuse.
    let dir = format!("{}/events", session::prefix(id));
    let committed = repo.run(&["ls-tree", "--name-only", "HEAD", "--", &dir])?;
    if committed.is_empty() && session::entries(&repo.root.join(dir))?.is_empty() {
        return Ok(None);
    }
    session::local(repo, id).map(Some)
}

fn check_session(
    scanner: &Scanner,
    repo: &Repo,
    id: &str,
    state: Option<&State>,
    task: Option<&str>,
) -> Result<Report> {
    match (task, state) {
        (Some(task), Some(state)) => scan_task(scanner, repo, state, task),
        (Some(_), None) => Err("the session has no claimed task yet".into()),
        (None, _) => {
            let tasks = state.iter().flat_map(|s| &s.plan.tasks);
            let base = state.and_then(|s| s.workflow.as_ref()).map(|w| &*w.base);
            scan_session(scanner, repo, id, tasks.map(|t| &*t.id), base)
        }
    }
}

/// Scan what a session adds in its dispatcher checkout: names, every commit
/// since the session began or since its approved base, whichever is earlier,
/// and uncommitted changes.
pub fn scan_session<'n>(
    scanner: &Scanner,
    repo: &Repo,
    id: &'n str,
    tasks: impl IntoIterator<Item = &'n str>,
    base: Option<&str>,
) -> Result<Report> {
    let mut scan = commits::Scan::open(repo, scanner)?;
    scan.report.names(scanner, id, tasks);
    if base.is_some() {
        // The approval can name a base after the session's first commits.
        scan.session(repo, id, None)?;
    }
    scan.session(repo, id, base)?;
    scan.uncommitted(repo, Some(&session::prefix(id)))?;
    Ok(scan.report)
}

/// Scan what a task adds since its claim: its name, commits and uncommitted
/// changes. `repo` is the dispatcher checkout.
pub fn scan_task(scanner: &Scanner, repo: &Repo, state: &State, task: &str) -> Result<Report> {
    let base = state.progress(task)?.base.as_deref();
    let base = base.ok_or("task has not been claimed")?;
    let mut scan = commits::Scan::open(repo, scanner)?;
    scan.report.names(scanner, &state.session, [task]);
    if state.direct(task) {
        scan.commits(Some(base), &repo.rev("HEAD")?)?;
        scan.uncommitted(repo, None)?;
        return Ok(scan.report);
    }
    let branch = session::branch(&state.session, task);
    scan.commits(Some(base), &repo.rev(&format!("refs/heads/{branch}"))?)?;
    let trees = repo.worktrees(&Repo::refs(&repo.root)?)?;
    // A deleted checkout is still registered, but has no changes to scan.
    if let Some(tree) = trees
        .iter()
        .find(|t| t.branch.as_deref() == Some(&branch) && !t.prunable)
    {
        scan.uncommitted(&Repo::open(Path::new(&tree.path))?, None)?;
    }
    Ok(scan.report)
}
