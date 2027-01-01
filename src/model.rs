use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub version: u8,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<String>,
    /// Plan-level review policy. A repository default can only strengthen it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewPolicy>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria: Vec<String>,
    #[serde(default, rename = "gate", skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<Gate>,
    /// Answers to `.forge/constitution.md`, by article ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constitution: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration: Option<Migration>,
    #[serde(default, rename = "batch", skip_serializing_if = "Vec::is_empty")]
    pub batches: Vec<Batch>,
    #[serde(rename = "task")]
    pub tasks: Vec<Task>,
}

/// A hint for the caller. FORGE carries it and never acts on it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Mechanical,
    Judgement,
}

impl Effort {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "mechanical" => Some(Self::Mechanical),
            "judgement" => Some(Self::Judgement),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mechanical => "mechanical",
            Self::Judgement => "judgement",
        }
    }
}

/// `cross-family`: the approving reviewer reports a different model family
/// than the implementer, or `human`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewPolicy {
    CrossFamily,
}

impl ReviewPolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        (raw == "cross-family").then_some(Self::CrossFamily)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    Sequential,
    Parallel,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub id: String,
    pub strategy: Strategy,
    pub tasks: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Parent {
    pub session: String,
    pub task: String,
    pub digest: String,
    pub base: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub session: String,
    pub revision: String,
    /// Omit to require the entire upstream session.
    #[serde(default)]
    pub task: Option<String>,
}

/// Historical observations, never replayed as approvals, claims or evidence.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Migration {
    pub source: String,
    pub revision: String,
    pub digest: String,
    pub statuses: BTreeMap<String, String>,
    pub batches: BTreeMap<String, String>,
    pub prior_dependencies: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub depends: Vec<String>,
    pub owns: Vec<String>,
    pub verify: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_included: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub criteria: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    #[serde(default, rename = "gate", skip_serializing_if = "Vec::is_empty")]
    pub gates: Vec<Gate>,
}

pub fn issue(key: &str) -> bool {
    if let Some((tracker, reference)) = key.split_once(':') {
        return key.len() <= 256
            && id(tracker).is_ok()
            && reference.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part.bytes().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'#')
                    })
            })
            && reference.bytes().any(|b| b.is_ascii_alphanumeric());
    }
    key.split_once('-').is_some_and(|(project, number)| {
        key.len() <= 96
            && project.starts_with(|c: char| c.is_ascii_uppercase())
            && project
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            && !number.starts_with('0')
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit())
    })
}

/// Two tasks of one parallel batch where a path of the first contains a path
/// of the second.
pub struct Nested<'a> {
    pub outer: (&'a str, &'a str),
    pub inner: (&'a str, &'a str),
}

impl std::fmt::Display for Nested<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ((a, p), (b, q)) = (self.outer, self.inner);
        write!(f, "{a} owns {p} and {b} owns {q}")
    }
}

impl Batch {
    /// Paths of different tasks that contain each other. `validate_batches`
    /// refuses equal paths. It also runs on approved plans, which earlier
    /// releases accepted with nested ones, so only new plans are held to this.
    pub fn nested<'a>(&self, tasks: &'a [Task]) -> Vec<Nested<'a>> {
        if self.strategy != Strategy::Parallel {
            return vec![];
        }
        let owned = || {
            tasks
                .iter()
                .filter(|t| self.tasks.contains(&t.id))
                .flat_map(|t| t.owns.iter().map(|p| (t.id.as_str(), p.as_str())))
        };
        let mut owners = BTreeMap::<&str, Vec<&str>>::new();
        for (task, path) in owned() {
            owners.entry(path).or_default().push(task);
        }
        let mut found = vec![];
        for (task, path) in owned() {
            for (end, _) in path.match_indices('/') {
                let above = &path[..end];
                for other in owners.get(above).into_iter().flatten() {
                    if *other != task {
                        found.push(Nested {
                            outer: (other, above),
                            inner: (task, path),
                        });
                    }
                }
            }
        }
        found
    }
}

impl Task {
    pub fn conflicts(&self, other: &Self) -> Option<&str> {
        self.owns
            .iter()
            .find(|p| other.owns.iter().any(|q| overlap(p, q)))
            .map(String::as_str)
    }
}

pub fn id(s: &str) -> Result<()> {
    if s.len() > 96
        || !s.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(format!("invalid identifier {s:?}"));
    }
    Ok(())
}

pub fn text(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.len() > 512 || s.chars().any(char::is_control) {
        return Err("expected 1–512 bytes of single-line text".into());
    }
    Ok(())
}

pub fn test_note(note: &str) -> Result<()> {
    let label = note
        .trim()
        .trim_matches(['*', '`', '.', '!', ' '])
        .to_ascii_lowercase();
    if note.len() > 16 * 1024
        || note.chars().any(char::is_control)
        || !label.chars().any(char::is_alphanumeric)
        || matches!(
            label.as_str(),
            "none" | "no" | "false" | "todo" | "tbd" | "n/a" | "yes" | "true"
        )
    {
        return Err("expected a concrete tests included note".into());
    }
    Ok(())
}

pub fn safe_file(path: &str) -> Result<()> {
    if path.len() > 4096
        || path.contains(['\\', ':', '*', '?'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| matches!(p, "" | "." | "..") || p.eq_ignore_ascii_case(".git"))
    {
        return Err(format!(
            "expected a literal repository-relative file: {path:?}"
        ));
    }
    Ok(())
}

pub fn unique(values: &[String], field: &str) -> Result<()> {
    let mut seen = BTreeSet::new();
    for v in values {
        if !seen.insert(v) {
            return Err(format!("duplicate {field}: {v}"));
        }
    }
    Ok(())
}

pub fn overlap(a: &str, b: &str) -> bool {
    a == b
        || a.strip_prefix(b).is_some_and(|s| s.starts_with('/'))
        || b.strip_prefix(a).is_some_and(|s| s.starts_with('/'))
}

impl Plan {
    pub fn parse(raw: &str, session: &str) -> Result<Self> {
        let plan: Self = toml::from_str(raw).map_err(|e| format!("plan.toml: {e}"))?;
        if plan.version != 1 {
            return Err("unsupported plan version (expected 1)".into());
        }
        text(&plan.title)?;
        if let Some(reason) = &plan.hold {
            text(reason).map_err(|e| format!("hold: {e}"))?;
        }
        unique(&plan.supersedes, "superseded session")?;
        if let Some(parent) = &plan.parent {
            id(&parent.session)?;
            id(&parent.task)?;
            crate::git::recorded_oid(&parent.base)?;
            blake3::Hash::from_hex(&parent.digest).map_err(|_| "invalid parent plan digest")?;
            if parent.session == session {
                return Err("session cannot delegate to itself".into());
            }
        }
        for group in std::iter::once(&plan.gates).chain(plan.tasks.iter().map(|t| &t.gates)) {
            let mut gates = BTreeSet::new();
            for gate in group {
                id(&gate.session)?;
                crate::git::recorded_oid(&gate.revision)?;
                if let Some(task) = &gate.task {
                    id(task)?;
                }
                if gate.session == session || !gates.insert((&gate.session, &gate.task)) {
                    return Err("self or duplicate session gate".into());
                }
            }
        }
        for previous in &plan.supersedes {
            id(previous)?;
            if previous == session {
                return Err("a session cannot supersede itself".into());
            }
        }
        if let Some(history) = &plan.migration {
            if !plan.supersedes.contains(&history.source) {
                return Err("migration source must be in supersedes".into());
            }
            crate::git::recorded_oid(&history.revision)?;
            blake3::Hash::from_hex(&history.digest).map_err(|_| "invalid migration digest")?;
            for (name, status) in &history.statuses {
                id(name)?;
                text(status)?;
            }
            for (name, batch) in &history.batches {
                if !history.statuses.contains_key(name) {
                    return Err(format!("unknown historical task {name}"));
                }
                text(batch)?;
            }
            for (name, deps) in &history.prior_dependencies {
                plan.task(name)?;
                unique(deps, "historical dependency")?;
                for dep in deps {
                    if history.statuses.get(dep).map(String::as_str) != Some("done") {
                        return Err(format!("{name}: unconfirmed historical dependency {dep}"));
                    }
                }
            }
        }
        validate_graph(&plan.tasks)?;
        if !plan.batches.is_empty() {
            plan.validate_batches()?;
        }
        unique(&plan.criteria, "plan criterion")?;
        let mut uncovered: BTreeSet<_> = plan.criteria.iter().collect();
        let tests: BTreeSet<_> = plan
            .tasks
            .iter()
            .filter(|t| t.kind == "test")
            .map(|t| &t.id)
            .collect();
        for t in &plan.tasks {
            text(&t.title)?;
            if let Some(brief) = &t.brief {
                text(brief)?;
            }
            if let Some(note) = &t.tests_included {
                test_note(note)?;
            }
            unique(&t.tests, "test task")?;
            unique(&t.issues, "issue")?;
            unique(&t.criteria, "task criterion")?;
            for name in &t.tests {
                if t.kind != "implementation" || !tests.contains(name) {
                    return Err(format!("{}: invalid test pairing {name}", t.id));
                }
            }
            for key in &t.issues {
                if !issue(key) {
                    return Err(format!("{}: invalid issue {key}", t.id));
                }
            }
            for item in &t.criteria {
                let (key, reference) = item
                    .rsplit_once('/')
                    .ok_or("expected ticket/C1 criterion")?;
                id(reference)?;
                if !t.issues.iter().any(|k| k == key) || !plan.criteria.contains(item) {
                    return Err(format!("{}: unmapped criterion {item}", t.id));
                }
                uncovered.remove(item);
            }
            if !matches!(
                t.kind.as_str(),
                "implementation" | "test" | "docs" | "refactor" | "chore"
            ) {
                return Err(format!("{}: unknown kind {}", t.id, t.kind));
            }
            if t.verify.is_empty() || t.owns.is_empty() {
                return Err(format!("{}: declare files and required checks", t.id));
            }
            unique(&t.owns, "owned path")?;
            unique(&t.verify, "check")?;
            for path in &t.owns {
                safe_file(path)?;
                if path
                    .split('/')
                    .next()
                    .is_some_and(|p| p.eq_ignore_ascii_case(".forge"))
                {
                    return Err(format!("{}: workflow metadata is reserved", t.id));
                }
            }
            for check in &t.verify {
                id(check)?;
            }
        }
        if let Some(item) = uncovered.first() {
            return Err(format!("uncovered criterion {item}"));
        }
        Ok(plan)
    }

    /// Publication policy, deliberately separate from historical event replay.
    pub fn publication_blockers(&self) -> Vec<String> {
        let mut blockers = self.execution_blockers();
        for batch in &self.batches {
            for clash in batch.nested(&self.tasks) {
                blockers.push(format!("parallel conflict in {}: {clash}", batch.id));
            }
        }
        // Existing TOML drafts opt into full coverage by declaring issues.
        if self.tasks.iter().any(|t| !t.issues.is_empty()) {
            for t in self.tasks.iter().filter(|t| t.issues.is_empty()) {
                blockers.push(format!("{}: missing issue mapping", t.id));
            }
        }
        blockers
    }

    pub fn execution_blockers(&self) -> Vec<String> {
        let paired: BTreeSet<_> = self
            .tasks
            .iter()
            .filter(|t| t.kind == "test")
            .flat_map(|t| &t.depends)
            .collect();
        let mut blockers = vec![];
        if self.batches.is_empty()
            && self
                .migration
                .as_ref()
                .is_some_and(|m| !m.batches.is_empty())
        {
            blockers.push("missing execution batches; restore the source order and strategies before publication".into());
        }
        for t in &self.tasks {
            let sibling = self.batch(&t.id).is_some_and(|(_, batch)| {
                batch.tasks.iter().any(|id| {
                    self.task(id)
                        .is_ok_and(|other| other.kind == "test" && t.conflicts(other).is_none())
                })
            });
            if t.kind == "implementation"
                && t.tests_included.is_none()
                && !sibling
                && (self.batch(&t.id).is_some() || (t.tests.is_empty() && !paired.contains(&t.id)))
            {
                blockers.push(format!("{}: missing paired test task", t.id));
            }
        }
        blockers
    }

    pub fn batch(&self, name: &str) -> Option<(usize, &Batch)> {
        self.batches
            .iter()
            .enumerate()
            .find(|(_, b)| b.tasks.iter().any(|t| t == name))
    }

    pub fn validate_batches(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        let mut assigned = BTreeMap::new();
        for (index, batch) in self.batches.iter().enumerate() {
            id(&batch.id)?;
            if !ids.insert(&batch.id) || batch.tasks.is_empty() {
                return Err(format!("duplicate or empty batch {}", batch.id));
            }
            let mut owners = BTreeMap::new();
            for (position, name) in batch.tasks.iter().enumerate() {
                let task = self.task(name)?;
                if assigned.insert(name, (index, position)).is_some() {
                    return Err(format!("multiple batches for {name}"));
                }
                if batch.strategy == Strategy::Parallel {
                    for path in &task.owns {
                        if let Some(other) = owners.insert(path, name) {
                            return Err(format!(
                                "parallel conflict in {}: {other} and {name} own {path}",
                                batch.id
                            ));
                        }
                    }
                }
            }
        }
        let mut prior = BTreeSet::new();
        for t in &self.tasks {
            let &(index, position) = assigned
                .get(&t.id)
                .ok_or_else(|| format!("{}: no batch", t.id))?;
            for d in &t.depends {
                // Older imported sequential rows can contain an explicit chain.
                let earlier = assigned.get(d).is_some_and(|&(i, p)| {
                    i < index
                        || (self.migration.is_some()
                            && i == index
                            && p < position
                            && self.batches[i].strategy == Strategy::Sequential)
                });
                if !prior.contains(d) || !earlier {
                    return Err(format!(
                        "{}: dependency {d} must be declared earlier and in an earlier batch",
                        t.id
                    ));
                }
            }
            prior.insert(&t.id);
        }
        Ok(())
    }

    pub fn task(&self, name: &str) -> Result<&Task> {
        self.tasks
            .iter()
            .find(|t| t.id == name)
            .ok_or_else(|| format!("unknown task: {name}"))
    }
}

// Kahn's algorithm avoids unbounded recursion on untrusted imported plans.
pub fn validate_graph(tasks: &[Task]) -> Result<usize> {
    longest_chain(tasks, &BTreeMap::new())
}

/// A delegated node contributes the length of its longest leaf path.
pub fn longest_chain(tasks: &[Task], weights: &BTreeMap<String, usize>) -> Result<usize> {
    if tasks.is_empty() || tasks.len() > 10_000 {
        return Err("expected 1–10000 tasks".into());
    }
    let mut pending = BTreeMap::new();
    let mut successors = BTreeMap::<&str, Vec<&str>>::new();
    let mut ready = VecDeque::new();
    for t in tasks {
        id(&t.id)?;
        if pending.insert(t.id.as_str(), t.depends.len()).is_some() {
            return Err(format!("duplicate task {}", t.id));
        }
        unique(&t.depends, "dependency")?;
        if t.depends.is_empty() {
            ready.push_back(t.id.as_str());
        }
    }
    for t in tasks {
        for d in &t.depends {
            if !pending.contains_key(d.as_str()) {
                return Err(format!("{}: missing dependency {d}", t.id));
            }
            successors.entry(d).or_default().push(&t.id);
        }
    }
    let mut prefix = BTreeMap::<&str, usize>::new();
    let mut depth = 0;
    while let Some(node) = ready.pop_front() {
        let level =
            prefix.remove(node).unwrap_or_default() + weights.get(node).copied().unwrap_or(1);
        depth = depth.max(level);
        pending.remove(node);
        for next in successors.get(node).into_iter().flatten() {
            let prior = prefix.entry(next).or_default();
            *prior = (*prior).max(level);
            let count = pending
                .get_mut(next)
                .ok_or("inconsistent dependency graph")?;
            *count -= 1;
            if *count == 0 {
                ready.push_back(next);
            }
        }
    }
    if let Some(node) = pending.keys().next() {
        return Err(format!("{node} is in or depends on a cycle"));
    }
    Ok(depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(strategy: &str, first: &str, second: &str) -> Plan {
        let task = |id: &str, path: &str| {
            format!(
                "[[task]]\nid = \"{id}\"\ntitle = \"{id}\"\nkind = \"docs\"\nowns = [\"{path}\"]\ndepends = []\nverify = [\"docs\"]\n"
            )
        };
        let raw = format!(
            "version = 1\ntitle = \"P\"\n[[batch]]\nid = \"B1\"\ntasks = [\"T1\", \"T2\"]\nstrategy = \"{strategy}\"\n{}{}",
            task("T1", first),
            task("T2", second)
        );
        Plan::parse(&raw, "demo").unwrap()
    }

    #[test]
    fn parallel_tasks_cannot_own_nested_paths() {
        // An approved plan still reads, but a new one is not published.
        for (first, second) in [("foo", "foo/bar"), ("foo/bar", "foo")] {
            let blockers = plan("parallel", first, second).publication_blockers();
            assert_eq!(blockers.len(), 1, "{blockers:?}");
            assert!(blockers[0].starts_with("parallel conflict in B1: "));
            assert!(blockers[0].contains("owns foo and "), "{blockers:?}");
        }
        for clean in [
            plan("sequential", "foo", "foo/bar"),
            plan("parallel", "foo", "foobar"),
            plan("parallel", "foo/a", "foo/b"),
        ] {
            assert_eq!(clean.publication_blockers(), [""; 0]);
        }
    }

    #[test]
    fn recorded_plans_keep_capital_letters_in_revisions() {
        let revision = "ABCDEF0123".repeat(4);
        assert!(
            crate::git::oid(&revision)
                .unwrap_err()
                .contains("lowercase")
        );
        assert!(crate::git::oid(&revision.to_lowercase()).is_ok());
        let raw = format!(
            "version = 1\ntitle = \"P\"\n[parent]\nsession = \"up\"\ntask = \"T1\"\ndigest = \"{}\"\nbase = \"{revision}\"\n[[task]]\nid = \"T1\"\ntitle = \"T\"\nkind = \"docs\"\nowns = [\"a\"]\ndepends = []\nverify = [\"docs\"]\n",
            "a".repeat(64)
        );
        assert_eq!(
            Plan::parse(&raw, "demo").unwrap().parent.unwrap().base,
            revision
        );
    }
}
