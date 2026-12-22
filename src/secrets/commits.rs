//! Findings in commits, in uncommitted changes and in a session's files.
//!
//! A file version is compared with the version it replaces: what was there
//! before is not reported again, whoever touches the file.
use super::{Kind, Match, Report, Scanner, TEXT_LIMIT, content};
use crate::{
    Result,
    git::{Blobs, Change, Repo, Scratch},
    session,
};
use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

/// The matches in one object, or why it cannot be scanned.
type Content = Rc<std::result::Result<Vec<Match>, &'static str>>;

/// One scan of a repository's objects. It only reads: uncommitted changes
/// are staged in a disposable store.
pub struct Scan<'a> {
    scanner: &'a Scanner,
    store: Scratch,
    blobs: Blobs,
    /// Contents by object ID: a version is new in one commit, old in the next.
    contents: HashMap<String, Content>,
    shallow: BTreeSet<String>,
    pub report: Report,
}

impl<'a> Scan<'a> {
    pub fn open(repo: &Repo, scanner: &'a Scanner) -> Result<Self> {
        let store = repo.scratch()?;
        Ok(Self {
            scanner,
            blobs: store.blobs()?,
            shallow: store.shallow()?,
            store,
            contents: HashMap::new(),
            report: Report::default(),
        })
    }

    /// What a session adds in its dispatcher checkout: every commit since its
    /// approved base, else since it began, and the uncommitted changes.
    pub fn session(&mut self, repo: &Repo, id: &str, approved: Option<&str>) -> Result<()> {
        let dir = session::prefix(id);
        let head = repo.rev("HEAD")?;
        if let Some(base) = approved {
            // The base can be later than the first artifacts of the session.
            self.history(&["--full-history", base, "--", &dir])?;
            self.commits(Some(base), &head)?;
        } else {
            self.commits(began(repo, &dir, &head)?.as_deref(), &head)?;
        }
        self.uncommitted(repo, Some(&dir))
    }

    /// Every commit from `base`, which is left out, to `head`. Without a
    /// base, all of the history.
    pub fn commits(&mut self, base: Option<&str>, head: &str) -> Result<()> {
        let without = base.map(|base| format!("^{base}"));
        let mut select = vec![head];
        select.extend(without.as_deref());
        self.history(&select)
    }

    /// The message of each commit and what it adds against its first parent.
    /// A secret that a later commit removes is still found.
    fn history(&mut self, select: &[&str]) -> Result<()> {
        for (commit, changes) in self.store.history(select)? {
            let short = &commit[..12];
            if self.shallow.contains(&commit) {
                let place = format!("{short}:history");
                self.report.skip(place, "shallow clone without the parents");
            }
            self.message(&commit, short)?;
            for change in changes {
                self.change(&format!("{short}:"), &change)?;
            }
        }
        Ok(())
    }

    /// What a commit in the checkout would add to its HEAD: of the staged
    /// files, which can differ from those in the checkout, and of every change.
    /// `records` is scanned even when Git ignores it.
    pub fn uncommitted(&mut self, repo: &Repo, records: Option<&str>) -> Result<()> {
        let store = repo.scratch()?;
        let head = repo.rev("HEAD")?;
        let mut changes = vec![];
        for tree in store.stage(records)? {
            changes.extend(store.diff(&head, &tree)?);
        }
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        changes.dedup();
        // The new objects are only in the store they were staged in.
        self.blobs = store.blobs()?;
        self.store = store;
        for change in changes {
            self.change("", &change)?;
        }
        Ok(())
    }

    fn message(&mut self, commit: &str, short: &str) -> Result<()> {
        let place = format!("{short}:message");
        let Some(raw) = self.blobs.object(commit, TEXT_LIMIT)? else {
            self.report.skip(place, "larger than 16 MiB");
            return Ok(());
        };
        // Headers, among them names and signatures, end at the first empty line.
        let raw = String::from_utf8_lossy(&raw);
        let message = raw.split_once("\n\n").map_or("", |(_, message)| message);
        for found in self.scanner.matches(message) {
            let place = format!("{place}:{}", found.line);
            self.report.add(place, Kind::Message, "", &found);
        }
        Ok(())
    }

    fn change(&mut self, prefix: &str, change: &Change) -> Result<()> {
        let shown = self.scanner.shown(&change.path);
        let place = format!("{prefix}{shown}");
        if change.added {
            let place = format!("{prefix}path");
            self.report.path(self.scanner, &place, &change.path);
        }
        let Some(new) = &change.new else {
            return Ok(());
        };
        let new = self.content(new)?;
        let new = match new.as_ref() {
            Ok(matches) => matches,
            Err(reason) => {
                self.report.skip(place, reason);
                return Ok(());
            }
        };
        if new.is_empty() {
            return Ok(());
        }
        let old = change
            .old
            .as_deref()
            .map(|id| self.content(id))
            .transpose()?;
        let old: &[Match] = match old.as_deref() {
            Some(Ok(matches)) => matches,
            _ => &[],
        };
        for found in new {
            if !old.iter().any(|o| o.same(found)) {
                let place = format!("{place}:{}", found.line);
                self.report.add(place, Kind::File, &change.path, found);
            }
        }
        Ok(())
    }

    fn content(&mut self, id: &str) -> Result<Content> {
        if let Some(known) = self.contents.get(id) {
            return Ok(known.clone());
        }
        let read = match self.blobs.object(id, TEXT_LIMIT)? {
            Some(raw) => content(&raw).map(|text| self.scanner.matches(&text)),
            None => Err("larger than 16 MiB"),
        };
        let read = Rc::new(read);
        self.contents.insert(id.to_owned(), read.clone());
        Ok(read)
    }
}

/// Where a session began: at the parent of the first commit that touches its
/// directory, or nowhere when that is a root commit.
fn began(repo: &Repo, dir: &str, head: &str) -> Result<Option<String>> {
    let select = [
        "--reverse",
        "--topo-order",
        "--full-history",
        head,
        "--",
        dir,
    ];
    let commits = repo.run(&[&["rev-list"], &select[..]].concat())?;
    let Some(first) = commits.lines().next() else {
        // Nothing is committed yet, so the session begins here.
        return Ok(Some(head.to_owned()));
    };
    Ok(repo.rev(&format!("{first}^")).ok())
}
