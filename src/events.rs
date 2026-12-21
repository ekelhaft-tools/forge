use crate::{
    Result, git,
    model::{self, Plan},
    usage::{Ledger, Observed, Usage, Verdict, Work},
};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Deserialize, Serialize, ValueEnum, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Changes,
}

#[derive(Clone, Copy, Deserialize, Serialize, ValueEnum, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    Fail,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Published,
    Authorized {
        by: String,
        digest: String,
        base: String,
        ack_warnings: bool,
        single_branch: bool,
        gate_receipt: Option<String>,
    },
    HandedOff {
        by: String,
        revision: String,
        pr: Option<String>,
        bypass: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    Paused {
        by: String,
        reason: String,
    },
    Resumed {
        by: String,
        reason: String,
    },
    Aborted {
        by: String,
        reason: String,
    },
    Released {
        task: String,
        by: String,
        reason: String,
    },
    Approved {
        by: String,
        digest: String,
    },
    Claimed {
        task: String,
        by: String,
        base: String,
    },
    Delegated {
        task: String,
        child: String,
        base: String,
        by: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    Accepted {
        task: String,
        child: String,
        revision: String,
        digest: String,
        tip: String,
        integrated: String,
    },
    Submitted {
        task: String,
        by: String,
        revision: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        /// Resolved model family of the implementer, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        family: Option<String>,
    },
    Reviewed {
        task: String,
        by: String,
        revision: String,
        decision: Decision,
        note: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        family: Option<String>,
    },
    Verified {
        task: String,
        revision: String,
        check: String,
        outcome: Outcome,
        receipt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Box<crate::evidence::Envelope>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    Completed {
        task: String,
        integrated: String,
    },
    Archived,
}

impl Action {
    /// The model and usage a harness reported with the reply that produced
    /// this work event. Other actions never carry a report.
    fn report(&self) -> (Option<&str>, Option<&Usage>) {
        match self {
            Self::Submitted { model, usage, .. }
            | Self::Reviewed { model, usage, .. }
            | Self::Verified { model, usage, .. }
            | Self::HandedOff { model, usage, .. }
            | Self::Delegated { model, usage, .. } => (model.as_deref(), usage.as_ref()),
            // Every variant is listed so that a new carrier of usage cannot
            // skip validation unnoticed.
            Self::Published
            | Self::Authorized { .. }
            | Self::Paused { .. }
            | Self::Resumed { .. }
            | Self::Aborted { .. }
            | Self::Released { .. }
            | Self::Approved { .. }
            | Self::Claimed { .. }
            | Self::Accepted { .. }
            | Self::Completed { .. }
            | Self::Archived => (None, None),
        }
    }

    /// The usage ledger's view of a work event.
    fn observation(&self) -> Option<Observed> {
        let (task, work, verdict) = match self {
            Self::Submitted { task, .. } => (Some(task), Work::Implement, Verdict::None),
            Self::Reviewed { task, decision, .. } => (
                Some(task),
                Work::Review,
                if *decision == Decision::Approve {
                    Verdict::Approved
                } else {
                    Verdict::Changes
                },
            ),
            Self::Verified { task, outcome, .. } => (
                Some(task),
                Work::Verify,
                if *outcome == Outcome::Fail {
                    Verdict::Failed
                } else {
                    Verdict::None
                },
            ),
            Self::Delegated { task, .. } => (Some(task), Work::Split, Verdict::None),
            Self::HandedOff { .. } => (None, Work::Handoff, Verdict::None),
            Self::Published
            | Self::Authorized { .. }
            | Self::Paused { .. }
            | Self::Resumed { .. }
            | Self::Aborted { .. }
            | Self::Released { .. }
            | Self::Approved { .. }
            | Self::Claimed { .. }
            | Self::Accepted { .. }
            | Self::Completed { .. }
            | Self::Archived => return None,
        };
        let (model, usage) = self.report();
        Some(Observed {
            task: task.cloned(),
            work,
            verdict,
            model: model.map(Into::into),
            usage: usage.cloned(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    version: u8,
    session: String,
    plan: String,
    sequence: usize,
    previous: Option<String>,
    pub action: Action,
}

#[derive(Clone, Serialize)]
pub struct Check {
    pub outcome: Outcome,
    pub receipt: String,
    pub structured: bool,
}

#[derive(Clone, Default, Serialize)]
pub struct Progress {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Proof>,
    pub owner: Option<String>,
    pub base: Option<String>,
    pub revision: Option<String>,
    pub reviewer: Option<String>,
    pub review_note: Option<String>,
    pub changes: Option<String>,
    pub checks: BTreeMap<String, Check>,
    pub integrated: Option<String>,
    /// Family recorded with the active submission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    /// Family of the approving reviewer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer_family: Option<String>,
}

/// Satisfies the cross-family rule as a reviewer against every implementer
/// family. Only the committed mapping can assign it to an actor.
pub const HUMAN: &str = "human";

/// Resolve the family of `by` from a reported value and the repository
/// mapping. Both must agree when both exist; `None` means unknown.
pub fn resolve_family(
    families: &BTreeMap<String, String>,
    by: &str,
    reported: Option<&str>,
) -> Result<Option<String>> {
    let mapped = families.get(by);
    let Some(reported) = reported else {
        return Ok(mapped.cloned());
    };
    let reported = crate::review::family_id(reported)?;
    match mapped {
        Some(family) if *family == reported => Ok(Some(reported)),
        Some(family) => Err(format!(
            "{by}: reported family {reported} contradicts the mapped family {family}"
        )),
        None if reported == HUMAN => Err(format!(
            "{by}: family {HUMAN} must be assigned in {}",
            crate::review::FILE
        )),
        None => Ok(Some(reported)),
    }
}

/// The cross-family rule for an approving review, on every write and replay.
pub fn cross_family_approval(implementer: Option<&str>, reviewer: Option<&str>) -> Result<()> {
    let implementer = implementer.ok_or("cross-family review requires the implementer's family")?;
    match reviewer {
        None => Err("cross-family review requires the reviewer's family".into()),
        Some(HUMAN) => Ok(()),
        Some(family) if family == implementer => Err(format!(
            "cross-family review requires a reviewer family other than {family}"
        )),
        Some(_) => Ok(()),
    }
}

fn recorded_family(family: Option<&String>) -> Result<()> {
    if let Some(family) = family
        && crate::review::family_id(family)? != *family
    {
        return Err(format!("unnormalized family {family}"));
    }
    Ok(())
}

#[derive(Clone, Serialize)]
pub struct Proof {
    pub digest: String,
    pub tip: String,
}

impl Progress {
    pub fn missing<'a>(&self, task: &'a model::Task) -> Vec<&'a str> {
        if self.accepted.is_some() {
            return vec![];
        }
        task.verify
            .iter()
            .filter(|check| self.checks.get(*check).map(|c| c.outcome) != Some(Outcome::Pass))
            .map(String::as_str)
            .collect()
    }

    pub fn integrable(&self, task: &model::Task) -> Result<()> {
        if self.reviewer.is_none() || self.integrated.is_some() {
            return Err("completion requires an open, approved submission".into());
        }
        if let Some(check) = self.missing(task).first() {
            return Err(format!("missing passing verification: {check}"));
        }
        Ok(())
    }

    pub fn status(&self) -> &'static str {
        if self.integrated.is_some() {
            "done"
        } else if self.child.is_some() {
            "delegated"
        } else if self.changes.is_some() {
            "changes_requested"
        } else if self.reviewer.is_some() {
            "approved"
        } else if self.revision.is_some() {
            "submitted"
        } else if self.owner.is_some() {
            "claimed"
        } else {
            "pending"
        }
    }

    fn check_revision(&self, revision: &str) -> Result<()> {
        if self.integrated.is_some()
            || self.revision.as_deref() != Some(revision)
            || self.changes.is_some()
        {
            return Err("not the active submission".into());
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize)]
pub struct Metrics {
    pub claims: usize,
    pub releases: usize,
    pub submissions: usize,
    pub change_requests: usize,
    pub reviews: usize,
    pub checks: usize,
    pub failed_checks: usize,
    pub completions: usize,
    pub peak_claims: usize,
    pub delegations: usize,
    pub accepted: usize,
}

#[derive(Clone)]
pub struct State {
    pub session: String,
    pub plan: Plan,
    pub digest: String,
    pub last: Option<String>,
    pub count: usize,
    pub approved_by: Option<String>,
    /// Last dispatcher tree covered by a completed or accepted task, in event order.
    pub integration_tip: Option<String>,
    pub archived: bool,
    pub paused: Option<String>,
    pub aborted: Option<String>,
    pub tasks: BTreeMap<String, Progress>,
    pub metrics: Metrics,
    /// Work events with their reported usage, for analytics.
    pub usage: Ledger,
    pub workflow: Option<crate::workflow::Contract>,
}

impl State {
    pub fn draft(session: &str, raw: &str) -> Result<Self> {
        model::id(session)?;
        let plan = Plan::parse(raw, session)?;
        Ok(Self::new(
            session,
            plan,
            blake3::hash(raw.as_bytes()).to_hex().to_string(),
        ))
    }

    pub fn new(session: &str, plan: Plan, digest: String) -> Self {
        let tasks = plan
            .tasks
            .iter()
            .map(|t| (t.id.clone(), Progress::default()))
            .collect();
        Self {
            session: session.into(),
            plan,
            digest,
            last: None,
            count: 0,
            approved_by: None,
            integration_tip: None,
            archived: false,
            paused: None,
            aborted: None,
            tasks,
            metrics: Metrics::default(),
            usage: Ledger::default(),
            workflow: None,
        }
    }

    /// The plan's own policy or the repository default pinned at validation.
    pub fn cross_family(&self) -> bool {
        self.plan.review.is_some() || self.workflow.as_ref().is_some_and(|w| w.cross_family)
    }

    pub fn direct(&self, name: &str) -> bool {
        self.workflow.as_ref().is_some_and(|w| {
            w.single_branch
                || self
                    .plan
                    .batch(name)
                    .is_some_and(|(_, b)| b.strategy == model::Strategy::Sequential)
        })
    }

    pub fn acceptable_child(&self) -> bool {
        self.approved_by.is_some()
            && (self.archived || (self.workflow.is_none() && self.phase() == "complete"))
    }

    /// A Markdown parallel batch is reviewed as one wave, even when the
    /// harness has fewer workers than the number of tasks in that batch.
    pub fn awaiting_wave(&self, name: &str, integration: bool) -> bool {
        if self.workflow.is_none() || self.direct(name) {
            return false;
        }
        self.plan.batch(name).is_some_and(|(_, batch)| {
            batch.tasks.iter().any(|id| {
                let p = &self.tasks[id];
                if p.integrated.is_some() {
                    return false;
                }
                if p.child.is_some() {
                    return true;
                }
                p.revision.is_none()
                    || (integration
                        && (p.reviewer.is_none()
                            || p.changes.is_some()
                            || self.plan.task(id).is_ok_and(|t| !p.missing(t).is_empty())))
            })
        })
    }

    pub fn before(&self, name: &str) -> Result<Vec<&str>> {
        let task = self.plan.task(name)?;
        let Some((index, batch)) = self.plan.batch(name) else {
            return Ok(task.depends.iter().map(String::as_str).collect());
        };
        let mut earlier: Vec<_> = self.plan.batches[..index]
            .iter()
            .flat_map(|b| b.tasks.iter().map(String::as_str))
            .collect();
        if self.direct(name) || batch.strategy == model::Strategy::Sequential {
            earlier.extend(
                batch
                    .tasks
                    .iter()
                    .take_while(|t| *t != name)
                    .map(String::as_str),
            );
        }
        Ok(earlier)
    }

    pub fn phase(&self) -> &'static str {
        if self.archived {
            "archived"
        } else if self.aborted.is_some() {
            "aborted"
        } else if self.paused.is_some() {
            "paused"
        } else if self.count == 0 {
            "draft"
        } else if self.approved_by.is_none() {
            "awaiting_approval"
        } else if self.tasks.values().all(|p| p.integrated.is_some()) {
            "complete"
        } else {
            "active"
        }
    }

    pub fn progress(&self, task: &str) -> Result<&Progress> {
        self.tasks
            .get(task)
            .ok_or_else(|| format!("unknown task {task}"))
    }

    pub fn ready(&self, name: &str) -> Result<()> {
        let task = self.plan.task(name)?;
        if self.plan.hold.is_some() {
            return Err("held".into());
        }
        if self.approved_by.is_none()
            || self.archived
            || self.paused.is_some()
            || self.aborted.is_some()
        {
            return Err(self.phase().into());
        }
        if self.progress(name)?.owner.is_some() {
            return Err(self.progress(name)?.status().into());
        }
        for dep in self.before(name)? {
            if self.progress(dep)?.integrated.is_none() {
                return Err(format!("waiting for {dep}"));
            }
        }
        for other in &self.plan.tasks {
            let state = self.progress(&other.id)?;
            if state.owner.is_some()
                && state.integrated.is_none()
                && let Some(path) = task.conflicts(other)
            {
                return Err(format!("{path} held by {}", other.id));
            }
        }
        Ok(())
    }

    pub fn encode(&self, action: Action) -> Result<String> {
        let event = Event {
            version: 1,
            session: self.session.clone(),
            plan: self.digest.clone(),
            previous: self.last.clone(),
            sequence: self.count + 1,
            action,
        };
        let mut raw = serde_json::to_string(&event).map_err(|e| e.to_string())?;
        raw.push('\n');
        Ok(raw)
    }

    /// Apply exactly the same transition checks to new writes and replay.
    pub fn replay(&mut self, filename: &str, raw: &str) -> Result<()> {
        if raw.len() > git::EVENT_LIMIT || self.count >= 100_000 {
            return Err("event limit exceeded".into());
        }
        let digest = blake3::hash(raw.as_bytes()).to_hex().to_string();
        let expected = format!("{:08}-{digest}.json", self.count + 1);
        if filename != expected {
            return Err(format!("expected {expected}, found {filename}"));
        }
        let event: Event = serde_json::from_str(raw).map_err(|e| format!("{filename}: {e}"))?;
        if event.version != 1
            || event.session != self.session
            || event.plan != self.digest
            || event.sequence != self.count + 1
            || event.previous != self.last
        {
            return Err(format!(
                "{filename}: version, session, plan or event chain mismatch"
            ));
        }
        self.apply(event.action)?;
        self.count += 1;
        self.last = Some(digest);
        Ok(())
    }

    fn apply(&mut self, action: Action) -> Result<()> {
        if let Some(reason) = &self.plan.hold {
            return Err(format!("plan on hold: {reason}"));
        }
        if self.archived {
            return Err("session is archived".into());
        }
        if self.aborted.is_some() {
            return Err("session is aborted".into());
        }
        if self.paused.is_some()
            && !matches!(action, Action::Resumed { .. } | Action::Aborted { .. })
        {
            return Err("session is paused".into());
        }
        if self.count == 0 && !matches!(action, Action::Published | Action::Authorized { .. }) {
            return Err("publish the plan first".into());
        }
        let (model, usage) = action.report();
        crate::usage::check(model, usage)?;
        let seen = action.observation();
        let completed = match &action {
            Action::Completed { task, .. } => Some(task.clone()),
            _ => None,
        };
        match &action {
            Action::Paused { by, reason }
            | Action::Aborted { by, reason }
            | Action::Resumed { by, reason }
            | Action::Released { by, reason, .. } => {
                model::id(by)?;
                model::text(reason)?;
                if self.phase() == "complete" {
                    return Err("session already complete".into());
                }
            }
            _ => {}
        }
        match action {
            Action::Authorized {
                by,
                digest,
                base,
                ack_warnings,
                single_branch,
                gate_receipt,
            } => {
                model::id(&by)?;
                git::oid(&base)?;
                let contract = self.workflow.as_mut().ok_or("not a Markdown session")?;
                if self.count != 0 || self.digest != digest {
                    return Err("duplicate approval or plan digest mismatch".into());
                }
                if contract.warnings && !ack_warnings {
                    return Err("validation warnings require explicit human --ack-warnings".into());
                }
                if let Some(receipt) = gate_receipt {
                    model::text(&receipt)?;
                } else if contract.entry_gate {
                    return Err("entry gate requires reviewed evidence via --gate-receipt".into());
                }
                contract.base = base;
                contract.single_branch = single_branch;
                self.approved_by = Some(by);
            }
            Action::HandedOff {
                by,
                revision,
                pr,
                bypass,
                model: _,
                usage: _,
            } => {
                model::id(&by)?;
                git::oid(&revision)?;
                if self.phase() != "complete" {
                    return Err("handoff requires a completed session".into());
                }
                let contract = self.workflow.as_mut().ok_or("not a Markdown session")?;
                if contract.handed_off {
                    return Err("duplicate handoff".into());
                }
                match (pr, bypass) {
                    (Some(url), None)
                        if url.starts_with("https://") && !url.contains(char::is_whitespace) =>
                    {
                        model::text(&url)?
                    }
                    (None, Some(reason)) => model::text(&reason)?,
                    _ => {
                        return Err(
                            "supply one HTTPS PR link or an explicitly requested bypass reason"
                                .into(),
                        );
                    }
                }
                contract.handed_off = true;
            }
            Action::Published if self.count == 0 && self.workflow.is_none() => {}
            Action::Published => return Err("plan already published".into()),
            Action::Paused { reason, .. } => self.paused = Some(reason),
            Action::Resumed { .. } => {
                self.paused.take().ok_or("session is not paused")?;
            }
            Action::Aborted { reason, .. } => {
                self.paused = None;
                self.aborted = Some(reason);
            }
            Action::Released { task, by, .. } => {
                let p = self.tasks.get_mut(&task).ok_or("unknown task")?;
                if p.status() != "claimed"
                    || (p.owner.as_ref() != Some(&by) && self.approved_by.as_ref() != Some(&by))
                {
                    return Err(
                        "only the owner or approver can release an unsubmitted claim".into(),
                    );
                }
                *p = Progress::default();
                self.metrics.releases += 1;
            }
            Action::Approved { by, digest } => {
                model::id(&by)?;
                if self.approved_by.is_some() || digest != self.digest {
                    return Err("duplicate approval or plan digest mismatch".into());
                }
                self.approved_by = Some(by);
            }
            Action::Claimed { task, by, base } => {
                model::id(&by)?;
                git::oid(&base)?;
                self.ready(&task)?;
                let progress = self.tasks.get_mut(&task).ok_or("unknown task")?;
                progress.owner = Some(by);
                progress.base = Some(base);
                let m = &mut self.metrics;
                m.claims += 1;
                m.peak_claims = m.peak_claims.max(m.claims - m.completions - m.releases);
            }
            Action::Delegated {
                task,
                child,
                base,
                by,
                model: _,
                usage: _,
            } => {
                model::id(&by)?;
                model::id(&child)?;
                git::oid(&base)?;
                if child == self.session
                    || self
                        .tasks
                        .values()
                        .any(|p| p.child.as_ref() == Some(&child))
                {
                    return Err("self or duplicate delegation".into());
                }
                let p = self.progress(&task)?;
                if p.owner.is_some() {
                    if p.status() != "claimed"
                        || p.owner.as_ref() != Some(&by)
                        || p.base.as_ref() != Some(&base)
                    {
                        return Err("only a matching unsubmitted claim can be delegated".into());
                    }
                    self.metrics.releases += 1;
                } else {
                    self.ready(&task)?;
                }
                let p = self.tasks.get_mut(&task).ok_or("unknown parent task")?;
                p.owner = Some(by);
                p.base = Some(base);
                p.child = Some(child);
                self.metrics.delegations += 1;
            }
            Action::Accepted {
                task,
                child,
                revision,
                digest,
                tip,
                integrated,
            } => {
                git::oid(&revision)?;
                git::oid(&integrated)?;
                for hash in [&digest, &tip] {
                    blake3::Hash::from_hex(hash).map_err(|_| "invalid child proof")?;
                }
                let p = self.tasks.get_mut(&task).ok_or("unknown parent task")?;
                if p.child.as_ref() != Some(&child) || p.status() != "delegated" {
                    return Err("accept requires an open delegation to this child".into());
                }
                p.revision = Some(revision);
                self.integration_tip = Some(integrated.clone());
                p.integrated = Some(integrated);
                p.accepted = Some(Proof { digest, tip });
                self.metrics.accepted += 1;
            }
            Action::Submitted {
                task,
                by,
                revision,
                model: _,
                usage: _,
                family,
            } => {
                git::oid(&revision)?;
                recorded_family(family.as_ref())?;
                if self.cross_family() && family.is_none() {
                    return Err("cross-family review requires the implementer's family".into());
                }
                let progress = self.tasks.get_mut(&task).ok_or("unknown task")?;
                if progress.child.is_some()
                    || progress.owner.as_ref() != Some(&by)
                    || progress.integrated.is_some()
                    || progress.revision.as_ref() == Some(&revision)
                {
                    return Err("submission requires the current owner and a new revision".into());
                }
                progress.revision = Some(revision);
                progress.reviewer = None;
                progress.review_note = None;
                progress.changes = None;
                progress.checks.clear();
                progress.family = family;
                progress.reviewer_family = None;
                self.metrics.submissions += 1;
            }
            Action::Reviewed {
                task,
                by,
                revision,
                decision,
                note,
                model: _,
                usage: _,
                family,
            } => {
                model::id(&by)?;
                model::text(&note)?;
                recorded_family(family.as_ref())?;
                let rule = self.cross_family();
                if self.workflow.is_some()
                    && (self.awaiting_wave(&task, false)
                        || !self
                            .progress(&task)?
                            .missing(self.plan.task(&task)?)
                            .is_empty())
                {
                    return Err(
                        "finish the implementation wave and task checks before review".into(),
                    );
                }
                let p = self.tasks.get_mut(&task).ok_or("unknown task")?;
                p.check_revision(&revision)?;
                if p.owner.as_ref() == Some(&by) || p.reviewer.is_some() {
                    return Err("requires a different reviewer and an unreviewed submission".into());
                }
                if rule && decision == Decision::Approve {
                    cross_family_approval(p.family.as_deref(), family.as_deref())?;
                }
                self.metrics.reviews += 1;
                match decision {
                    Decision::Approve => {
                        p.reviewer = Some(by);
                        p.review_note = Some(note);
                        p.reviewer_family = family;
                    }
                    Decision::Changes => {
                        self.metrics.change_requests += 1;
                        p.changes = Some(note);
                    }
                }
            }
            Action::Verified {
                task,
                revision,
                check,
                outcome,
                receipt,
                evidence,
                model: _,
                usage: _,
            } => {
                model::text(&receipt)?;
                if self.awaiting_wave(&task, false) {
                    return Err("finish the implementation wave before verification".into());
                }
                if let Some(record) = &evidence
                    && record.reference(&revision, &check, outcome)? != receipt
                {
                    return Err("receipt digest mismatch".into());
                }
                if !self.plan.task(&task)?.verify.contains(&check) {
                    return Err(format!("undeclared check: {check}"));
                }
                let p = self.tasks.get_mut(&task).ok_or("unknown task")?;
                p.check_revision(&revision)?;
                self.metrics.checks += 1;
                self.metrics.failed_checks += usize::from(outcome == Outcome::Fail);
                p.checks.insert(
                    check,
                    Check {
                        outcome,
                        receipt,
                        structured: evidence.is_some(),
                    },
                );
            }
            Action::Completed { task, integrated } => {
                git::oid(&integrated)?;
                if self.awaiting_wave(&task, true) {
                    return Err("finish parallel reviews before integration".into());
                }
                let p = self.tasks.get_mut(&task).ok_or("unknown task")?;
                p.integrable(self.plan.task(&task)?)?;
                self.integration_tip = Some(integrated.clone());
                p.integrated = Some(integrated);
                self.metrics.completions += 1;
            }
            Action::Archived => {
                if self.workflow.as_ref().is_some_and(|w| !w.handed_off) {
                    return Err("PR or documented bypass required before archive".into());
                }
                if self.phase() != "complete" {
                    return Err("only a completed session can be archived".into());
                }
                self.archived = true;
            }
        }
        // Only a transition that passed every check reaches the ledger.
        if let Some(seen) = seen {
            self.usage.observe(seen);
        }
        if let Some(task) = completed {
            self.usage.completed(&task);
        }
        Ok(())
    }
}
