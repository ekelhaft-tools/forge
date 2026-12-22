//! Advance one committed transition at a time. Requests are projections, not
//! queue entries: replaying a stopped run needs no process or local database.
mod checks;
pub use checks::{Checks, checks};
mod hooks;
mod writes;

use super::{
    Graph, Repo, Result, Snapshot, Task, Worktree, emit, git, json, model, placement, session,
};
use crate::events::{Decision, Outcome, cross_family_approval, resolve_family};
use crate::plugins::{self, Delivery, Emitted, PacketBudget, Purpose, TaskRef};
use crate::secrets::Scanner;
use crate::usage::Usage;
use hooks::{Config, Logged};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub struct Execute {
    /// Root session. Defaults to the current FORGE branch.
    session: Option<String>,
    /// Include delegated sessions in the same execution budget.
    #[arg(long)]
    recursive: bool,
    /// Maximum concurrent leaf claims, including work already in progress.
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=64))]
    parallel: u8,
    /// Identity of the implementer claiming work.
    #[arg(long, required_if_eq("apply", "true"))]
    by: Option<String>,
    /// Commit workflow records, dispatch, run configured checks and integrate.
    #[arg(long)]
    apply: bool,
    /// One JSON response or a batch of task replies. Use - for stdin.
    #[arg(long, requires = "apply")]
    reply: Option<PathBuf>,
    /// Explicit trusted TOML configuration for checks and ticket sync.
    #[arg(long)]
    config: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Reply {
    request_id: String,
    /// Optional: the model that did the work, as the harness names it.
    #[serde(default)]
    model: Option<String>,
    /// Optional: the tokens and cost the harness reported for this work.
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(flatten)]
    answer: Answer,
}

/// The model and usage a harness reported with a reply, both optional.
type Report = (Option<String>, Option<Usage>);

#[derive(Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Handoff {
        by: String,
        pr: Option<String>,
        bypass: Option<String>,
    },
    Implemented {
        /// Model family of the implementer; must agree with the mapping.
        #[serde(default)]
        family: Option<String>,
    },
    Split {
        child: String,
        tasks: Vec<Task>,
    },
    Reviewed {
        decision: Decision,
        by: String,
        note: String,
        #[serde(default)]
        family: Option<String>,
    },
    Verified {
        outcome: Outcome,
        receipt: String,
    },
}

impl Reply {
    fn read(path: &Path) -> Result<Vec<Self>> {
        let raw = session::read_reply(path)?;
        let replies: Vec<Self> = if raw.trim_start().starts_with('[') {
            serde_json::from_str(&raw)
        } else {
            serde_json::from_str(&raw).map(|reply| vec![reply])
        }
        .map_err(|e| format!("reply: {e}"))?;
        if !(1..=64).contains(&replies.len()) {
            return Err("expected 1–64 replies".into());
        }
        // One invalid report rejects the whole batch before the first write.
        for reply in &replies {
            crate::usage::check(reply.model.as_deref(), reply.usage.as_ref())
                .map_err(|e| format!("reply {}: {e}", reply.request_id))?;
        }
        Ok(replies)
    }

    /// The texts that an event gets from this reply, by field. The plan of a
    /// split is scanned as the file it becomes.
    fn texts<'a>(&'a self, owner: Option<&'a str>) -> Vec<(&'static str, &'a str)> {
        let mut texts = vec![("model", self.model.as_deref())];
        match &self.answer {
            Answer::Handoff { by, pr, bypass } => texts.extend([
                ("by", Some(&**by)),
                ("pr", pr.as_deref()),
                ("bypass", bypass.as_deref()),
            ]),
            Answer::Implemented { family } => {
                texts.extend([("by", owner), ("family", family.as_deref())]);
            }
            Answer::Split { .. } => texts.push(("by", owner)),
            Answer::Reviewed {
                by, note, family, ..
            } => texts.extend([
                ("by", Some(&**by)),
                ("note", Some(note)),
                ("family", family.as_deref()),
            ]),
            Answer::Verified { receipt, .. } => texts.push(("receipt", Some(receipt))),
        }
        texts
            .into_iter()
            .filter_map(|(name, text)| Some((name, text?)))
            .collect()
    }

    /// The caller owns concurrency. Validate a whole batch against the same
    /// snapshot, then recheck each binding just before the corresponding write.
    fn ordered(
        replies: Vec<Self>,
        requests: &[Request],
        families: impl Fn(&str) -> Result<BTreeMap<String, String>>,
    ) -> Result<VecDeque<Self>> {
        if replies.len() == 1 {
            return Ok(replies.into());
        }
        let mut ordered = BTreeMap::new();
        for reply in replies {
            let (index, req) = requests
                .iter()
                .enumerate()
                .find(|(_, r)| r.request_id == reply.request_id)
                .ok_or("stale or unknown batch request")?;
            let rule = req.context["review_policy"] == "cross-family";
            match (req.request, &reply.answer) {
                ("implement", Answer::Implemented { family }) => {
                    let owner = req.context["owner"].as_str().ok_or("missing owner")?;
                    let family =
                        resolve_family(&families(&req.session)?, owner, family.as_deref())?;
                    if rule && family.is_none() {
                        return Err("cross-family review requires the implementer's family".into());
                    }
                }
                ("verify", Answer::Verified { receipt, .. }) => model::text(receipt)?,
                (
                    "review",
                    Answer::Reviewed {
                        by,
                        note,
                        decision,
                        family,
                    },
                ) => {
                    model::id(by)?;
                    model::text(note)?;
                    if req.context["owner"] == *by {
                        return Err("requires a different reviewer".into());
                    }
                    let family = resolve_family(&families(&req.session)?, by, family.as_deref())?;
                    if rule && *decision == Decision::Approve {
                        cross_family_approval(req.context["family"].as_str(), family.as_deref())?;
                    }
                }
                _ => {
                    return Err("expected task replies; send splits individually".into());
                }
            }
            if ordered.insert(index, reply).is_some() {
                return Err("duplicate batch reply".into());
            }
        }
        Ok(ordered.into_values().collect())
    }
}

#[derive(Serialize)]
struct Request {
    request_id: String,
    request: &'static str,
    session: String,
    task: Option<String>,
    revision: String,
    #[serde(flatten)]
    context: Value,
    /// Provider notes, set only after `request_id` is computed: a changed
    /// note never invalidates a pending reply.
    #[serde(flatten)]
    delivery: Delivery,
}

impl Request {
    fn new(
        kind: &'static str,
        session: &str,
        task: Option<&Task>,
        revision: &str,
        context: Value,
    ) -> Self {
        let mut packet = Self {
            request_id: String::new(),
            request: kind,
            session: session.into(),
            task: task.map(|t| t.id.clone()),
            revision: revision.into(),
            context,
            // Empty, so it adds nothing to the hashed JSON.
            delivery: Delivery::default(),
        };
        // A sibling's commit must not invalidate an outstanding task request.
        packet.request_id = blake3::hash(json!(&packet).to_string().as_bytes())
            .to_hex()
            .to_string();
        packet
    }

    /// The task a provider sees, for implement and review requests only.
    fn task_ref(&self) -> Option<TaskRef> {
        let role = match self.request {
            "implement" => "implementer",
            "review" => "reviewer",
            _ => return None,
        };
        let owns = self.context["owns"]
            .as_array()
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(|p| p.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Some(TaskRef {
            session: self.session.clone(),
            task: self.task.clone()?,
            role: role.into(),
            owns,
        })
    }
}

/// Complete the implement and review requests about to be emitted with
/// provider notes. Each provider in scope is called once with all of them,
/// at the root's dispatcher revision `head`; each packet is trimmed to the
/// budget at its own session's dispatcher revision. The delivery log learns
/// of each packet before it is printed, so a reply finds its entry. Never
/// fails.
fn deliver(repo: &Repo, graph: &Graph, trees: &[Worktree], head: &str, requests: &mut [Request]) {
    let tasks: Vec<(usize, TaskRef)> = requests
        .iter()
        .enumerate()
        .filter_map(|(index, r)| r.task_ref().map(|task| (index, task)))
        .collect();
    let refs: Vec<TaskRef> = tasks.iter().map(|(_, task)| task.clone()).collect();
    let collected = plugins::collect(repo, head, Purpose::Execute, &refs);
    if collected.is_empty() {
        return;
    }
    let mut limits = BTreeMap::new();
    for (index, task) in &tasks {
        let limit = *limits.entry(task.session.clone()).or_insert_with(|| {
            let rev = graph.nodes.get(&task.session).map_or(head, |n| &n.head);
            PacketBudget::at(repo, rev).0
        });
        requests[*index].delivery = collected.delivery(&task.key(), limit);
    }
    let packets: Vec<Emitted<'_>> = tasks
        .iter()
        .map(|(index, task)| {
            let request = &requests[*index];
            Emitted {
                task,
                round: graph
                    .nodes
                    .get(&task.session)
                    .map_or(0, |n| n.state.round(&task.task)),
                request_id: Some(&request.request_id),
                delivery: &request.delivery,
            }
        })
        .collect();
    plugins::log(
        || placement::Placement::inspect(repo, trees),
        &collected,
        &packets,
    );
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Step {
    Dispatch {
        session: String,
        tasks: Vec<String>,
    },
    Integrate {
        session: String,
        task: String,
        revision: String,
    },
    Archive {
        session: String,
    },
    Check {
        packet: Box<Request>,
    },
}

#[derive(Default)]
struct Pass {
    requests: Vec<Request>,
    blockers: BTreeMap<String, String>,
    next: Option<Step>,
    tickets: BTreeMap<String, Vec<Value>>,
}

fn snapshot<'a>(graph: &'a Graph, trees: &'a [Worktree], id: &str) -> Result<Snapshot<'a>> {
    let node = graph.node(id)?;
    let repo = node
        .checkout
        .as_ref()
        .ok_or_else(|| format!("{id}: dispatcher not checked out"))?;
    let view = Snapshot::open(
        repo,
        node.state.clone(),
        node.head.clone(),
        trees,
        true,
        graph,
    )?;
    view.check_checkout(true)?;
    graph.require_committed(&session::local(repo, id)?, &node.head)?;
    Ok(view)
}

impl Pass {
    fn scan(
        &mut self,
        root: &str,
        graph: &Graph,
        trees: &[Worktree],
        opts: &Execute,
        config: &Config,
    ) -> Result<()> {
        let order = if opts.recursive {
            graph.order(Some(root))?
        } else {
            vec![(root.into(), 0)]
        };
        let mut slots = usize::from(opts.parallel);
        for (id, _) in &order {
            let state = &graph.node(id)?.state;
            for task in &state.plan.tasks {
                let p = state.progress(&task.id)?;
                if p.child.is_none()
                    && p.owner.is_some()
                    && p.integrated.is_none()
                    && state.aborted.is_none()
                    && (state.workflow.is_none() || p.revision.is_none() || p.changes.is_some())
                {
                    slots = slots.saturating_sub(1);
                }
                // A finished child alone does not close its parent's issue.
                if config.tickets.is_some()
                    && state.approved_by.is_some()
                    && state.workflow.is_none()
                    && !crate::workflow::requires_markdown(
                        graph
                            .node(id)?
                            .checkout
                            .as_ref()
                            .ok_or("missing dispatcher")?,
                        &graph.node(id)?.head,
                    )?
                {
                    for issue in &task.issues {
                        self.tickets.entry(issue.clone()).or_default().push(json!({
                            "session":id,"task":task.id,"status":p.status(),"phase":state.phase(),
                            "revision":p.revision,"integrated":p.integrated,"child":p.child
                        }));
                    }
                }
            }
        }
        for (id, _) in order {
            let state = &graph.node(&id)?.state;
            if state.archived {
                continue;
            }
            let view = match snapshot(graph, trees, &id) {
                Ok(view) => view,
                Err(e) => {
                    self.blockers.insert(id.clone(), e);
                    if id == root {
                        break;
                    }
                    continue;
                }
            };
            if !view.blockers.is_empty() {
                self.blockers.insert(id.clone(), view.blockers.join("; "));
                if id == root {
                    break;
                }
                continue;
            }
            match state.phase() {
                "draft" | "awaiting_approval" => {
                    self.blockers.insert(
                        id,
                        format!(
                            "{}: validate, publish and commit explicit approval on {}",
                            state.phase(),
                            view.repo.branch
                        ),
                    );
                }
                "complete" => {
                    let approved = state.workflow.as_ref();
                    let handoff = approved.is_some_and(|w| !w.handed_off);
                    if !handoff && self.next.is_some() {
                        continue;
                    }
                    // Next, the branch leaves this computer or the session ends.
                    let base = approved.map(|w| w.base.as_str());
                    if let Err(e) = session::scan_history(view.repo, state, base) {
                        self.blockers.insert(id, e);
                    } else if handoff {
                        self.requests.push(Request::new("handoff",&id,None,&view.head,json!({
                            "branch":view.repo.branch,"digest":state.digest,
                            "plan":format!("{}/plan.md",session::prefix(&id)),
                            "requirement":"PR or draft against the default branch, or explicitly requested bypass"
                        })));
                    } else {
                        self.next = Some(Step::Archive { session: id });
                    }
                }
                "active" => {
                    let start = self.requests.len();
                    let mut failed = false;
                    for task in &state.plan.tasks {
                        let p = state.progress(&task.id)?;
                        if p.integrated.is_some() || p.owner.is_none() {
                            continue;
                        }
                        if let Err(e) = self.task(&view, task, opts, config) {
                            self.blockers.insert(format!("{id}/{}", task.id), e);
                            failed = true;
                        }
                    }
                    if failed && state.workflow.is_some() {
                        self.requests.truncate(start);
                        self.next = None;
                        break;
                    }
                    if slots > 0 && self.next.is_none() {
                        let (tasks, waiting) = view.select(None, slots, &[]);
                        if !tasks.is_empty() {
                            self.next = Some(Step::Dispatch {
                                session: id.clone(),
                                tasks: tasks.iter().map(|t| t.id.clone()).collect(),
                            });
                        } else {
                            for (task, reason) in waiting {
                                if state.progress(&task)?.owner.is_none() {
                                    self.blockers.insert(format!("{id}/{task}"), reason);
                                }
                            }
                        }
                    }
                }
                phase => {
                    self.blockers.insert(id, phase.into());
                }
            }
        }
        Ok(())
    }

    fn task(
        &mut self,
        view: &Snapshot<'_>,
        task: &Task,
        opts: &Execute,
        config: &Config,
    ) -> Result<()> {
        let state = &view.state;
        let p = state.progress(&task.id)?;
        let integrate = |revision: &str| Step::Integrate {
            session: state.session.clone(),
            task: task.id.clone(),
            revision: revision.into(),
        };
        if let Some(child) = &p.child {
            view.task_health(task)?;
            let node = view.graph.node(child)?;
            if node.state.acceptable_child() {
                self.next.get_or_insert(integrate(&node.head));
            } else if !opts.recursive {
                return Err(format!("delegated to {child}; use --recursive"));
            }
            return Ok(());
        }
        if opts.by.is_some() && opts.by != p.owner {
            return Err(format!(
                "claimed by {}",
                p.owner.as_deref().unwrap_or_default()
            ));
        }
        let tree = view
            .checkout(&task.id)
            .ok_or("missing task checkout; reconcile")?;
        let checkout = placement::registered(view.repo, tree)?;
        let checkout_head = checkout.rev("HEAD")?;
        let direct = state.direct(&task.id);
        let head = if direct {
            session::direct_revision(view.repo, state, &task.id, &checkout_head)?
        } else {
            checkout_head.clone()
        };
        let base = p.base.as_deref().ok_or("missing base")?;
        if (!direct && view.heads.get(&task.id) != Some(&head))
            || tree.revision.as_ref() != Some(&checkout_head)
            || tree.locked
        {
            return Err("task moved or locked; reconcile".into());
        }
        view.repo.ancestor(base, &view.head)?;
        view.graph.check_scope(state, task)?;
        session::task_gates(view.repo, task, &view.head)?;
        let changes = checkout.scoped_changes(Some(task))?;
        let files = if head == base {
            vec![]
        } else {
            session::delta(view.repo, state, &task.id, base, &head)?
        };
        let failed = p.checks.values().any(|c| c.outcome == Outcome::Fail);
        let mut context = json!({
            "digest":state.digest,"worktree":checkout.root,"base":base,"owner":p.owner,
            "objective":task.title,"brief":task.brief,"kind":task.kind,"owns":task.owns,
            "acceptance":task.criteria,"issues":task.issues,"tests":task.tests,
            "verify":task.verify,"checks":p.checks,"changes_requested":p.changes,
            "submitted":p.revision,"files":files,"parent":state.plan.parent
        });
        // Hints for the caller's routing; FORGE itself never acts on them.
        if let Some(effort) = task.effort {
            context["effort"] = json!(effort);
        }
        if state.cross_family() {
            context["review_policy"] = json!("cross-family");
        }
        // Articles that cover the task's paths, with the plan's answer.
        if let Some(articles) = crate::constitution::Constitution::at(view.repo, &view.head)?
            .and_then(|c| crate::constitution::packet(&c, &state.plan, &task.owns))
        {
            context["constitution"] = articles;
        }
        if let Some((_, batch)) = state.plan.batch(&task.id) {
            context["batch"] = json!(batch.id);
            context["strategy"] = json!(batch.strategy);
            context["tests_included"] = json!(task.tests_included);
            context["branch"] = json!(checkout.branch);
            if state.workflow.is_some() {
                let dir = session::prefix(&state.session);
                context["plan"] = json!(format!("{dir}/plan.md"));
                // A combined brief keeps the code map in brainstorm.md.
                let research = format!("{dir}/research.md");
                let brief = if git::Blobs::open(&view.repo.root)?
                    .read(&view.head, &research, git::PLAN_LIMIT)?
                    .is_some()
                {
                    research
                } else {
                    format!("{dir}/brainstorm.md")
                };
                context["research"] = json!(brief);
                context["mode"] = json!(
                    if state.workflow.as_ref().is_some_and(|w| w.single_branch) {
                        "B"
                    } else {
                        "A"
                    }
                );
                if !direct && p.revision.as_ref() == Some(&head) && p.changes.is_none() && !failed {
                    // Finish the whole implementation wave before handing it to reviewers.
                    if state
                        .awaiting_wave(&task.id, p.reviewer.is_some() && p.missing(task).is_empty())
                    {
                        return Ok(());
                    }
                }
            }
        }
        let mut automatic = false;
        let kind = if p.revision.as_ref() != Some(&head) || p.changes.is_some() || failed {
            "implement"
        } else if !changes.is_empty() {
            return Err("dirty submitted checkout; reconcile before review".into());
        } else if let Some(check) = p.missing(task).first() {
            context["check"] = json!(check);
            automatic = config.checks.contains_key(*check);
            if *check == "checks" && !automatic {
                let file = format!("{}/checks.md", session::prefix(&state.session));
                if git::Blobs::open(&checkout.root)?
                    .read(&head, &file, git::PLAN_LIMIT)?
                    .is_some()
                {
                    context["checks_file"] = json!(file);
                }
            }
            "verify"
        } else if p.reviewer.is_none() {
            if let Some(family) = &p.family {
                context["family"] = json!(family);
            }
            "review"
        } else {
            self.next.get_or_insert(integrate(&head));
            return Ok(());
        };
        let packet = Request::new(kind, &state.session, Some(task), &head, context);
        if automatic {
            let packet = Box::new(packet);
            self.next.get_or_insert(Step::Check { packet });
        } else {
            self.requests.push(packet);
        }
        Ok(())
    }
}

fn pending(repo: &Repo, session: &str) -> Result<Pass> {
    let refs = Repo::refs(&repo.root)?;
    let trees = repo.worktrees(&refs)?;
    let graph = Graph::load(repo, &refs, &trees)?;
    let mut pass = Pass::default();
    let preview = Execute {
        session: Some(session.into()),
        recursive: true,
        parallel: 1,
        by: None,
        apply: false,
        reply: None,
        config: None,
    };
    pass.scan(session, &graph, &trees, &preview, &Config::default())?;
    pass.requests.retain(|r| r.session == session);
    Ok(pass)
}

/// Artifact edits during execution use the very same implementer packet
/// as the harness, including ancestor stops and registered checkout identity.
pub(crate) fn require_owned_edit(repo: &Repo, session: &str, file: &str) -> Result<()> {
    let pass = pending(repo, session)?;
    if pass.requests.iter().any(|r| {
        r.request == "implement"
            && r.context["worktree"]
                .as_str()
                .is_some_and(|p| Path::new(p) == repo.root)
            && r.context["owns"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|p| p == file))
    }) {
        Ok(())
    } else {
        Err(format!(
            "no active implementation owns {file} in this checkout: {:?}",
            pass.blockers
        ))
    }
}

pub fn advance(repo: &Repo, opts: Execute, json: bool) -> Result<()> {
    run(repo, opts, json).map_err(|e| session::conceal(repo, e))
}

/// Take steps until one needs an answer.
fn run(repo: &Repo, opts: Execute, json: bool) -> Result<()> {
    let root = opts
        .session
        .as_deref()
        .or_else(|| git::branch_session(&repo.branch).map(|p| p.0))
        .ok_or("specify a session outside a FORGE branch")?;
    model::id(root)?;
    if let Some(by) = &opts.by {
        model::id(by)?;
    }
    let config = Config::load(opts.config.as_deref())?;
    let mut incoming = opts.reply.as_deref().map(Reply::read).transpose()?;
    if let Some(replies) = &incoming {
        // An event is scanned too, but some replies write to Git before it.
        let scanner = Scanner::open(&plugins::roots(repo)?)?;
        for reply in replies {
            scanner
                .fields(&reply.texts(opts.by.as_deref()))
                .map_err(|e| format!("reply {}: {e}", reply.request_id))?;
        }
    }
    let mut replies = VecDeque::new();
    let _run = opts.apply.then(|| session::run_lock(repo)).transpose()?;
    let mut checked: Option<(String, Answer, Logged)> = None;
    let mut steps = vec![];
    loop {
        let lock = opts.apply.then(|| session::lock(repo)).transpose()?;
        let refs = Repo::refs(&repo.root)?;
        let trees = repo.worktrees(&refs)?;
        let graph = Graph::load(repo, &refs, &trees)?;
        let mut pass = Pass::default();
        let phase = if let Some(node) = graph.nodes.get(root) {
            pass.scan(root, &graph, &trees, &opts, &config)?;
            node.state.phase()
        } else if let Some(head) = refs.get(root)
            && git::Blobs::open(&repo.root)?
                .read(
                    head,
                    &format!("{}/plan.md", session::prefix(root)),
                    git::PLAN_LIMIT,
                )?
                .is_some()
        {
            pass.blockers.insert(
                root.into(),
                "no committed Markdown approval; inspect validation, gates and the repository workflow".into(),
            );
            let mut blobs = git::Blobs::open(&repo.root)?;
            let path = session::prefix(root);
            if blobs
                .read(head, &format!("{path}/aborted.md"), git::PLAN_LIMIT)?
                .is_some()
            {
                "aborted"
            } else if let Some(report) =
                blobs.read(head, &format!("{path}/validation.md"), git::PLAN_LIMIT)?
            {
                crate::workflow::committed_phase(repo, root, head, &report)?
            } else {
                // Same rule as `validate`: a non-empty research.md or a
                // combined brief; legacy plans lack both.
                let research = blobs.read(head, &format!("{path}/research.md"), git::PLAN_LIMIT)?;
                let brainstorm =
                    blobs.read(head, &format!("{path}/brainstorm.md"), git::PLAN_LIMIT)?;
                if crate::workflow::planned(&brainstorm.unwrap_or_default(), research.as_deref()) {
                    "planned"
                } else {
                    "legacy"
                }
            }
        } else {
            pass.blockers.insert(
                root.into(),
                "missing committed native plan; inspect forge status before planning or migrating"
                    .into(),
            );
            "no_plan"
        };
        if let Some(batch) = incoming.take() {
            let families = |id: &str| {
                let node = graph.node(id)?;
                let dispatcher = node.checkout.as_ref().ok_or("dispatcher not checked out")?;
                session::families(dispatcher, &node.state, &node.head)
            };
            replies = Reply::ordered(batch, &pass.requests, families)?;
        }
        if let Some(reply) = replies.pop_front() {
            let req = pass
                .requests
                .iter()
                .find(|r| r.request_id == reply.request_id)
                .ok_or_else(|| {
                    format!(
                        "stale or unknown request; refresh execution preview ({:?})",
                        pass.blockers
                    )
                })?;
            let report = (reply.model, reply.usage);
            writes::answer(&graph, &trees, req, reply.answer, report, &opts)?;
            steps.push(json!({"action":req.request,"session":req.session,"task":req.task}));
            continue;
        }
        if let Some((id, answer, log)) = checked.take() {
            let Some(Step::Check { packet }) = &pass.next else {
                return Err("state changed during check; result discarded".into());
            };
            if packet.request_id != id {
                return Err("stale check result discarded".into());
            }
            // Configured checks run without a model and report no usage.
            writes::answer(&graph, &trees, packet, answer, Report::default(), &opts)?;
            let mut step = json!({"action":"verify","session":packet.session,"task":packet.task,"check":packet.context["check"]});
            log.attach(&mut step);
            steps.push(step);
            continue;
        }
        if opts.apply
            && let Some(step) = pass.next.take()
        {
            if let Step::Check { packet } = step {
                // Checks may run for minutes. Allow pause/abort while they run,
                // then re-establish the complete binding under a fresh lock.
                drop(lock);
                let (answer, log) = config.check(repo, &packet)?;
                // Say at once what is in the log. A recorded check does not
                // run again, and a later step can fail or be interrupted.
                let mut row = json!({"check": packet.context["check"]});
                log.attach(&mut row);
                eprint!("{}", Logged::text(&row));
                checked = Some((packet.request_id, answer, log));
                continue;
            }
            if let Err(e) = writes::execute(&graph, &trees, &step, &opts) {
                if let Step::Integrate {
                    session,
                    task,
                    revision,
                } = &step
                    && (e.starts_with("merge conflict")
                        || e == "merge would change reviewed contents")
                {
                    let node = graph.node(session)?;
                    let spec = node.state.plan.task(task)?;
                    let progress = node.state.progress(task)?;
                    let mut context = json!({
                        "dispatcher_revision":node.head, "reason":e, "base":progress.base,
                        "dispatcher":node.checkout.as_ref().map(|r|&r.root),
                        "owns":spec.owns,"child":progress.child
                    });
                    if let Some(effort) = spec.effort {
                        context["effort"] = json!(effort);
                    }
                    pass.requests.push(Request::new(
                        "resolve",
                        session,
                        Some(spec),
                        revision,
                        context,
                    ));
                    pass.blockers.insert(
                        format!("{session}/{task}"),
                        "merge requires reconciliation".into(),
                    );
                } else {
                    return Err(e);
                }
            } else {
                steps.push(json!(step));
                continue;
            }
        }
        drop(lock);
        if !pass.blockers.is_empty() {
            session::conceal_all(repo, pass.blockers.values_mut());
        }
        // Providers run once per command, on the packets it emits, without
        // holding the writer lock.
        if let Some(node) = graph.nodes.get(root) {
            deliver(repo, &graph, &trees, &node.head, &mut pass.requests);
        }
        let status = if !opts.apply {
            "preview"
        } else if phase == "archived" {
            "done"
        } else if !pass.requests.is_empty() {
            "waiting"
        } else {
            "blocked"
        };
        let tickets = if opts.apply {
            config.sync(repo, root, &pass.tickets)?
        } else {
            false
        };
        let mut text = format!("{root} · {phase} · {status} · {} steps", steps.len());
        if let Some(step) = &pass.next {
            text.push_str(&format!("\n{}", line(&json!(step))));
        }
        for request in &pass.requests {
            text.push_str(&format!("\n{}", line(&json!(request))));
        }
        for (key, reason) in &pass.blockers {
            text.push_str(&format!("\n{key}: {reason}"));
        }
        emit(
            json,
            json!({"protocol":1,"session":root,"phase":phase,"status":status,"applied":opts.apply,
            "steps":steps,"next":pass.next,"requests":pass.requests,"blockers":pass.blockers,
            "tickets_synced":tickets}),
            text,
        );
        return Ok(());
    }
}

/// A packet as one line of text output. JSON escapes only the characters
/// below U+0020, but packets carry provider notes: DEL, C1 controls such as
/// U+009B and bidirectional formatting characters get their JSON escape too,
/// so a note cannot steer the terminal and the line still parses.
fn line(packet: &Value) -> String {
    let raw = packet.to_string();
    let mut text = String::with_capacity(raw.len());
    for c in raw.chars() {
        if crate::integration::unsafe_in_text(c) {
            // All of these are in the basic plane, and compact JSON has them
            // inside strings only.
            text.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            text.push(c);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_lines_escape_terminal_and_bidi_characters_and_still_parse() {
        let packet = json!({"plugins": {"notes": [
            "a\u{1b}[31m\n\u{7f}\u{9b}31m\u{202e}\u{2066}\u{200f}ü🦀",
            {"k\u{85}": 1}
        ]}});
        let text = line(&packet);
        assert!(
            !text.chars().any(crate::integration::unsafe_in_text),
            "{text:?}"
        );
        assert!(
            text.contains(r"\u007f\u009b31m\u202e\u2066\u200fü🦀"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), packet);
    }
}
