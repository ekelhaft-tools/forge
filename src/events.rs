use crate::{
    Result, git,
    model::{self, Plan},
    plugins::{Deliveries, Record},
    secrets::Exception,
    usage::{Ledger, Observed, Usage, Verdict, Work},
};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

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
        /// Findings of the secret scan that were allowed before the approval.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        exceptions: Vec<Exception>,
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
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        exceptions: Vec<Exception>,
    },
    /// The approver allows findings of the secret scan.
    Excepted {
        by: String,
        exception: Exception,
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
        /// What context providers delivered for this work: sizes, counts,
        /// error kinds and keyed fingerprints, never the notes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<Vec<Record>>,
        /// Older distinct deliveries left out to keep the event small.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_omitted: Option<usize>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<Vec<Record>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_omitted: Option<usize>,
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
            | Self::Excepted { .. }
            | Self::Claimed { .. }
            | Self::Accepted { .. }
            | Self::Completed { .. }
            | Self::Archived => (None, None),
        }
    }

    /// What people and agents wrote into this event, by field. Task and
    /// session IDs come from the plan, and `context` from the delivery log;
    /// both are scanned there. Fields whose form is fixed are left out.
    pub fn texts(&self) -> Result<Vec<(&'static str, Cow<'_, str>)>> {
        let mut texts: Vec<(&'static str, Option<&str>)> = vec![];
        let (mut granted, mut envelope) = (&[][..], None);
        // Every variant is listed so that a new text cannot skip the scan
        // unnoticed.
        match self {
            Self::Authorized {
                by,
                gate_receipt,
                exceptions,
                ..
            } => {
                texts.extend([
                    ("by", Some(&**by)),
                    ("gate-receipt", gate_receipt.as_deref()),
                ]);
                granted = exceptions;
            }
            Self::Approved { by, exceptions, .. } => {
                texts.push(("by", Some(by)));
                granted = exceptions;
            }
            Self::Excepted { by, exception } => {
                texts.push(("by", Some(by)));
                granted = std::slice::from_ref(exception);
            }
            Self::HandedOff {
                by,
                pr,
                bypass,
                model,
                ..
            } => texts.extend([
                ("by", Some(&**by)),
                ("pr", pr.as_deref()),
                ("bypass", bypass.as_deref()),
                ("model", model.as_deref()),
            ]),
            Self::Paused { by, reason }
            | Self::Resumed { by, reason }
            | Self::Aborted { by, reason }
            | Self::Released { by, reason, .. } => {
                texts.extend([("by", Some(&**by)), ("reason", Some(reason))]);
            }
            Self::Claimed { by, .. } => texts.push(("by", Some(by))),
            Self::Delegated { by, model, .. } => {
                texts.extend([("by", Some(&**by)), ("model", model.as_deref())]);
            }
            Self::Submitted {
                by, model, family, ..
            } => texts.extend([
                ("by", Some(&**by)),
                ("model", model.as_deref()),
                ("family", family.as_deref()),
            ]),
            Self::Reviewed {
                by,
                note,
                model,
                family,
                ..
            } => texts.extend([
                ("by", Some(&**by)),
                ("note", Some(note)),
                ("model", model.as_deref()),
                ("family", family.as_deref()),
            ]),
            Self::Verified {
                receipt,
                evidence,
                model,
                ..
            } => {
                texts.extend([("receipt", Some(&**receipt)), ("model", model.as_deref())]);
                envelope = evidence.as_deref();
            }
            Self::Published | Self::Accepted { .. } | Self::Completed { .. } | Self::Archived => {}
        }
        for exception in granted {
            texts.push(("reason", Some(&exception.reason)));
            texts.extend(
                exception
                    .findings
                    .iter()
                    .map(|f| ("place", Some(&*f.place))),
            );
        }
        let mut all: Vec<_> = texts
            .into_iter()
            .filter_map(|(name, text)| Some((name, Cow::Borrowed(text?))))
            .collect();
        if let Some(envelope) = envelope {
            let raw = serde_json::to_string(envelope).map_err(|e| e.to_string())?;
            all.push(("evidence", Cow::Owned(raw)));
        }
        Ok(all)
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
            | Self::Excepted { .. }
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
    /// Whether a check failed, which sends the task back to its implementer.
    pub fn failed(&self) -> bool {
        self.checks.values().any(|c| c.outcome == Outcome::Fail)
    }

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
    /// Provider deliveries recorded with submissions and reviews, for
    /// analytics.
    pub deliveries: Deliveries,
    /// What the approver allowed the secret scan to pass, each with the
    /// digest of its event.
    pub exceptions: Vec<(String, Exception)>,
    /// Per task, its `Submitted` and `Released` events so far. Unlike
    /// `Progress` it never resets: it names the rounds of delivered context.
    rounds: BTreeMap<String, u64>,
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
            deliveries: Deliveries::default(),
            exceptions: vec![],
            rounds: BTreeMap::new(),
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

    /// Only the approver allows findings, also after the last task.
    pub fn may_except(&self, by: &str) -> Result<()> {
        if !matches!(self.phase(), "active" | "complete") {
            return Err(self.phase().into());
        }
        match &self.approved_by {
            Some(approver) if approver == by => Ok(()),
            Some(approver) => Err(format!(
                "only {approver}, who approved the session, can allow a finding"
            )),
            None => Err("awaiting_approval".into()),
        }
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

    /// The reverse of `before`, followed to its end: every task that can only
    /// start once `name` is integrated.
    pub fn after(&self, name: &str) -> BTreeSet<&str> {
        if let Some((index, batch)) = self.plan.batch(name) {
            // Dependencies lead to earlier batches only.
            let sequential = batch.strategy == model::Strategy::Sequential;
            let rest = batch.tasks.iter().skip_while(|t| *t != name).skip(1);
            return rest
                .filter(|t| sequential || self.direct(t))
                .chain(self.plan.batches[index + 1..].iter().flat_map(|b| &b.tasks))
                .map(String::as_str)
                .collect();
        }
        let mut found = BTreeSet::new();
        let mut next = vec![name];
        while let Some(prior) = next.pop() {
            for task in &self.plan.tasks {
                if task.depends.iter().any(|d| d == prior) && found.insert(task.id.as_str()) {
                    next.push(&task.id);
                }
            }
        }
        found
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

    /// The task's round: how many `Submitted` and `Released` events it has
    /// had. Provider deliveries are logged with the round of their packet.
    pub fn round(&self, task: &str) -> u64 {
        self.rounds.get(task).copied().unwrap_or(0)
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
        self.apply(event.action, &digest)?;
        self.count += 1;
        self.last = Some(digest);
        Ok(())
    }

    fn apply(&mut self, action: Action, event: &str) -> Result<()> {
        let recorded = |e: Vec<Exception>| e.into_iter().map(|e| (event.to_owned(), e)).collect();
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
                exceptions,
            } => {
                model::id(&by)?;
                exceptions.iter().try_for_each(Exception::check)?;
                git::recorded_oid(&base)?;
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
                self.exceptions = recorded(exceptions);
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
                git::recorded_oid(&revision)?;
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
                *self.rounds.entry(task).or_default() += 1;
            }
            Action::Approved {
                by,
                digest,
                exceptions,
            } => {
                model::id(&by)?;
                exceptions.iter().try_for_each(Exception::check)?;
                if self.approved_by.is_some() || digest != self.digest {
                    return Err("duplicate approval or plan digest mismatch".into());
                }
                self.approved_by = Some(by);
                self.exceptions = recorded(exceptions);
            }
            Action::Excepted { by, exception } => {
                self.may_except(&by)?;
                exception.check()?;
                self.exceptions.push((event.to_owned(), exception));
            }
            Action::Claimed { task, by, base } => {
                model::id(&by)?;
                git::recorded_oid(&base)?;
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
                git::recorded_oid(&base)?;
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
                git::recorded_oid(&revision)?;
                git::recorded_oid(&integrated)?;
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
                context,
                context_omitted,
            } => {
                git::recorded_oid(&revision)?;
                recorded_family(family.as_ref())?;
                context.iter().flatten().try_for_each(Record::check)?;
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
                self.deliveries.add(context.as_deref(), context_omitted);
                *self.rounds.entry(task).or_default() += 1;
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
                context,
                context_omitted,
            } => {
                model::id(&by)?;
                model::text(&note)?;
                recorded_family(family.as_ref())?;
                context.iter().flatten().try_for_each(Record::check)?;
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
                self.deliveries.add(context.as_deref(), context_omitted);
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
                git::recorded_oid(&integrated)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::ErrorKind;
    use serde_json::json;

    const PLAN: &str = r#"version = 1
title = "Record deliveries"
[[task]]
id = "T1"
title = "Write the page"
kind = "docs"
owns = ["one.md"]
depends = []
verify = ["docs"]
"#;

    /// A session with T1 claimed by `alice`, and a way to write events.
    fn claimed() -> State {
        let mut state = State::draft("demo", PLAN).unwrap();
        let digest = state.digest.clone();
        for action in [
            Action::Published,
            Action::Approved {
                by: "lead".into(),
                digest,
                exceptions: vec![],
            },
            Action::Claimed {
                task: "T1".into(),
                by: "alice".into(),
                base: "1".repeat(40),
            },
        ] {
            write(&mut state, action).unwrap();
        }
        state
    }

    /// Give every text that a person or an agent writes a value of its own.
    fn mark(value: &mut serde_json::Value, marks: &mut Vec<String>) {
        const FREE: [&str; 10] = [
            "by",
            "reason",
            "gate_receipt",
            "pr",
            "bypass",
            "model",
            "family",
            "note",
            "receipt",
            "place",
        ];
        if let Some(fields) = value.as_object_mut() {
            for (name, value) in fields {
                if FREE.contains(&name.as_str()) {
                    marks.push(format!("text {}", marks.len()));
                    *value = json!(marks.last());
                } else {
                    mark(value, marks);
                }
            }
        }
        for value in value.as_array_mut().into_iter().flatten() {
            mark(value, marks);
        }
    }

    #[test]
    fn every_free_text_of_an_event_is_scanned() {
        let allowed = json!({"reason": "", "findings": [
            {"rule": "jwt", "place": "", "fingerprint": "f"},
            {"rule": "jwt", "place": "", "fingerprint": "e"}
        ]});
        for mut event in [
            json!({"type": "authorized", "by": "", "digest": "d", "base": "b", "gate_receipt": "",
                "ack_warnings": true, "single_branch": false, "exceptions": [allowed, allowed]}),
            json!({"type": "handed_off", "by": "", "revision": "r", "pr": "", "bypass": "", "model": ""}),
            json!({"type": "paused", "by": "", "reason": ""}),
            json!({"type": "resumed", "by": "", "reason": ""}),
            json!({"type": "aborted", "by": "", "reason": ""}),
            json!({"type": "released", "task": "T1", "by": "", "reason": ""}),
            json!({"type": "approved", "by": "", "digest": "d", "exceptions": [allowed]}),
            json!({"type": "excepted", "by": "", "exception": allowed}),
            json!({"type": "claimed", "task": "T1", "by": "", "base": "b"}),
            json!({"type": "delegated", "task": "T1", "child": "c", "base": "b", "by": "", "model": ""}),
            json!({"type": "submitted", "task": "T1", "by": "", "revision": "r", "model": "", "family": ""}),
            json!({"type": "reviewed", "task": "T1", "by": "", "revision": "r", "decision": "approve",
                "note": "", "model": "", "family": ""}),
            json!({"type": "verified", "task": "T1", "revision": "r", "check": "docs",
                "outcome": "pass", "receipt": "", "model": ""}),
        ] {
            let mut marks = vec![];
            mark(&mut event, &mut marks);
            let action: Action = serde_json::from_value(event.clone()).unwrap();
            let texts = action.texts().unwrap();
            let mut texts: Vec<_> = texts.iter().map(|(_, text)| text.to_string()).collect();
            texts.sort();
            marks.sort();
            assert_eq!(texts, marks, "{event}");
        }
    }

    #[test]
    fn a_receipt_file_is_scanned_as_a_whole() {
        let receipt = json!({"revision": "r", "check": "docs", "outcome": "pass", "receipt": "ci"});
        let event = json!({"type": "verified", "task": "T1", "revision": "r", "check": "docs",
            "outcome": "pass", "receipt": "digest", "evidence": receipt});
        let action: Action = serde_json::from_value(event).unwrap();
        let texts = action.texts().unwrap();
        let (_, text) = texts.iter().find(|(name, _)| *name == "evidence").unwrap();
        let scanned: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(scanned, receipt);
    }

    #[test]
    fn a_history_without_exceptions_is_written_as_before() {
        let approved = Action::Approved {
            by: "lead".into(),
            digest: "d".into(),
            exceptions: vec![],
        };
        let raw = r#"{"type":"approved","by":"lead","digest":"d"}"#;
        assert_eq!(serde_json::to_string(&approved).unwrap(), raw);
        assert!(serde_json::from_str::<Action>(raw).is_ok());
    }

    #[test]
    fn only_well_formed_exceptions_of_the_approver_are_replayed() {
        let except = |by: &str, exception: serde_json::Value| Action::Excepted {
            by: by.into(),
            exception: serde_json::from_value(exception).unwrap(),
        };
        let print = "0123456789abcdef".repeat(2);
        let one = |rule: &str, print: &str| {
            serde_json::json!({"reason": "an example", "findings": [
                {"rule": rule, "place": "a.md:1", "fingerprint": print}
            ]})
        };
        let mut state = claimed();
        for (by, exception) in [
            ("alice", one("jwt", &print)),
            ("lead", one("private-name", &print)),
            ("lead", one("jwt", "short")),
            ("lead", one("jwt", &print.to_uppercase())),
            ("lead", serde_json::json!({"reason": "an example"})),
            ("lead", serde_json::json!({"reason": " ", "private": 1})),
        ] {
            assert!(write(&mut state, except(by, exception)).is_err());
        }
        write(&mut state, except("lead", one("jwt", &print))).unwrap();
        let private = serde_json::json!({"reason": "an example", "private": 2});
        write(&mut state, except("lead", private)).unwrap();
        assert_eq!(state.exceptions.len(), 2);
        assert_eq!(
            state.exceptions.last().unwrap().0,
            state.last.clone().unwrap()
        );
        let paused = Action::Paused {
            by: "lead".into(),
            reason: "wait".into(),
        };
        write(&mut state, paused).unwrap();
        assert!(write(&mut state, except("lead", one("jwt", &print))).is_err());
    }

    fn write(state: &mut State, action: Action) -> Result<String> {
        let raw = state.encode(action)?;
        let name = format!(
            "{:08}-{}.json",
            state.count + 1,
            blake3::hash(raw.as_bytes()).to_hex()
        );
        state.replay(&name, &raw)?;
        Ok(raw)
    }

    fn submitted(context: Option<Vec<Record>>, omitted: Option<usize>) -> Action {
        Action::Submitted {
            task: "T1".into(),
            by: "alice".into(),
            revision: "2".repeat(40),
            model: None,
            usage: None,
            family: None,
            context,
            context_omitted: omitted,
        }
    }

    fn record(fingerprint: &str) -> Record {
        Record {
            provider: "notes".into(),
            version: Some("2.0.0".into()),
            bytes: 17,
            kept: 1,
            dropped: 0,
            error: None,
            fingerprints: vec![fingerprint.into()],
        }
    }

    const PRINT: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn events_without_context_keep_their_bytes() {
        let mut state = claimed();
        let raw = write(&mut state, submitted(None, None)).unwrap();
        assert!(!raw.contains("context"), "{raw}");
        // An event as earlier releases wrote it reads back byte for byte.
        let event: Event = serde_json::from_str(&raw).unwrap();
        assert_eq!(format!("{}\n", serde_json::to_string(&event).unwrap()), raw);
        assert_eq!(state.deliveries, Deliveries::default());
    }

    #[test]
    fn replay_collects_recorded_deliveries_for_analytics() {
        let mut state = claimed();
        let failed = Record {
            provider: "broken".into(),
            version: None,
            bytes: 0,
            kept: 0,
            dropped: 0,
            error: Some(ErrorKind::Timeout),
            fingerprints: vec![],
        };
        let records = vec![record(PRINT), failed];
        let raw = write(&mut state, submitted(Some(records.clone()), Some(2))).unwrap();
        assert!(raw.contains(r#""context":[{"provider":"notes","version":"2.0.0","bytes":17,"kept":1,"dropped":0,"fingerprints":["0123456789abcdef0123456789abcdef"]},{"provider":"broken","bytes":0,"kept":0,"dropped":0,"error":"timeout"}],"context_omitted":2}"#), "{raw}");
        write(
            &mut state,
            Action::Reviewed {
                task: "T1".into(),
                by: "bob".into(),
                revision: "2".repeat(40),
                decision: Decision::Approve,
                note: "fine".into(),
                model: None,
                usage: None,
                family: None,
                context: Some(vec![record(PRINT)]),
                context_omitted: None,
            },
        )
        .unwrap();
        let notes = &state.deliveries.providers["notes"];
        assert_eq!((notes.deliveries, notes.bytes, notes.trimmed), (2, 34, 0));
        let broken = &state.deliveries.providers["broken"];
        assert_eq!(broken.errors, BTreeMap::from([(ErrorKind::Timeout, 1)]));
        assert_eq!(state.deliveries.omitted, 2);
    }

    #[test]
    fn crafted_omitted_counts_saturate_on_replay() {
        let mut state = claimed();
        for revision in ["2", "3"] {
            let action = Action::Submitted {
                task: "T1".into(),
                by: "alice".into(),
                revision: revision.repeat(40),
                model: None,
                usage: None,
                family: None,
                context: Some(vec![record(PRINT)]),
                context_omitted: Some(usize::MAX),
            };
            write(&mut state, action).unwrap();
        }
        assert_eq!(state.deliveries.omitted, u64::MAX);
    }

    #[test]
    fn replay_checks_context_for_its_form_only() {
        // What another release might write still replays.
        for (context, omitted) in [
            (
                Some(vec![Record {
                    kept: 3,
                    ..record(PRINT)
                }]),
                None,
            ),
            (Some(vec![]), Some(0)),
            (None, Some(1)),
        ] {
            let mut state = claimed();
            write(&mut state, submitted(context, omitted)).unwrap();
        }
        for context in [
            record("not a fingerprint"),
            record(&PRINT.to_uppercase()),
            Record {
                kept: 0,
                ..record(PRINT)
            },
            Record {
                provider: "Bad Name".into(),
                ..record(PRINT)
            },
        ] {
            let mut state = claimed();
            assert!(write(&mut state, submitted(Some(vec![context]), None)).is_err());
            assert_eq!(state.count, 3);
        }
        // Unknown fields in a record are rejected when an event is read.
        let mut state = claimed();
        let raw = state
            .encode(submitted(Some(vec![record(PRINT)]), None))
            .unwrap()
            .replace(r#""dropped":0,"#, r#""dropped":0,"note":"x","#);
        let name = format!("00000004-{}.json", blake3::hash(raw.as_bytes()).to_hex());
        assert!(state.replay(&name, &raw).is_err());
    }

    #[test]
    fn rounds_count_submissions_and_releases_and_never_reset() {
        let mut state = claimed();
        assert_eq!(state.round("T1"), 0);
        let release = Action::Released {
            task: "T1".into(),
            by: "alice".into(),
            reason: "handover".into(),
        };
        write(&mut state, release).unwrap();
        // The next owner starts a new round, though the progress is reset.
        assert_eq!(state.round("T1"), 1);
        let claim = Action::Claimed {
            task: "T1".into(),
            by: "bob".into(),
            base: "1".repeat(40),
        };
        write(&mut state, claim).unwrap();
        assert_eq!(state.round("T1"), 1);
        let submit = |revision: &str| Action::Submitted {
            task: "T1".into(),
            by: "bob".into(),
            revision: revision.repeat(40),
            model: None,
            usage: None,
            family: None,
            context: None,
            context_omitted: None,
        };
        // A, B and A again are three rounds.
        for (revision, round) in [("a", 2), ("b", 3), ("a", 4)] {
            write(&mut state, submit(revision)).unwrap();
            assert_eq!(state.round("T1"), round);
        }
        // Reviews do not count. A second review in the same round, which
        // would list the round's reviewer deliveries again, is refused today.
        let review = |by: &str| Action::Reviewed {
            task: "T1".into(),
            by: by.into(),
            revision: "a".repeat(40),
            decision: Decision::Changes,
            note: "again".into(),
            model: None,
            usage: None,
            family: None,
            context: None,
            context_omitted: None,
        };
        write(&mut state, review("carol")).unwrap();
        let error = write(&mut state, review("dave")).unwrap_err();
        assert!(error.contains("not the active submission"), "{error}");
        assert_eq!(state.round("T1"), 4);
        assert_eq!(state.round("T9"), 0);
    }
}
