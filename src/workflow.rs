//! The committed Markdown artifacts are the contract. The task model is a
//! projection; only the dispatcher may advance a status in the original text.
pub mod artifacts;
mod audit;
mod budget;
mod records;
mod validation;
pub use audit::{diff, dispatcher_delta, metadata, pinned_attachment};
pub const RECORDS: [&str; 8] = [
    "events/",
    "plan.md",
    "status.md",
    "validation.md",
    "brainstorm.md",
    "research.md",
    "aborted.md",
    "parent.json",
];
pub use records::{abort, project};
pub use validation::{committed_phase, validate};

use crate::{
    Result,
    events::State,
    git::{self, Blobs, PLAN_LIMIT, Repo},
    legacy, model, session,
};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Contract {
    pub attachments: std::collections::BTreeMap<String, String>,
    pub warnings: bool,
    pub entry_gate: bool,
    pub base: String,
    pub single_branch: bool,
    pub handed_off: bool,
    /// Pinned at validation; replay never reads the repository file again.
    pub cross_family: bool,
    pub families: std::collections::BTreeMap<String, String>,
}

pub fn now() -> Result<String> {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|e| e.to_string())
}

/// The raw verdict of a validation report (`ok`, `warnings` or `errors`).
pub fn verdict(report: &str) -> Option<&str> {
    report
        .lines()
        .find_map(|s| s.strip_prefix("Verdict:"))
        .map(|s| s.trim().trim_matches(['*', '`']))
}

/// Whether the report was recorded by `validate --apply`; other reports are
/// historical and bind nothing.
pub fn is_bound(report: &str) -> bool {
    report.starts_with(validation::MARKER)
}

pub fn verdict_phase(report: &str) -> &'static str {
    if matches!(verdict(report), Some("ok" | "warnings")) {
        "validated"
    } else {
        "invalid"
    }
}

pub fn hash(raw: &str) -> String {
    blake3::hash(raw.as_bytes()).to_hex().to_string()
}

fn read(dir: &Path, file: &str) -> Result<Option<String>> {
    let path = dir.join(file);
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => session::read(&path, PLAN_LIMIT).map(Some),
    }
}

fn write(dir: &Path, file: &str, before: Option<&str>, after: &str) -> Result<()> {
    if after.len() > PLAN_LIMIT {
        return Err(format!("{file} too large"));
    }
    let Some(before) = before else {
        return session::write_new(dir, file, after.as_bytes());
    };
    session::replace(&dir.join(file), before, after)
}

#[derive(clap::Args)]
pub struct Artifact {
    pub session: String,
    #[arg(long)]
    pub file: PathBuf,
    #[arg(long)]
    pub apply: bool,
}

/// The text below the first `## heading` up to the next section. Headings in
/// code blocks and deeper ones such as `### heading` do not count.
fn section<'a>(raw: &'a str, heading: &str) -> Option<&'a str> {
    let mut fence = None;
    let (mut start, mut end, mut offset) = (None, raw.len(), 0);
    for line in raw.split_inclusive('\n') {
        let at = offset;
        offset += line.len();
        if legacy::fenced(line, &mut fence) {
            continue;
        }
        let Some(title) = line.strip_prefix("## ") else {
            continue;
        };
        if start.is_some() {
            end = at;
            break;
        }
        if title.trim() == heading {
            start = Some(offset);
        }
    }
    let body = raw[start?..end].trim();
    (!body.is_empty() && !body.starts_with('<')).then_some(body)
}

fn preparation(brainstorm: &str, research: Option<&str>) -> Result<()> {
    if section(brainstorm, "Options").is_none() {
        return Err("brainstorm.md requires documented options".into());
    }
    if let Some(research) = research
        && (section(research, "Chosen direction").is_none()
            || section(research, "Code map").is_none())
    {
        return Err("research.md requires the chosen direction and a code map".into());
    }
    Ok(())
}

/// For small work `brainstorm.md` may carry the chosen direction and code map
/// itself, so `research.md` becomes optional (combined brief).
fn combined(brainstorm: &str) -> bool {
    section(brainstorm, "Chosen direction").is_some() && section(brainstorm, "Code map").is_some()
}

/// Before validation a Markdown session is `planned` once its brief is
/// complete: a non-empty `research.md` or a combined brief. `validate` and the
/// runner share this rule; otherwise the session reads as legacy.
pub(crate) fn planned(brainstorm: &str, research: Option<&str>) -> bool {
    research.is_some_and(|r| !r.is_empty()) || combined(brainstorm)
}

/// Ready to plan: `research.md` holds the direction and code map, or, when it
/// is absent, `brainstorm.md` does.
fn briefed(brainstorm: &str, research: Option<&str>) -> Result<()> {
    preparation(brainstorm, research)?;
    if research.is_none() && !combined(brainstorm) {
        return Err(
            "run research first or add the chosen direction and a code map to brainstorm.md".into(),
        );
    }
    Ok(())
}

pub fn artifact(path: &Path, input: Artifact, file: &str, json: bool) -> Result<()> {
    let repo = Repo::open(path)?;
    phase(&repo, input, file, json).map_err(|e| session::conceal(&repo, e))
}

/// Preview or write the artifact of one phase.
fn phase(repo: &Repo, input: Artifact, file: &str, json: bool) -> Result<()> {
    let id = &input.session;
    model::id(id)?;
    let _guard = input.apply.then(|| session::lock(repo)).transpose()?;
    let branch = format!("forge/{id}/session");
    let raw = artifacts::input(&input.file)?.replace("\r\n", "\n");
    session::scan_file(repo, id, file, &raw)?;
    let mut created = None;
    let dispatcher = if repo.branch != branch && file == "brainstorm.md" {
        repo.clean()?;
        let refs = Repo::refs(&repo.root)?;
        let trees = repo.worktrees(&refs)?;
        if refs.contains_key(id)
            || !repo
                .run(&["ls-tree", "--name-only", "HEAD", "--", &session::prefix(id)])?
                .is_empty()
        {
            return Err(format!("session already exists; inspect {branch}"));
        }
        let place = crate::placement::Placement::inspect(repo, &trees)?;
        let dest = place.root.join(id).join("session");
        place.check(&dest, &trees)?;
        preparation(&raw, None)?;
        if input.apply {
            place.prepare(dest.parent().ok_or("missing session directory")?)?;
            repo.create_worktree(&branch, &dest, &repo.rev("HEAD")?)?;
            created = Some(Repo::open(&dest)?);
        }
        dest
    } else {
        if repo.branch != branch {
            return Err(format!("use the dispatcher checkout {branch}"));
        }
        repo.root.clone()
    };
    let dir = dispatcher.join(session::prefix(id));
    crate::install::parents(&dir, false)?;
    if !session::entries(&dir.join("events"))?.is_empty()
        || (repo.branch == branch && !session::event_names(repo, "HEAD", id, true)?.is_empty())
    {
        return Err("preserving approved session history".into());
    }
    for existing in [
        file,
        "plan.toml",
        "aborted.md",
        "validation.md",
        "status.md",
    ] {
        if read(&dir, existing)?.is_some() {
            return Err(format!("preserving existing {existing}"));
        }
    }
    if file == "brainstorm.md" {
        preparation(&raw, None)?;
        if read(&dir, "research.md")?.is_some() || read(&dir, "plan.md")?.is_some() {
            return Err("session already advanced".into());
        }
    } else {
        let brainstorm = read(&dir, "brainstorm.md")?.ok_or("run brainstorm first")?;
        if file == "research.md" {
            if read(&dir, "plan.md")?.is_some() {
                return Err("plan already exists".into());
            }
            preparation(&brainstorm, Some(&raw))?;
        } else {
            briefed(&brainstorm, read(&dir, "research.md")?.as_deref())?;
            legacy::parse(&raw)?;
        }
    }
    let diff = git::draft_diff("", &raw)?;
    if input.apply {
        let target = session::local_dir(created.as_ref().unwrap_or(repo), id, true)?;
        write(&target, file, None, &raw)?;
    }
    session::emit(
        json,
        json!({"session":id,"dispatcher":dispatcher,"artifact":file,"digest":hash(&raw),
            "next_digest":hash(&raw),"diff":diff,"applied":input.apply}),
        format!(
            "{} · {file} · {}\n{diff}",
            dispatcher.display(),
            if input.apply { "written" } else { "preview" }
        ),
    );
    Ok(())
}

struct Documents {
    parent: Option<String>,
    brainstorm: String,
    /// Absent for a combined brief.
    research: Option<String>,
    plan: String,
    validation: Option<String>,
    status: Option<String>,
    aborted: bool,
    /// Supplementary `checks.md`, pinned as an attachment and budgeted.
    checks: Option<String>,
}

impl Documents {
    fn load(mut get: impl FnMut(&str) -> Result<Option<String>>) -> Result<Self> {
        if get("plan.toml")?.is_some() {
            return Err("both native and Markdown plans present".into());
        }
        Ok(Self {
            parent: get("parent.json")?,
            brainstorm: get("brainstorm.md")?.unwrap_or_default(),
            research: get("research.md")?,
            plan: get("plan.md")?.ok_or("missing plan.md")?,
            validation: get("validation.md")?,
            status: get("status.md")?,
            aborted: get("aborted.md")?.is_some(),
            checks: get("checks.md")?,
        })
    }

    fn committed(blobs: &mut Blobs, id: &str, rev: &str) -> Result<Self> {
        Self::load(|name| blobs.read(rev, &format!("{}/{name}", session::prefix(id)), PLAN_LIMIT))
    }

    fn fingerprint(&self, id: &str, pending: &str) -> String {
        let mut inputs = json!([
            "forge-markdown-v1",
            id,
            self.parent,
            self.brainstorm,
            // An absent file hashes as before: the empty string.
            self.research.as_deref().unwrap_or_default(),
            pending
        ]);
        // A present but empty research.md fails preparation; mark it so that
        // committing one makes an earlier report stale. Other inputs keep
        // their previous fingerprint.
        if self.research.as_deref() == Some("")
            && let Some(items) = inputs.as_array_mut()
        {
            items.push(json!("empty research.md"));
        }
        hash(&inputs.to_string())
    }

    fn replay(
        &self,
        id: &str,
        names: Vec<String>,
        mut event: impl FnMut(&str) -> Result<String>,
    ) -> Result<State> {
        if self
            .validation
            .as_ref()
            .is_none_or(|v| !v.starts_with(validation::MARKER))
        {
            return Err("read-only Markdown history; follow the repository workflow or explicitly validate a pending plan".into());
        }
        let old = legacy::parse(&self.plan)?;
        let pending = records::statuses(&self.plan, &old, |_| "pending")?;
        let mut state = validation::validated(id, self, &pending)?;
        for name in names {
            state.replay(&name, &event(&name)?)?;
        }
        for (task, status) in &old.statuses {
            let expected = if state.progress(task)?.integrated.is_some() {
                "done"
            } else {
                "pending"
            };
            if status != expected {
                return Err(format!(
                    "{task}: plan status does not match reviewed integrations"
                ));
            }
        }
        if self.aborted != state.aborted.is_some() {
            return Err("aborted.md disagrees with session history".into());
        }
        if state.metrics.claims + state.metrics.delegations > 0 {
            let base = &state.workflow.as_ref().ok_or("missing workflow")?.base;
            if records::baseline(self.status.as_deref().unwrap_or_default())? != base {
                return Err("execution baseline mismatch".into());
            }
            records::verify_status(self.status.as_deref().unwrap_or_default(), &state)?;
        } else if self.status.is_some() {
            return Err("preserve existing execution history; use a fresh session".into());
        }
        Ok(state)
    }
}

pub fn local(repo: &Repo, id: &str) -> Result<State> {
    let dir = session::local_dir(repo, id, false)?;
    let docs = Documents::load(|file| read(&dir, file))?;
    let events = dir.join("events");
    let names = session::entries(&events)?;
    if !names.starts_with(&session::event_names(repo, "HEAD", id, true)?) {
        return Err("committed event history was removed or rewritten".into());
    }
    docs.replay(id, names, |name| {
        session::read(&events.join(name), git::EVENT_LIMIT)
    })
}

pub fn committed(repo: &Repo, blobs: &mut Blobs, id: &str, rev: &str) -> Result<Option<State>> {
    let dir = session::prefix(id);
    let validation = blobs.read(rev, &format!("{dir}/validation.md"), PLAN_LIMIT)?;
    let bound = validation.as_deref().is_some_and(is_bound);
    let names = if bound {
        session::event_names(repo, rev, id, true)?
    } else {
        vec![]
    };
    if names.is_empty() {
        if blobs
            .read(rev, &format!("{dir}/status.md"), PLAN_LIMIT)?
            .is_some_and(|raw| raw.contains(records::SEAL))
        {
            return Err(format!(
                "{id}: sealed status without matching validation and events"
            ));
        }
        return Ok(None);
    }
    let docs = Documents::committed(blobs, id, rev)?;
    docs.replay(id, names, |name| {
        blobs
            .read(rev, &format!("{dir}/events/{name}"), git::EVENT_LIMIT)?
            .ok_or("missing event".into())
    })
    .map(Some)
}

pub fn approve(repo: &Repo, state: &State, base: &str) -> Result<()> {
    git::oid(base)?;
    let head = repo.rev("HEAD")?;
    repo.clean()?;
    repo.ancestor(base, &head)?;
    if state
        .plan
        .parent
        .as_ref()
        .is_some_and(|link| link.base != base)
    {
        return Err("child baseline differs from delegated base".into());
    }
    crate::graph::Graph::open(repo)?.check_parents(repo, state, &head)?;
    let id = &state.session;
    let docs = Documents::committed(&mut Blobs::open(&repo.root)?, id, &head)?;
    let pinned = docs.replay(id, vec![], |_| Err("unexpected event".into()))?;
    if pinned.digest != state.digest || state.count != 0 {
        return Err("commit the exact validated artifacts before approval".into());
    }
    validation::check_policy(repo, &head, &pinned, &docs)?;
    validation::check_paths(repo, &head, id, &docs)?;
    dispatcher_delta(repo, state, &head, base).map_err(|_| {
        "base differs outside session artifacts; review the original baseline".to_string()
    })?;
    session::scan_history(repo, state, Some(base))
}

/// A project that declares the Markdown contract must not silently switch to
/// the compatibility path merely because a different draft exists.
pub fn requires_markdown(repo: &Repo, revision: &str) -> Result<bool> {
    let contract =
        Blobs::open(&repo.root)?.read(revision, ".forge/workflows/README.md", PLAN_LIMIT)?;
    Ok(contract.is_some_and(|s| s.contains("plan.md") && s.contains("validation.md")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_reads_the_raw_value() {
        for (report, expected) in [
            ("# Validation\n\nVerdict: **ok**\n", Some("ok")),
            ("Verdict: **warnings**\n", Some("warnings")),
            ("Verdict: `errors`\n", Some("errors")),
            ("Verdict:   ok  \n", Some("ok")),
            ("# Validation\n\nNo verdict here.\n", None),
        ] {
            assert_eq!(verdict(report), expected, "{report:?}");
        }
        assert_eq!(verdict_phase("Verdict: **warnings**\n"), "validated");
        assert_eq!(verdict_phase("Verdict: **errors**\n"), "invalid");
        assert_eq!(verdict_phase("no verdict"), "invalid");
    }

    #[test]
    fn sections_start_at_their_own_heading() {
        assert_eq!(
            section("## Options\n\nA\n\n## Next\nB\n", "Options"),
            Some("A")
        );
        assert_eq!(section("## Options  \r\n\r\nA\r\n", "Options"), Some("A"));
        assert_eq!(
            section("## Options\n### A\nx\n", "Options"),
            Some("### A\nx")
        );
        // The heading and the next one only count outside code blocks.
        assert_eq!(
            section(
                "```\n## Options\nno\n```\n## Options\nA\n```\n## B\n```\n",
                "Options"
            ),
            Some("A\n```\n## B\n```")
        );
        for raw in [
            "### Options\n\nA\n",
            "```\n## Options\n\nA\n```\n",
            "Text ## Options\n\nA\n",
            "## Options\n\n<describe them>\n",
            "## Options\n\n## Next\nA\n",
            "",
        ] {
            assert_eq!(section(raw, "Options"), None, "{raw:?}");
        }
    }

    #[test]
    fn only_recorded_reports_are_bound() {
        let recorded = format!("{}# Validation\n\nVerdict: **ok**\n", validation::MARKER);
        assert!(is_bound(&recorded));
        assert!(!is_bound("# Validation\n\nVerdict: **ok**\n"));
    }

    #[test]
    fn only_an_empty_research_file_changes_the_fingerprint() {
        let docs = |research: Option<&str>| Documents {
            parent: None,
            brainstorm: "b".into(),
            research: research.map(Into::into),
            plan: String::new(),
            validation: None,
            status: None,
            aborted: false,
            checks: None,
        };
        // The encoding before an empty research.md was distinguished.
        let before = |research: &str| {
            hash(&json!(["forge-markdown-v1", "demo", null, "b", research, "p"]).to_string())
        };
        assert_eq!(docs(None).fingerprint("demo", "p"), before(""));
        assert_eq!(docs(Some("r")).fingerprint("demo", "p"), before("r"));
        assert_ne!(docs(Some("")).fingerprint("demo", "p"), before(""));
    }
}
