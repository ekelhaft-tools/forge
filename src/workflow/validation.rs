use super::{Contract, Documents, briefed, budget::Budget, hash, now, planned, read, write};
use crate::{
    Result,
    constitution::{self, Constitution},
    context,
    events::State,
    git::{Blobs, PLAN_LIMIT, Repo},
    graph::Graph,
    integration::printable,
    legacy,
    model::{self, Plan, Strategy},
    plugins,
    review::{Config, Policy},
    secrets::{self, Exception, Exceptions, Report, Scanner},
    session,
};
use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The code of a finding of the secret scan.
const SECRET: &str = "secret";
/// The code of an exception from it.
const EXCEPTION: &str = "secret_exception";
pub(super) const MARKER: &str = "<!-- forge-validation:1 -->\n";

fn project(id: &str, raw: &str, parent: Option<&str>) -> Result<Plan> {
    let old = legacy::parse(raw)?;
    if !old.annotated.is_empty() || !old.notes.is_empty() {
        return Err(format!("ambiguous plan: {}", old.notes.join("; ")));
    }
    if !legacy::has_section(raw, "Tasks") || !legacy::has_section(raw, "Execution batches") {
        return Err("missing Tasks or Execution batches section".into());
    }
    let mut fence = None;
    let mut lines = 0;
    for line in raw.lines() {
        let inside = fence.is_some();
        if legacy::fenced(line, &mut fence) && inside && fence.is_some() {
            lines += 1;
            if lines > 3 {
                return Err("move code blocks longer than three lines into research.md".into());
            }
        } else {
            lines = 0;
        }
    }
    let mut plan = Plan {
        version: 1,
        title: old.title,
        hold: None,
        review: old.review,
        supersedes: vec![],
        criteria: vec![],
        gates: vec![],
        // A malformed section is a validation finding; approval needs none.
        constitution: constitution::section(raw)
            .ok()
            .flatten()
            .unwrap_or_default(),
        parent: parent
            .map(serde_json::from_str)
            .transpose()
            .map_err(|e| format!("invalid parent contract: {e}"))?,
        migration: None,
        batches: old.order,
        tasks: old.tasks,
    };
    model::text(&plan.title)?;
    if let Some(link) = &plan.parent {
        model::id(&link.session)?;
        model::id(&link.task)?;
        crate::git::recorded_oid(&link.base)?;
        blake3::Hash::from_hex(&link.digest).map_err(|_| "invalid parent digest")?;
    }
    plan.validate_batches()?;
    for task in &mut plan.tasks {
        let name = &task.id;
        if old.statuses[name] != "pending"
            || old.descriptions[name].is_empty()
            || task.owns.is_empty()
        {
            return Err(format!(
                "{name}: expected pending status, files and a description"
            ));
        }
        if !matches!(
            task.kind.as_str(),
            "implementation" | "test" | "docs" | "refactor" | "chore"
        ) {
            return Err(format!("{name}: unknown category {}", task.kind));
        }
        model::unique(&task.owns, "owned path")?;
        for path in &task.owns {
            let lower = path.to_ascii_lowercase();
            if lower == ".forge" || lower.starts_with(".forge/") {
                let tail = path
                    .strip_prefix(&format!("{}/", session::prefix(id)))
                    .unwrap_or_default();
                if !tail.ends_with(".md")
                    || tail.contains('/')
                    || matches!(
                        tail.to_ascii_lowercase().as_str(),
                        "plan.md"
                            | "status.md"
                            | "validation.md"
                            | "aborted.md"
                            | "brainstorm.md"
                            | "research.md"
                    )
                {
                    return Err(format!("{name}: reserved artifact {path}"));
                }
            }
        }
        task.brief = Some(old.descriptions[name].clone());
        task.verify = vec!["checks".into()];
    }
    let blockers = plan.execution_blockers();
    if !blockers.is_empty() {
        return Err(blockers.join("; "));
    }
    Ok(plan)
}

#[derive(Serialize)]
struct Finding {
    severity: &'static str,
    code: &'static str,
    task: String,
    file: String,
    message: String,
}

impl Finding {
    fn error(code: &'static str, message: String) -> Self {
        Self {
            severity: "error",
            code,
            task: String::new(),
            file: String::new(),
            message,
        }
    }
}

/// What the secret scan says about the session's files, and the exceptions
/// that the approval will take over. The scan's own errors stop validation.
fn secret_findings(repo: &Repo, id: &str, rev: Option<&str>) -> Result<Vec<Finding>> {
    let roots = plugins::roots(repo)?;
    let scanner = Scanner::open(&roots)?;
    let mut report = Report::default();
    for (path, text) in super::artifacts::inputs(repo, id, rev)? {
        report.path(&scanner, "path", &path);
        report.text(&scanner, &path, &text);
    }
    let allowed = Exceptions::load(&roots, id, None)?;
    let row = |severity, code, file: &str, message| Finding {
        severity,
        code,
        task: String::new(),
        file: file.into(),
        message,
    };
    let mut rows = vec![];
    for found in report.split(Some(&allowed)).0 {
        let remedy = session::remedy(&found.place, " --file");
        let message = match found.matches {
            1 => format!("{}: {remedy}", found.rule),
            n => format!("{} ({n} matches): {remedy}", found.rule),
        };
        rows.push(row("error", SECRET, &found.place, message));
    }
    for exception in secrets::waiting(repo, id)? {
        let Exception {
            reason,
            findings,
            private,
        } = exception;
        for found in findings {
            let message = format!("{} allowed: {reason}", found.rule);
            rows.push(row("warning", EXCEPTION, &found.place, message));
        }
        if private > 0 {
            let names = if private == 1 { "name" } else { "names" };
            let message = format!("{private} private {names} allowed: {reason}");
            rows.push(row("warning", EXCEPTION, "", message));
        }
    }
    Ok(rows)
}

/// Refuse a report that would repeat a finding from `source`: it goes into a
/// commit, and there an exception for the source does not cover it.
fn repeated(scanner: &Scanner, source: &str, text: &str, advice: &str) -> Result<()> {
    match scanner.matches(text).first() {
        Some(found) => Err(format!(
            "the report would repeat a finding ({}) from {source}; {advice}",
            found.rule
        )),
        None => Ok(()),
    }
}

/// The exceptions that the approval will take over, as lines to show. A name
/// can come on the deny list after an exception with this name.
fn waiting(repo: &Repo, scanner: &Scanner, id: &str) -> Result<Vec<String>> {
    let shown = session::exceptions(&secrets::waiting(repo, id)?);
    let advice = "allow that finding again with another reason";
    repeated(scanner, "an exception", &shown.join("\n"), advice)?;
    Ok(shown)
}

/// A map as one line of JSON. After a name such as `auth.md` a digest looks
/// like an assigned secret. If neither of the two is a finding alone, the
/// first character of the value is escaped, which every release reads as the
/// same value.
fn object(scanner: &Scanner, map: &BTreeMap<String, String>) -> String {
    let clean = |text: &str| scanner.matches(text).is_empty();
    let entry = |(name, value): (&String, &String)| {
        let plain = format!("{}:{}", json!(name), json!(value));
        match escaped(value) {
            Some(escaped) if !clean(&plain) && clean(name) && clean(value) => {
                format!("{}:{escaped}", json!(name))
            }
            _ => plain,
        }
    };
    let entries: Vec<_> = map.iter().map(entry).collect();
    format!("{{{}}}", entries.join(","))
}

/// `value` as a JSON string with its first character as an escape, which
/// only works for an ASCII character.
fn escaped(value: &str) -> Option<String> {
    let (first, rest) = value.split_at_checked(1)?;
    let rest = json!(rest).to_string();
    let first = first.as_bytes()[0];
    Some(format!("\"\\u00{first:02x}{}", &rest[1..]))
}

/// The review policy as one line of JSON.
fn policy_line(scanner: &Scanner, policy: &Policy) -> String {
    let families = json!(policy.families).to_string();
    let line = json!(policy).to_string();
    line.replacen(&families, &object(scanner, &policy.families), 1)
}

/// Take out of a finding what the scan matches, such as a private name that
/// is allowed in a path of the plan: in the report it would be a new finding.
fn redact(scanner: &Scanner, rows: &mut [Finding]) {
    for row in rows {
        for text in [&mut row.task, &mut row.file, &mut row.message] {
            if let Some(found) = scanner.matches(text).first() {
                *text = format!("not shown, it has a finding ({})", found.rule);
            }
        }
    }
}

/// SHA-256 of the constitution at the dispatcher revision, when there is one.
fn charter(repo: &Repo, head: &str) -> Result<Option<String>> {
    Ok(Constitution::at(repo, head)?.map(|c| c.sha256))
}

/// Check the plan's `## Constitution check` against the committed file.
fn constitution_findings(
    repo: &Repo,
    head: &str,
    id: &str,
    plan: &str,
    owned: Vec<String>,
) -> Vec<Finding> {
    let file = format!("{}/plan.md", session::prefix(id));
    let finding = |error: bool, file: String, message: String| Finding {
        severity: if error { "error" } else { "warning" },
        code: "constitution",
        task: String::new(),
        file,
        message,
    };
    let found = match Constitution::at(repo, head) {
        Ok(found) => found,
        Err(e) => return vec![finding(true, constitution::FILE.into(), e)],
    };
    match constitution::section(plan) {
        Err(e) => vec![finding(true, file, e)],
        Ok(answers) => constitution::review(found.as_ref(), answers.as_ref(), &owned)
            .into_iter()
            .map(|issue| finding(issue.error, file.clone(), issue.message))
            .collect(),
    }
}

/// The repository default at the dispatcher revision combined with the plan.
fn policy(repo: &Repo, head: &str, plan: &str) -> Result<Option<Policy>> {
    let config = Config::at(repo, head)?;
    let opted = legacy::parse(plan).is_ok_and(|p| p.review.is_some());
    Ok(Policy::effective(opted, config.as_ref()))
}

fn inspect(repo: &Repo, head: &str, id: &str, docs: &Documents) -> Result<Vec<Finding>> {
    let mut findings = vec![];
    if let Err(e) = policy(repo, head, &docs.plan) {
        findings.push(Finding::error("review", e));
    }
    if let Err(e) = briefed(&docs.brainstorm, docs.research.as_deref()) {
        findings.push(Finding::error("preparation", e));
    }
    let old = match legacy::parse(&docs.plan) {
        Ok(old) => old,
        Err(e) => {
            findings.push(Finding::error("parse", e));
            return Ok(findings);
        }
    };
    if let Err(e) = super::records::statuses(&docs.plan, &old, |_| "pending") {
        findings.push(Finding::error("status", e));
    }
    let owned = old.tasks.iter().flat_map(|t| t.owns.clone()).collect();
    findings.extend(constitution_findings(repo, head, id, &docs.plan, owned));
    for batch in &old.order {
        if batch.strategy != Strategy::Parallel {
            continue;
        }
        let mut owners = BTreeMap::<_, Vec<_>>::new();
        for t in old.tasks.iter().filter(|t| batch.tasks.contains(&t.id)) {
            for file in &t.owns {
                owners.entry(file).or_default().push(t.id.as_str());
            }
        }
        for (file, tasks) in owners.into_iter().filter(|(_, t)| t.len() > 1) {
            findings.push(Finding {
                severity: "error",
                code: "parallel_conflict",
                task: tasks.join(", "),
                file: file.clone(),
                message: format!("shared file in {}", batch.id),
            });
        }
        for clash in batch.nested(&old.tasks) {
            findings.push(Finding {
                severity: "error",
                code: "parallel_conflict",
                task: format!("{}, {}", clash.outer.0, clash.inner.0),
                file: clash.inner.1.into(),
                message: format!("{clash} in {}", batch.id),
            });
        }
    }
    match project(id, &docs.plan, docs.parent.as_deref()) {
        Err(e) if !e.starts_with("parallel conflict") => findings.push(Finding::error("plan", e)),
        Ok(plan) if plan.parent.is_some() => {
            let check = || -> Result<()> {
                let link = plan.parent.as_ref().ok_or("missing delegation")?;
                let graph = crate::graph::Graph::open(repo)?;
                let parent = &graph.node(&link.session)?.state;
                let p = parent.progress(&link.task)?;
                if parent.digest != link.digest
                    || p.child.as_deref() != Some(id)
                    || p.base.as_ref() != Some(&link.base)
                {
                    return Err("parent delegation mismatch; commit the parent event first".into());
                }
                repo.ancestor(&link.base, head)?;
                crate::graph::inherited(parent.plan.task(&link.task)?, &plan)
            };
            if let Err(e) = check() {
                findings.push(Finding::error("delegation", e));
            }
        }
        _ => {}
    }
    let raw = repo.run(&["ls-tree", "-d", "-r", "-z", "--name-only", head])?;
    let dirs: BTreeSet<_> = raw.split_terminator('\0').collect();
    for task in &old.tasks {
        for path in &task.owns {
            if dirs.contains(path.as_str()) {
                findings.push(Finding::error(
                    "boundary",
                    format!("{}: expected a file, found directory {path}", task.id),
                ));
            } else if let Some((parent, _)) = path.rsplit_once('/')
                && !dirs.contains(parent)
                && !old.creates_directory.contains(&task.id)
            {
                findings.push(Finding {
                    severity: "warning",
                    code: "new_directory",
                    task: task.id.clone(),
                    file: path.clone(),
                    message: "parent directory absent; review or declare creates_directory: true"
                        .into(),
                });
            }
        }
    }
    // Advisory weight limits: warnings only, so approval needs --ack-warnings.
    let warn = |code, file: String, message: String| Finding {
        severity: "warning",
        code,
        task: String::new(),
        file,
        message,
    };
    let (budget, invalid) = Budget::load(&mut Blobs::open(&repo.root)?, head);
    if let Some(message) = invalid {
        findings.push(warn("budget", super::budget::FILE.into(), message));
    }
    let prefix = session::prefix(id);
    let checks = docs.checks.as_deref();
    // A broken checks.md would only fail at `forge checks`; warn regardless
    // of the budget, so a disabled limit cannot hide it.
    let fences = match checks.map(crate::operations::Checks::executable) {
        Some(Ok(count)) => Some(count),
        Some(Err(e)) => {
            let message = format!("cannot parse executable blocks: {e}");
            findings.push(warn("checks", format!("{prefix}/checks.md"), message));
            None
        }
        None => None,
    };
    for (file, message) in budget.exceeded(&docs.plan, old.tasks.len(), checks, fences) {
        findings.push(warn("budget", format!("{prefix}/{file}"), message));
    }
    Ok(findings)
}

fn render(
    id: &str,
    docs: &Documents,
    stamp: &str,
    rows: &[Finding],
    attachments: &str,
    review: Option<&str>,
    charter: Option<&str>,
) -> (String, &'static str) {
    let errors = rows.iter().filter(|r| r.severity == "error").count();
    let warnings = rows.len() - errors;
    let verdict = if errors > 0 {
        "errors"
    } else if warnings > 0 {
        "warnings"
    } else {
        "ok"
    };
    let fingerprint = docs.fingerprint(id, &docs.plan);
    let sha = Sha256::digest(docs.plan.as_bytes());
    let mut out = format!(
        "{MARKER}# Validation — {id}\n\nPlan: `{}/plan.md` · {stamp}\n\nPlan SHA-256: `{sha:x}`\n\nInputs: `{fingerprint}`\n\nVerdict: **{verdict}**\n\n",
        session::prefix(id)
    );
    if attachments != "{}" {
        out.push_str(&format!("Attachments (BLAKE3): {attachments}\n\n"));
    }
    if let Some(review) = review {
        out.push_str(&format!("Review policy: {review}\n\n"));
    }
    if let Some(sha) = charter {
        out.push_str(&format!("Constitution SHA-256: `{sha}`\n\n"));
    }
    out.push_str(
        "| Severity | Code | Task ID | File | Message |\n| --- | --- | --- | --- | --- |\n",
    );
    for r in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            r.severity,
            r.code,
            r.task,
            printable(&r.file).replace('|', "\\|"),
            r.message.replace(['\r', '\n'], " ").replace('|', "\\|")
        ));
    }
    out.push_str(&format!("\n{errors} errors, {warnings} warnings.\n"));
    (out, verdict)
}

pub(super) fn check_paths(repo: &Repo, head: &str, id: &str, docs: &Documents) -> Result<()> {
    let saved = docs.validation.as_deref().ok_or("missing validation.md")?;
    let stamp = saved
        .lines()
        .find(|l| l.starts_with("Plan: "))
        .and_then(|l| l.split_once(" · "))
        .ok_or("invalid validation header")?
        .1;
    let scanner = Scanner::open(&plugins::roots(repo)?)?;
    let mut findings = inspect(repo, head, id, docs)?;
    redact(&scanner, &mut findings);
    findings.extend(secret_findings(repo, id, Some(head))?);
    let attachments = super::artifacts::attachments(repo, id, Some(head))?;
    let review = policy(repo, head, &docs.plan).ok().flatten();
    let charter = charter(repo, head).ok().flatten();
    let (rendered, verdict) = render(
        id,
        docs,
        stamp,
        &findings,
        &object(&scanner, &attachments),
        review.map(|p| policy_line(&scanner, &p)).as_deref(),
        charter.as_deref(),
    );
    if saved != rendered || verdict == "errors" {
        return Err("stale or failed validation; revalidate before approval".into());
    }
    Ok(())
}

fn pinned(report: &str) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    if let Some(raw) = report
        .lines()
        .find_map(|s| s.strip_prefix("Attachments (BLAKE3): "))
    {
        map = serde_json::from_str(raw).map_err(|e| format!("invalid attachment manifest: {e}"))?;
    }
    Ok(map)
}

/// Approval holds the pinned policy: a repository default or mapping that
/// was added, removed or changed after validation needs a fresh report.
pub(super) fn check_policy(repo: &Repo, head: &str, state: &State, docs: &Documents) -> Result<()> {
    let contract = state.workflow.as_ref().ok_or("not a Markdown session")?;
    let report = docs.validation.as_deref().ok_or("missing validation.md")?;
    let current = policy(repo, head, &docs.plan)?;
    let pinned = pinned_policy(report)?.is_some();
    let (cross_family, families) = current
        .as_ref()
        .map(|p| (p.cross_family, p.families.clone()))
        .unwrap_or_default();
    if pinned != current.is_some()
        || cross_family != contract.cross_family
        || families != contract.families
    {
        return Err(format!(
            "{} changed after validation; revalidate before approval",
            crate::review::FILE
        ));
    }
    Ok(())
}

fn pinned_policy(report: &str) -> Result<Option<Policy>> {
    report
        .lines()
        .find_map(|s| s.strip_prefix("Review policy: "))
        .map(|raw| serde_json::from_str(raw).map_err(|e| format!("invalid review policy: {e}")))
        .transpose()
}

fn pinned_charter(report: &str) -> Option<&str> {
    report.lines().find_map(|s| {
        s.strip_prefix("Constitution SHA-256: `")
            .and_then(|s| s.strip_suffix('`'))
    })
}

fn stale(
    report: &str,
    id: &str,
    docs: &Documents,
    attachments: &BTreeMap<String, String>,
    review: &Result<Option<Policy>>,
    charter: &Result<Option<String>>,
) -> bool {
    let inputs = format!("Inputs: `{}`", docs.fingerprint(id, &docs.plan));
    let changed = match (review, pinned_policy(report)) {
        (Ok(current), Ok(saved)) => *current != saved,
        _ => true,
    } || charter
        .as_ref()
        .map_or(true, |current| current.as_deref() != pinned_charter(report));
    report.starts_with(MARKER)
        && (!report.lines().any(|line| line == inputs)
            || pinned(report).as_ref() != Ok(attachments)
            || changed)
}

/// Whether a recorded report has other exceptions than this computer, or
/// writes the attachments or the policy in the way of an older release.
fn outdated(saved: &str, current: &str) -> bool {
    let lines = |report: &str| -> Vec<String> {
        let row = format!("| warning | {EXCEPTION} |");
        let parts = ["Attachments (BLAKE3): ", "Review policy: ", &row];
        let lines = report.lines();
        let lines = lines.filter(|line| parts.iter().any(|part| line.starts_with(part)));
        lines.map(str::to_owned).collect()
    };
    saved.starts_with(MARKER) && lines(saved) != lines(current)
}

pub fn committed_phase(repo: &Repo, id: &str, rev: &str, report: &str) -> Result<&'static str> {
    if report.starts_with(MARKER) {
        let docs = Documents::committed(&mut Blobs::open(&repo.root)?, id, rev)?;
        let attachments = super::artifacts::attachments(repo, id, Some(rev))?;
        let review = policy(repo, rev, &docs.plan);
        let charter = charter(repo, rev);
        if stale(report, id, &docs, &attachments, &review, &charter) {
            return Ok("stale");
        }
    }
    Ok(super::verdict_phase(report))
}

fn digest(id: &str, docs: &Documents, pending: &str, report: &str) -> String {
    hash(&format!(
        "{}:{}",
        docs.fingerprint(id, pending),
        hash(report)
    ))
}

pub(super) fn validated(id: &str, docs: &Documents, pending: &str) -> Result<State> {
    let saved = docs.validation.as_deref().ok_or("missing validation.md")?;
    let fingerprint = docs.fingerprint(id, pending);
    if !saved.starts_with(MARKER)
        || !saved
            .lines()
            .any(|l| l == format!("Inputs: `{fingerprint}`"))
    {
        return Err("stale or unbound validation; review before running validate --apply".into());
    }
    let verdict = saved.lines().find_map(|l| {
        l.strip_prefix("Verdict: **")
            .and_then(|s| s.strip_suffix("**"))
    });
    if !matches!(verdict, Some("ok" | "warnings")) {
        return Err("validation errors block execution".into());
    }
    let plan = project(id, pending, docs.parent.as_deref())?;
    let review = pinned_policy(saved)?.unwrap_or_default();
    let mut state = State::new(id, plan, digest(id, docs, pending, saved));
    state.workflow = Some(Contract {
        attachments: pinned(saved)?,
        warnings: verdict == Some("warnings"),
        entry_gate: pending.to_lowercase().contains("entry gate")
            || pending.to_lowercase().contains("do not dispatch"),
        base: String::new(),
        single_branch: false,
        handed_off: false,
        cross_family: review.cross_family,
        families: review.families,
    });
    Ok(state)
}

pub fn validate(
    path: &Path,
    id: &str,
    apply: bool,
    replace: Option<&str>,
    json: bool,
) -> Result<()> {
    let repo = Repo::open(path)?;
    check(path, &repo, id, apply, replace, json).map_err(|e| session::conceal(&repo, e))
}

fn check(
    path: &Path,
    repo: &Repo,
    id: &str,
    apply: bool,
    replace: Option<&str>,
    json: bool,
) -> Result<()> {
    model::id(id)?;
    // The report has the name of the session in its title.
    session::scan_files(repo, id, &[])?;
    let _guard = apply.then(|| session::lock(repo)).transpose()?;
    let local = repo.branch == format!("forge/{id}/session");
    let head = repo.rev(&format!("refs/heads/forge/{id}/session"))?;
    let rev = (!local).then_some(head.as_str());
    let mut blobs = Blobs::open(&repo.root)?;
    let dir = repo.root.join(session::prefix(id));
    let markdown = if local {
        dir.join("plan.md").symlink_metadata().is_ok()
    } else {
        blobs
            .read(
                &head,
                &format!("{}/plan.md", session::prefix(id)),
                PLAN_LIMIT,
            )?
            .is_some()
    };
    if !markdown {
        if apply {
            return Err("recording validation requires plan.md".into());
        }
        // This report has no rows for the scan, so a finding is an error.
        session::scan_files(repo, id, &super::artifacts::inputs(repo, id, rev)?)?;
        let state = local.then(|| session::local(repo, id));
        let graph = Graph::open(repo).ok();
        let committed = || Some(&graph.as_ref()?.node(id).ok()?.state);
        let state = state.as_ref().map_or_else(committed, |s| s.as_ref().ok());
        // An approval has taken them over.
        if state.is_none_or(|state| state.approved_by.is_none()) {
            let scanner = Scanner::open(&plugins::roots(repo)?)?;
            for allowed in waiting(repo, &scanner, id)? {
                eprintln!("forge: warning: {allowed}; the approval needs --ack-warnings");
            }
        }
        return context::show(path, Some(id.into()), context::Query::Validate, json);
    }
    if apply && !local {
        return Err("record validation on the dispatcher checkout".into());
    }
    let docs = if local {
        session::local_dir(repo, id, false)?;
        Documents::load(|name| read(&dir, name))?
    } else {
        Documents::committed(&mut blobs, id, &head)?
    };
    let managed = docs
        .validation
        .as_ref()
        .is_some_and(|s| s.starts_with(MARKER))
        && !session::event_names(repo, &head, id, true)?.is_empty();
    if managed && !apply {
        session::scan_files(repo, id, &super::artifacts::inputs(repo, id, rev)?)?;
        return context::show(path, Some(id.into()), context::Query::Validate, json);
    }
    let scanner = Scanner::open(&plugins::roots(repo)?)?;
    let secret = secret_findings(repo, id, rev)?;
    let found = secret.iter().find(|r| r.severity == "error");
    if apply && let Some(found) = found {
        return Err(format!(
            "the secret scan found {}: {}; the report is not written",
            printable(&found.file),
            found.message
        ));
    }
    // Everything else quotes the plan or names files, so it waits.
    let blocked = found.is_some();
    let (mut findings, mut attachments) = (vec![], BTreeMap::new());
    if !blocked {
        findings = inspect(repo, &head, id, &docs)?;
        redact(&scanner, &mut findings);
        attachments = super::artifacts::attachments(repo, id, rev)?;
    }
    findings.extend(secret);
    let review = policy(repo, &head, &docs.plan);
    let charter = charter(repo, &head);
    let listed = object(&scanner, &attachments);
    let policy = review.as_ref().ok().and_then(Option::as_ref);
    let policy = policy.map(|p| policy_line(&scanner, p));
    let rename = session::remedy("path", "");
    for (source, text) in [
        ("the name of the session", session::prefix(id).as_str()),
        ("the name of an attachment", &listed),
        (crate::review::FILE, policy.as_deref().unwrap_or_default()),
    ] {
        repeated(&scanner, source, text, &rename)?;
    }
    waiting(repo, &scanner, id)?;
    let (report, verdict) = render(
        id,
        &docs,
        &now()?,
        &findings,
        &listed,
        policy.as_deref(),
        charter.as_ref().ok().and_then(Option::as_deref),
    );
    let previous = docs.validation.as_deref().map(hash);
    if apply {
        if docs.aborted
            || docs.status.is_some()
            || managed
            || !session::entries(&dir.join("events"))?.is_empty()
        {
            return Err("preserve existing session history; validation is frozen".into());
        }
        if previous.as_deref() != replace {
            return Err(
                "preserving prior validation; review and supply --replace with its current digest"
                    .into(),
            );
        }
        write(&dir, "validation.md", docs.validation.as_deref(), &report)?;
    }
    let saved = if apply {
        Some(report.as_str())
    } else {
        docs.validation.as_deref()
    };
    let stale = saved.is_some_and(|s| {
        blocked || stale(s, id, &docs, &attachments, &review, &charter) || outdated(s, &report)
    });
    let digest = saved
        .filter(|_| !stale)
        .map(|s| digest(id, &docs, &docs.plan, s));
    let phase = if docs.aborted {
        "aborted"
    } else if stale {
        "stale"
    } else if apply {
        if verdict == "errors" {
            "invalid"
        } else {
            "validated"
        }
    } else if let Some(v) = &docs.validation {
        super::verdict_phase(v)
    } else if planned(&docs.brainstorm, docs.research.as_deref()) {
        "planned"
    } else {
        "legacy"
    };
    let plan = legacy::parse(&docs.plan).ok().filter(|_| !blocked);
    let tasks = plan.as_ref().map(|p| p.tasks.len());
    let batches = plan.as_ref().map(|p| &p.order);
    let critical_path = plan
        .as_ref()
        .map(|p| model::validate_graph(&p.tasks))
        .transpose()?;
    let gate = docs.plan.to_lowercase().contains("entry gate")
        || docs.plan.to_lowercase().contains("do not dispatch");
    let mut text = report.clone();
    if stale {
        text.push_str("Stored validation is stale. Review and replace it before approval.\n");
    }
    if let Some(d) = &digest {
        text.push_str(&format!("Approval digest: {d}\n"));
    }
    if !apply && let Some(previous) = &previous {
        text.push_str(&format!("Existing validation: {previous}\n"));
    }
    let mut summary = json!({"session":id,"revision":head,"source":"plan.md","phase":phase,"verdict":verdict,"findings":findings,
        "digest":digest,"validation_digest":saved.map(hash),"applied":apply,"stale":stale,"attachments":attachments,
        "entry_gate":gate,"tasks":tasks,"batches":batches,"critical_path":critical_path});
    if let Ok(Some(review)) = review {
        summary["review"] = json!(review);
    }
    if let Ok(Some(sha)) = charter {
        summary["constitution"] = json!({"file":constitution::FILE,"sha256":sha});
    }
    session::emit(json, summary, text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_escaped_value_reads_as_the_same_value() {
        assert_eq!(escaped("7f3a").unwrap(), r#""\u0037f3a""#);
        for value in ["a\"b", "a\\u0041", "\"", "\\", "a\nb", "aß", "x"] {
            let raw = escaped(value).unwrap();
            let read: String = serde_json::from_str(&raw).unwrap();
            assert_eq!(read, value, "{raw}");
        }
        assert_eq!(escaped(""), None);
        assert_eq!(escaped("ß"), None);
    }
}
