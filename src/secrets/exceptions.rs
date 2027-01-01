//! Exceptions from the scan: a person allows one finding, with a reason.
//!
//! An exception holds a keyed fingerprint of rule, path and text. It stays
//! valid when the file moves on to another commit or line, and covers no
//! other text. The event log records it; what is allowed before the approval
//! waits in `~/.forge/secrets/exceptions.json`. That file also keeps the
//! details of private names, of which the log shows only reason and count, and
//! the event that counts each. A name without its event is not in force: only
//! the approver's own command writes both.
use super::{Kind, Mark, PRIVATE_NAME, Report};
use crate::{Result, events::State, install, model, plugins};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::PathBuf,
};

const FILE: &str = ".forge/secrets/exceptions.json";
const LOCK: &str = "exceptions.lock";
const FILE_LIMIT: usize = 4 * 1024 * 1024;
const KEY_CONTEXT: &str = "forge secret exception v1";

/// One decision in the event log, for one or more findings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Allowed>,
    /// Private names allowed for this reason: only their number.
    #[serde(default, skip_serializing_if = "none")]
    pub private: usize,
}

fn none(count: &usize) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowed {
    pub rule: String,
    pub place: String,
    pub fingerprint: String,
}

impl Exception {
    /// Check an exception from an event for its form. Replay never scans.
    pub fn check(&self) -> Result<()> {
        model::text(&self.reason)?;
        let valid = |a: &Allowed| {
            model::id(&a.rule).is_ok()
                && a.rule != PRIVATE_NAME
                && !a.place.is_empty()
                && a.fingerprint.len() == 32
                && a.fingerprint
                    .bytes()
                    .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        };
        if (self.findings.is_empty() && self.private == 0) || !self.findings.iter().all(valid) {
            return Err("malformed exception".into());
        }
        Ok(())
    }
}

/// An exception on this computer, with all its details.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    /// A keyed hash of the root commits.
    repository: String,
    session: String,
    by: String,
    reason: String,
    rule: String,
    place: String,
    fingerprint: String,
    /// The digest of the event that counts this private name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<String>,
}

impl Entry {
    fn of(&self, key: &Key, session: &str) -> bool {
        self.repository == key.repository && self.session == session
    }

    fn same(&self, other: &Self) -> bool {
        self.repository == other.repository
            && self.session == other.session
            && self.fingerprint == other.fingerprint
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    exceptions: Vec<Entry>,
}

/// Fingerprints for one repository, so records of two cannot be linked.
struct Key {
    key: [u8; 32],
    repository: String,
}

impl Key {
    /// `None` without a local secret, unless `create` makes one. Without
    /// commits there is none either: every new repository would share it, and
    /// with it the exceptions.
    fn load(roots: &[String], create: bool) -> Result<Option<Self>> {
        if roots.is_empty() {
            return if create {
                Err("this repository has no commits, so no root commits tell its exceptions from those of another; commit first".into())
            } else {
                Ok(None)
            };
        }
        let Some(key) = plugins::derived_key(KEY_CONTEXT, create)? else {
            return Ok(None);
        };
        let key = *blake3::keyed_hash(&key, roots.join("\n").as_bytes()).as_bytes();
        let repository = hash(&key, &["repository"]);
        Ok(Some(Self { key, repository }))
    }

    fn fingerprint(&self, rule: &str, mark: &Mark) -> String {
        let kind = match mark.kind {
            Kind::File => "file",
            Kind::Path => "path",
            Kind::Message => "message",
            Kind::Session => "session",
            Kind::Task => "task",
        };
        hash(&self.key, &[rule, kind, &mark.path, &mark.text])
    }
}

/// 32 hex characters of a keyed hash. Lengths keep the parts apart.
fn hash(key: &[u8; 32], parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new_keyed(key);
    for part in parts {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().to_hex()[..32].to_owned()
}

fn path() -> Result<PathBuf> {
    Ok(install::home()?.join(FILE))
}

/// Unlike the provider status, a damaged file is an error: starting afresh
/// would drop decisions.
fn load() -> Result<Store> {
    let path = path()?;
    let Some(raw) = plugins::read(&path, FILE_LIMIT)? else {
        // The file or its directory can be a link into a missing volume.
        for link in [&path, path.parent().unwrap_or(&path)] {
            if link.is_symlink() && !link.exists() {
                return Err(format!(
                    "{}: a symbolic link to a missing place, so the exceptions cannot be read; restore it or remove the link",
                    link.display()
                ));
            }
        }
        return Ok(Store::default());
    };
    serde_json::from_str(&raw).map_err(|e| {
        format!(
            "{}: malformed exceptions at line {}; restore or remove the file",
            path.display(),
            e.line()
        )
    })
}

/// The local file, locked until this is dropped.
struct Local {
    store: Store,
    path: PathBuf,
    _lock: fs::File,
}

impl Local {
    fn open() -> Result<Self> {
        let path = path()?;
        let dir = path.parent().ok_or("missing exceptions directory")?;
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let lock = plugins::lock(&dir.join(LOCK))?;
        Ok(Self {
            store: load()?,
            path,
            _lock: lock,
        })
    }

    /// Replace the file atomically, readable only by its owner.
    fn save(&self) -> Result<()> {
        let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", self.path.display());
        let raw = serde_json::to_string_pretty(&self.store).map_err(|e| fail(&e))?;
        // Keep a symbolic link and replace the file behind it.
        let path = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let dir = path.parent().ok_or("missing exceptions directory")?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| fail(&e))?;
        writeln!(tmp, "{raw}")
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|e| fail(&e))?;
        tmp.persist(&path).map_err(|e| fail(&e.error))?;
        Ok(())
    }

    /// Note that `event`, which is written, counts these private names. From
    /// now on they are in force. An entry of an event that was discarded can
    /// name the same digest: the log shows no difference between two names
    /// that are allowed for one reason.
    fn bind(
        &mut self,
        names: &BTreeSet<String>,
        key: &Key,
        session: &str,
        event: &str,
    ) -> Result<()> {
        for entry in &mut self.store.exceptions {
            if !entry.of(key, session) {
                continue;
            }
            if names.contains(&entry.fingerprint) {
                entry.event = Some(event.to_owned());
            } else if entry.event.as_deref() == Some(event) {
                entry.event = None;
            }
        }
        self.save().map_err(|e| {
            format!("the event is written, but its private names are not in force, so allow them again: {e}")
        })
    }
}

/// The exceptions of one session that are in force, by rule and fingerprint,
/// with their reason.
pub struct Exceptions {
    key: Option<Key>,
    allowed: BTreeMap<(String, String), String>,
    /// Events that more entries on this computer name than they count.
    excess: BTreeSet<String>,
}

impl Exceptions {
    /// Before the approval those on this computer count. After it only the
    /// log does. A private name also needs its details from this computer.
    pub fn load(roots: &[String], session: &str, state: Option<&State>) -> Result<Self> {
        let key = Key::load(roots, false)?;
        let (mut allowed, mut excess) = (BTreeMap::new(), BTreeSet::new());
        let mut local = vec![];
        if let Some(key) = &key {
            local = load()?.exceptions;
            local.retain(|e| e.of(key, session));
        }
        let mut add = |entries: Vec<Entry>| {
            allowed.extend(
                entries
                    .into_iter()
                    .map(|e| ((e.rule, e.fingerprint), e.reason)),
            );
        };
        let Some(state) = state.filter(|s| s.approved_by.is_some()) else {
            add(local);
            return Ok(Self {
                key,
                allowed,
                excess,
            });
        };
        for (event, exception) in &state.exceptions {
            let mut counted = local.clone();
            counted.retain(|e| {
                e.rule == PRIVATE_NAME
                    && e.event.as_deref() == Some(event)
                    && e.reason == exception.reason
            });
            if counted.len() <= exception.private {
                add(counted);
            } else {
                // Not all were written by `allow`, and nothing tells which.
                excess.insert(event.clone());
            }
        }
        for (_, exception) in &state.exceptions {
            for found in &exception.findings {
                let id = (found.rule.clone(), found.fingerprint.clone());
                allowed.insert(id, exception.reason.clone());
            }
        }
        Ok(Self {
            key,
            allowed,
            excess,
        })
    }

    /// The reason when every match behind a finding is allowed.
    pub fn reason(&self, rule: &str, marks: &[Mark]) -> Option<&str> {
        let key = self.key.as_ref()?;
        let mut reasons = marks.iter().map(|mark| {
            let id = (rule.to_owned(), key.fingerprint(rule, mark));
            self.allowed.get(&id)
        });
        let first = reasons.next()??;
        reasons.all(|r| r.is_some()).then_some(first)
    }
}

/// A finding a person allows.
pub struct Request<'a> {
    pub session: &'a str,
    pub rule: &'a str,
    pub place: &'a str,
    pub by: &'a str,
    pub reason: &'a str,
}

/// Turn the finding at the requested place into an exception. `record`
/// writes it to the event log and returns the event's digest. There is none
/// while the session has no approval; then the exception waits on this
/// computer. Returns how many matches are newly allowed.
pub fn allow(
    roots: &[String],
    report: &Report,
    request: &Request<'_>,
    known: &Exceptions,
    record: Option<impl FnOnce(Exception) -> Result<String>>,
) -> Result<usize> {
    let marks = report.marks(request.place, request.rule).ok_or(
        "no such finding; copy the place and the rule from the message or from `forge secrets check`",
    )?;
    let key = Key::load(roots, true)?.ok_or("no key for exceptions")?;
    let mut local = Local::open()?;
    let mut new: Vec<Entry> = marks
        .iter()
        .map(|mark| Entry {
            repository: key.repository.clone(),
            session: request.session.to_owned(),
            by: request.by.to_owned(),
            reason: request.reason.to_owned(),
            rule: request.rule.to_owned(),
            place: request.place.to_owned(),
            fingerprint: key.fingerprint(request.rule, mark),
            event: None,
        })
        .collect();
    if record.is_some() {
        new.retain(|e| {
            let id = (e.rule.clone(), e.fingerprint.clone());
            !known.allowed.contains_key(&id)
        });
    } else {
        // Whoever will approve can take over what another person allowed.
        let held = &local.store.exceptions;
        new.retain(|e| {
            !held
                .iter()
                .any(|old| e.same(old) && e.by == old.by && e.reason == old.reason)
        });
    }
    if new.is_empty() {
        return Ok(0);
    }
    let count = new.len();
    let allowed = exception(request.reason, &new);
    let names: BTreeSet<_> = new.iter().map(|e| e.fingerprint.clone()).collect();
    if record.is_none() || allowed.private > 0 {
        let held = &mut local.store.exceptions;
        held.retain(|old| !new.iter().any(|e| e.same(old)));
        for old in held.iter_mut() {
            old.event.take_if(|event| known.excess.contains(event));
        }
        held.extend(new);
        // Before the event, so that no event counts what could not be saved.
        local.save()?;
    }
    if let Some(record) = record {
        let private = allowed.private > 0;
        let event = record(allowed)?;
        if private {
            local.bind(&names, &key, request.session, &event)?;
        }
    }
    Ok(count)
}

/// What the log says about these entries, which share a reason.
fn exception(reason: &str, entries: &[Entry]) -> Exception {
    let (private, findings): (Vec<&Entry>, Vec<&Entry>) =
        entries.iter().partition(|e| e.rule == PRIVATE_NAME);
    Exception {
        reason: reason.to_owned(),
        findings: findings
            .into_iter()
            .map(|e| Allowed {
                rule: e.rule.clone(),
                place: e.place.clone(),
                fingerprint: e.fingerprint.clone(),
            })
            .collect(),
        private: private.len(),
    }
}

/// How many findings of this repository are allowed on this computer.
pub fn count(roots: &[String]) -> Result<usize> {
    let Some(key) = Key::load(roots, false)? else {
        return Ok(0);
    };
    let all = load()?.exceptions;
    let here = all.iter().filter(|e| e.repository == key.repository);
    Ok(here.count())
}

/// The exceptions of a session on this computer, by reason.
pub fn waiting(roots: &[String], session: &str) -> Result<Vec<Exception>> {
    let Some(key) = Key::load(roots, false)? else {
        return Ok(vec![]);
    };
    let entries = load()?.exceptions;
    Ok(by_reason(entries.iter().filter(|e| e.of(&key, session))))
}

fn by_reason<'e>(entries: impl Iterator<Item = &'e Entry>) -> Vec<Exception> {
    let mut reasons: Vec<(&str, Vec<Entry>)> = vec![];
    for entry in entries {
        match reasons.iter_mut().find(|(r, _)| *r == entry.reason) {
            Some((_, entries)) => entries.push(entry.clone()),
            None => reasons.push((&entry.reason, vec![entry.clone()])),
        }
    }
    reasons
        .iter()
        .map(|(reason, entries)| exception(reason, entries))
        .collect()
}

/// What an approval takes over from this computer. It keeps the local file
/// locked until the approval is written.
pub struct Grant {
    pub exceptions: Vec<Exception>,
    session: String,
    names: BTreeSet<String>,
    key: Key,
    local: Local,
}

impl Grant {
    /// The exceptions that `by` allowed. One of another person stops the
    /// approval while `scan` still finds what it allows.
    pub fn new(
        roots: &[String],
        session: &str,
        by: &str,
        scan: impl FnOnce() -> Result<Report>,
    ) -> Result<Self> {
        let key = Key::load(roots, false)?.ok_or("no key for exceptions")?;
        let local = Local::open()?;
        let here = local.store.exceptions.iter();
        let (own, others): (Vec<_>, Vec<_>) = here
            .filter(|e| e.of(&key, session))
            .partition(|e| e.by == by);
        if !others.is_empty() {
            let report = scan()?;
            let found: BTreeSet<_> = report
                .findings
                .iter()
                .flat_map(|(f, marks)| marks.iter().map(|mark| key.fingerprint(f.rule, mark)))
                .collect();
            if let Some(other) = others.iter().find(|e| found.contains(&e.fingerprint)) {
                return Err(format!(
                    "{} allowed {} at {}, but {by} approves; {by} must allow it with `forge secrets allow`, or it must be removed",
                    other.by,
                    other.rule,
                    super::printable(&other.place)
                ));
            }
        }
        let names = own.iter().filter(|e| e.rule == PRIVATE_NAME);
        let names: BTreeSet<_> = names.map(|e| e.fingerprint.clone()).collect();
        let exceptions = by_reason(own.into_iter());
        if !names.is_empty() {
            // Before the event, so that it counts nothing that is lost.
            local.save()?;
        }
        Ok(Self {
            exceptions,
            session: session.to_owned(),
            names,
            key,
            local,
        })
    }

    /// Put the private names in force once the approval is written.
    pub fn recorded(mut self, event: &str) -> Result<()> {
        if self.names.is_empty() {
            return Ok(());
        }
        self.local
            .bind(&self.names, &self.key, &self.session, event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_without_commits_has_no_key() {
        // Both answers come before anything in the home directory is read.
        assert!(Key::load(&[], false).unwrap().is_none());
        let error = Key::load(&[], true).err().unwrap();
        assert!(error.contains("no commits"), "{error}");
    }
}
