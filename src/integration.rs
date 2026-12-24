//! Which session branches have not reached their integration target, and
//! whether they would merge into it and with each other.
//!
//! Read-only and offline: refs are read as they are, without a fetch, and
//! every probe merge runs in a disposable object store, so the repository
//! gains no refs and no objects.
use crate::context::Summary;
use crate::git::{Merge, Repo, Scratch, Target};
use crate::{Result, session};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Task statuses that need no further work.
pub(crate) const CLOSED_TASKS: [&str; 4] = ["done", "aborted", "dropped", "skipped"];

/// Tasks that still need work, by status count.
pub(crate) fn open_tasks(s: &Summary) -> usize {
    s.counts
        .iter()
        .filter(|(status, _)| !CLOSED_TASKS.contains(&status.as_str()))
        .map(|(_, n)| n)
        .sum()
}

/// Whether a session was given up: its branch is not expected to land.
pub(crate) fn aborted(s: &Summary) -> bool {
    s.phase == "aborted" || s.workflow_phase.as_deref() == Some("aborted")
}

/// Whether a session's work is done: a phase that says so, or every task
/// closed with at least one done.
pub(crate) fn finished(s: &Summary) -> bool {
    if aborted(s) {
        return false;
    }
    matches!(s.phase.as_str(), "complete" | "archived")
        || matches!(
            s.workflow_phase.as_deref(),
            Some("complete" | "merged" | "archived")
        )
        || (s.counts.get("done").is_some_and(|n| *n > 0) && open_tasks(s) == 0)
}

/// A Git path for text output: control and bidirectional formatting
/// characters, which Git allows in file names, are escaped so a branch cannot
/// write terminal sequences. JSON output keeps paths as they are.
pub(crate) fn printable(path: &str) -> String {
    path.chars()
        .map(|c| {
            if unsafe_in_text(c) {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// Whether a character can steer a terminal or reorder the text around it:
/// controls, and the bidirectional marks, embeddings and isolates.
pub(crate) fn unsafe_in_text(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Where a session branch stands against the integration target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum State {
    /// Reachable from the target, or merging it would change nothing but the
    /// session's own records (a squash merge or a later status commit).
    Integrated,
    /// Not in the target; it merges without conflict.
    Clean,
    /// Not in the target; merging it conflicts on these paths.
    Conflict { files: Vec<String> },
    /// Shares no commit with the target, so Git refuses to merge it: a
    /// branch from before the target's history was rewritten, or one that
    /// was started without it.
    Unrelated,
    /// The probe failed; `error` is Git's message.
    Error { error: String },
}

/// A branch outside the target, with the session tips it contains.
struct Outside {
    session: String,
    tips: BTreeSet<String>,
}

/// A clean branch merged onto the target, kept for pair probes.
struct Landed {
    commit: String,
    /// Paths the branch changes on the target, with their parent directories.
    paths: BTreeSet<String>,
    dirs: BTreeSet<String>,
}

/// A probe result: the state, and the landed merge of a clean branch.
type Examined = (State, Option<Landed>);

/// Apply `job` to every item on up to eight threads; results keep the input
/// order.
fn parallel<T: Sync, R: Send>(items: &[T], job: impl Fn(&T) -> Result<R> + Sync) -> Vec<Result<R>> {
    if items.is_empty() {
        return vec![];
    }
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let size = items.len().div_ceil(workers);
    let job = &job;
    std::thread::scope(|scope| {
        let jobs: Vec<_> = items
            .chunks(size)
            .map(|chunk| {
                let run = scope.spawn(move || chunk.iter().map(job).collect::<Vec<_>>());
                (chunk.len(), run)
            })
            .collect();
        jobs.into_iter()
            .flat_map(|(len, run)| {
                run.join().unwrap_or_else(|_| {
                    (0..len)
                        .map(|_| Err("integration probe failed".into()))
                        .collect()
                })
            })
            .collect()
    })
}

pub(crate) struct Probe {
    scratch: Scratch,
    /// The target as named, such as `origin/main`.
    pub(crate) name: String,
    pub(crate) revision: String,
    /// The local branch of the same name, when it differs from the target.
    local: Option<String>,
    landed: BTreeMap<String, Landed>,
    /// Probed branches outside the target, by revision.
    outside: BTreeMap<String, Outside>,
}

impl Probe {
    /// `None` when no target is given and none can be found.
    pub(crate) fn open(repo: &Repo, into: Option<&str>) -> Result<Option<Self>> {
        let Some(Target {
            name,
            revision,
            local,
        }) = repo.integration_target(into)?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            scratch: repo.scratch()?,
            name,
            revision,
            local,
            landed: BTreeMap::new(),
            outside: BTreeMap::new(),
        }))
    }

    fn contains(&self, target: &str, rev: &str) -> bool {
        self.scratch
            .run(&["merge-base", "--is-ancestor", rev, target])
            .is_ok()
    }

    /// Probe session branches as `(id, revision)`, several at a time; the
    /// results keep the input order, and a failed probe is a
    /// [`State::Error`] of its own branch. Clean branches are remembered for
    /// [`Probe::pair`], and every branch outside the target for
    /// [`Probe::bases`].
    pub(crate) fn states(&mut self, branches: &[(&str, &str)]) -> Vec<State> {
        let found = parallel(branches, |(id, rev)| self.examine(id, rev));
        let states: Vec<State> = found
            .into_iter()
            .zip(branches)
            .map(|(result, (id, rev))| {
                let (state, landed) = match result {
                    Ok(found) => found,
                    Err(error) => return State::Error { error },
                };
                if let Some(landed) = landed {
                    self.landed.insert((*rev).to_owned(), landed);
                }
                if state != State::Integrated {
                    self.outside
                        .entry((*rev).to_owned())
                        .or_insert_with(|| Outside {
                            session: (*id).to_owned(),
                            tips: BTreeSet::new(),
                        });
                }
                state
            })
            .collect();
        // Bases only annotate the states; without them `on` stays empty.
        if self.relate().is_err() {
            for outside in self.outside.values_mut() {
                outside.tips.clear();
            }
        }
        states
    }

    /// Record which branches outside the target contain which others, from
    /// one walk of the commits the target lacks.
    fn relate(&mut self) -> Result<()> {
        if self.outside.len() < 2 {
            return Ok(());
        }
        let exclude: Vec<String> = std::iter::once(&self.revision)
            .chain(&self.local)
            .map(|rev| format!("^{rev}"))
            .collect();
        let mut args = vec!["rev-list", "--parents"];
        args.extend(self.outside.keys().map(String::as_str));
        args.extend(exclude.iter().map(String::as_str));
        let walk = self.scratch.run(&args)?;
        let parents: BTreeMap<&str, Vec<&str>> = walk
            .lines()
            .filter_map(|line| {
                let mut ids = line.split(' ');
                Some((ids.next()?, ids.collect()))
            })
            .collect();
        let tips: Vec<(String, BTreeSet<String>)> = self
            .outside
            .keys()
            .map(|start| {
                let mut seen = BTreeSet::from([start.as_str()]);
                let mut queue = vec![start.as_str()];
                let mut found = BTreeSet::new();
                while let Some(commit) = queue.pop() {
                    for parent in parents.get(commit).into_iter().flatten() {
                        if parents.contains_key(parent) && seen.insert(parent) {
                            if self.outside.contains_key(*parent) {
                                found.insert((*parent).to_owned());
                            }
                            queue.push(parent);
                        }
                    }
                }
                (start.clone(), found)
            })
            .collect();
        for (rev, found) in tips {
            if let Some(outside) = self.outside.get_mut(&rev) {
                outside.tips = found;
            }
        }
        Ok(())
    }

    fn examine(&self, id: &str, rev: &str) -> Result<Examined> {
        if self.contains(&self.revision, rev)
            || self
                .local
                .as_deref()
                .is_some_and(|local| self.contains(local, rev))
        {
            return Ok((State::Integrated, None));
        }
        // Git would refuse the merge; say why instead of failing.
        if self.scratch.merge_base(&self.revision, rev)?.is_none() {
            return Ok((State::Unrelated, None));
        }
        let tree = match self.scratch.merge(&self.revision, rev)? {
            Merge::Conflict(files) => return Ok((State::Conflict { files }, None)),
            Merge::Clean(tree) => tree,
        };
        let changed = self.scratch.run(&[
            "diff-tree",
            "-r",
            "--name-only",
            "--no-renames",
            "-z",
            &self.revision,
            &tree,
        ])?;
        let records = format!("{}/", session::prefix(id));
        let paths: BTreeSet<String> = changed
            .split_terminator('\0')
            .filter(|path| !path.starts_with(&records))
            .map(String::from)
            .collect();
        if paths.is_empty() {
            return Ok((State::Integrated, None));
        }
        let dirs = paths
            .iter()
            .flat_map(|path| {
                path.match_indices('/')
                    .map(|(at, _)| path[..at].to_owned())
                    .collect::<Vec<_>>()
            })
            .collect();
        let commit = self.scratch.commit(&tree, [&self.revision, rev])?;
        Ok((
            State::Clean,
            Some(Landed {
                commit,
                paths,
                dirs,
            }),
        ))
    }

    /// The sessions whose branches `rev` builds on: probed branches outside
    /// the target that `rev` contains, nearest first in name order. A base
    /// that another base contains is left out.
    pub(crate) fn bases(&self, rev: &str) -> Vec<String> {
        let Some(me) = self.outside.get(rev) else {
            return vec![];
        };
        let under: Vec<&Outside> = me
            .tips
            .iter()
            .filter_map(|tip| self.outside.get(tip))
            .collect();
        let mut bases: Vec<String> = me
            .tips
            .iter()
            .filter(|tip| self.outside.contains_key(*tip))
            .filter(|tip| !under.iter().any(|other| other.tips.contains(*tip)))
            .map(|tip| self.outside[tip].session.clone())
            .collect();
        bases.sort();
        bases.dedup();
        bases
    }

    /// Whether `second` still merges once `first` has landed on the target.
    /// Both must have probed clean; branches that touch no common path, or a
    /// path where the other has a directory, cannot conflict and are skipped.
    pub(crate) fn pair(&self, first: &str, second: &str) -> Result<Option<Vec<String>>> {
        let (Some(a), Some(b)) = (self.landed.get(first), self.landed.get(second)) else {
            return Ok(None);
        };
        let touches = |x: &Landed, y: &Landed| {
            x.paths
                .iter()
                .any(|p| y.paths.contains(p) || y.dirs.contains(p))
        };
        if !touches(a, b) && !touches(b, a) {
            return Ok(None);
        }
        match self.scratch.merge(&a.commit, second)? {
            Merge::Clean(_) => Ok(None),
            Merge::Conflict(files) => Ok(Some(files)),
        }
    }
}

/// One session branch outside the target.
#[derive(Debug, Serialize)]
pub(crate) struct Branch {
    pub(crate) session: String,
    pub(crate) revision: String,
    pub(crate) phase: String,
    pub(crate) finished: bool,
    /// Sessions outside the target whose branches this one contains.
    pub(crate) on: Vec<String>,
    #[serde(flatten)]
    pub(crate) state: State,
}

impl Branch {
    /// Whether the branch is compared with the others: it could land now.
    fn paired(&self) -> bool {
        self.finished && self.state == State::Clean
    }
}

/// Two finished branches that each merge cleanly but not one after the other,
/// or whose pair probe failed.
#[derive(Debug, Serialize)]
pub(crate) struct Collision {
    pub(crate) first: String,
    pub(crate) second: String,
    pub(crate) files: Vec<String>,
    /// Git's message when the pair probe failed; `files` is then empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) into: String,
    pub(crate) revision: String,
    pub(crate) integrated: usize,
    pub(crate) branches: Vec<Branch>,
    pub(crate) pairs: Vec<Collision>,
    /// Sessions whose branches were not compared with the others, so `pairs`
    /// says nothing about them: unfinished ones, and ones that do not merge.
    pub(crate) unpaired: Vec<String>,
}

/// Probe every session branch that was not given up. Pairs are probed only
/// among finished branches that merge cleanly, so never with an unrelated
/// one; `selected` narrows the result to one session. A failed probe is
/// reported with its branch or pair and never fails the report.
pub(crate) fn report(probe: &mut Probe, sessions: &[&Summary], selected: Option<&str>) -> Report {
    let mut integrated = 0;
    let mut branches = vec![];
    let live: Vec<&&Summary> = sessions.iter().filter(|s| !aborted(s)).collect();
    let keys: Vec<(&str, &str)> = live
        .iter()
        .map(|s| (s.session.as_str(), s.revision.as_str()))
        .collect();
    for (s, state) in live.into_iter().zip(probe.states(&keys)) {
        if state == State::Integrated {
            integrated += 1;
            continue;
        }
        branches.push(Branch {
            session: s.session.clone(),
            revision: s.revision.clone(),
            phase: s.workflow_phase.clone().unwrap_or_else(|| s.phase.clone()),
            finished: finished(s),
            on: probe.bases(&s.revision),
            state,
        });
    }
    let ready: Vec<&Branch> = branches.iter().filter(|b| b.paired()).collect();
    let candidates: Vec<(&Branch, &Branch)> = ready
        .iter()
        .enumerate()
        .flat_map(|(i, first)| ready[i + 1..].iter().map(move |second| (*first, *second)))
        .filter(|(a, b)| selected.is_none_or(|id| a.session == id || b.session == id))
        .collect();
    let probe = &*probe;
    let mut pairs = vec![];
    for ((first, second), found) in candidates.iter().zip(parallel(&candidates, |(a, b)| {
        probe.pair(&a.revision, &b.revision)
    })) {
        let (files, error) = match found {
            Ok(None) => continue,
            Ok(Some(files)) => (files, None),
            Err(error) => (vec![], Some(error)),
        };
        pairs.push(Collision {
            first: first.session.clone(),
            second: second.session.clone(),
            files,
            error,
        });
    }
    let mut unpaired: Vec<String> = branches
        .iter()
        .filter(|b| branches.len() > 1 && !b.paired())
        .map(|b| b.session.clone())
        .collect();
    if let Some(id) = selected {
        branches.retain(|b| b.session == id);
        // The others matter only to a session that is compared itself.
        if !branches.iter().any(Branch::paired) {
            unpaired.retain(|session| session == id);
        }
    }
    Report {
        into: probe.name.clone(),
        revision: probe.revision.clone(),
        integrated,
        branches,
        pairs,
        unpaired,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(phase: &str, workflow: Option<&str>, counts: &[(&str, usize)]) -> Summary {
        Summary {
            session: "demo".into(),
            revision: "0".repeat(40),
            source: "plan.md",
            phase: phase.into(),
            workflow_phase: workflow.map(str::to_owned),
            updated: None,
            title: String::new(),
            hold: None,
            total: counts.iter().map(|(_, n)| n).sum(),
            counts: counts.iter().map(|(k, n)| ((*k).into(), *n)).collect(),
            notes: vec![],
        }
    }

    #[test]
    fn printable_escapes_terminal_sequences() {
        assert_eq!(printable("src/a b.rs"), "src/a b.rs");
        assert_eq!(printable("ümlaut/ß.md"), "ümlaut/ß.md");
        assert_eq!(printable("x\u{1b}]0;t\u{7}"), "x\\u{1b}]0;t\\u{7}");
        assert_eq!(printable("a\nb\tc"), "a\\nb\\tc");
        assert_eq!(printable("a\u{202e}b"), "a\\u{202e}b");
    }

    #[test]
    fn finished_needs_done_work_and_nothing_open() {
        assert!(finished(&summary(
            "legacy",
            Some("executing"),
            &[("done", 12)]
        )));
        assert!(finished(&summary(
            "legacy",
            Some("executing"),
            &[("done", 2), ("skipped", 1)]
        )));
        assert!(!finished(&summary(
            "legacy",
            Some("executing"),
            &[("done", 13), ("pending", 5)]
        )));
        assert!(!finished(&summary(
            "legacy",
            Some("executing"),
            &[("skipped", 1)]
        )));
        assert!(finished(&summary(
            "legacy",
            Some("merged"),
            &[("pending", 2)]
        )));
        assert!(finished(&summary("archived", Some("archived"), &[])));
        assert!(finished(&summary("complete", Some("complete"), &[])));
        assert!(!finished(&summary(
            "legacy",
            Some("aborted"),
            &[("done", 3)]
        )));
        assert!(!finished(&summary("aborted", None, &[("done", 3)])));
        assert!(!finished(&summary("no_plan", Some("researching"), &[])));
        assert_eq!(
            open_tasks(&summary(
                "legacy",
                None,
                &[("done", 1), ("pending", 2), ("in_progress", 1)]
            )),
            3
        );
    }
}
