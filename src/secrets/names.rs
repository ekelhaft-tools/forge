//! The private deny list, `~/.forge/secrets.toml`: names that must not
//! appear in what FORGE makes permanent, such as hosts and other projects.
//!
//! The list holds keyed hashes, never names, so neither the file nor any
//! message can reveal them. A check value of the key tells a list that no
//! longer matches its key from a list without a match.
use crate::{Result, install, plugins};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    ops::Range,
    path::PathBuf,
};

const LIST: &str = ".forge/secrets.toml";
const LOCK: &str = "secrets.lock";
const LIST_LIMIT: usize = 1024 * 1024;
const KEY_CONTEXT: &str = "forge deny list v1";
/// Hashed for the check value. No name can equal it: names have no spaces
/// once they are normalized.
const KEY_CHECK: &[u8] = b"the key of this deny list";
/// Letters and digits in a name.
const LENGTH: std::ops::RangeInclusive<usize> = 4..=64;
/// Runs of letters and digits in a name.
const PARTS: usize = 4;

type Key = [u8; 32];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    check: String,
    #[serde(default)]
    name: Vec<Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    hash: String,
    /// Root commits of the repositories that may contain the name. All of a
    /// repository's root commits must be here: a private history that is
    /// merged into a public one does not allow the name there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    except: Vec<String>,
}

impl Entry {
    fn applies(&self, roots: &[String]) -> bool {
        roots.is_empty() || !roots.iter().all(|root| self.except.contains(root))
    }
}

/// The deny list and its key. An absent file is an empty list.
pub struct List {
    path: PathBuf,
    key: Option<Key>,
    names: BTreeMap<String, Entry>,
}

impl List {
    /// Read the list. A malformed file, a missing key or another key is an
    /// error, because no name would match any more.
    pub fn load() -> Result<Self> {
        Self::load_from(install::home()?.join(LIST))
    }

    fn load_from(path: PathBuf) -> Result<Self> {
        let shown = path.display();
        let Some(raw) = plugins::read(&path, LIST_LIMIT)? else {
            // The file or its directory can be a link into a missing volume.
            let dir = path.parent().unwrap_or(&path);
            for link in [&path, dir] {
                if link.is_symlink() && !link.exists() {
                    return Err(format!(
                        "{}: a symbolic link to a missing place, so the deny list cannot be read; restore it or remove the link",
                        link.display()
                    ));
                }
            }
            return Ok(Self {
                path,
                key: None,
                names: BTreeMap::new(),
            });
        };
        // A parser message can quote the file, and a person may have typed a
        // name into it.
        let file: File = toml::from_str(&raw).map_err(|e| {
            let line = e.span().map_or(1, |s| super::line(&raw, s.start));
            format!("{shown}: malformed deny list at line {line}; restore it, or remove it and add the names again")
        })?;
        let valid = file.name.iter().all(|entry| {
            digest(&entry.hash) && entry.except.iter().all(|root| plugins::root_commit(root))
        });
        if !valid {
            return Err(format!(
                "{shown}: a hash or root commit in the deny list is malformed; restore it, or remove it and add the names again"
            ));
        }
        let key = plugins::derived_key(KEY_CONTEXT, false)?;
        let key = key.filter(|key| hash(key, KEY_CHECK) == file.check);
        let Some(key) = key else {
            return Err(format!(
                "{shown}: the deny list was written with another key; restore ~/.forge/plugins.key, or remove the list and add the names again"
            ));
        };
        Ok(Self {
            path,
            key: Some(key),
            names: file.name.into_iter().map(|e| (e.hash.clone(), e)).collect(),
        })
    }

    /// Whether the file exists.
    pub fn present(&self) -> bool {
        self.key.is_some()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// How many names a repository with these root commits may contain.
    pub fn exempt(&self, roots: &[String]) -> usize {
        self.names.values().filter(|e| !e.applies(roots)).count()
    }

    /// The names a repository with these root commits must not contain.
    pub fn matcher(&self, roots: &[String]) -> Matcher {
        let applying = self.names.values().filter(|e| e.applies(roots));
        Matcher {
            key: self.key.unwrap_or_default(),
            hashes: applying.map(|e| e.hash.clone()).collect(),
        }
    }

    /// Replace the file atomically, readable only by its owner.
    fn save(&self, key: &Key) -> Result<()> {
        let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", self.path.display());
        let file = File {
            check: hash(key, KEY_CHECK),
            name: self.names.values().cloned().collect(),
        };
        let raw = toml::to_string(&file).map_err(|e| fail(&e))?;
        if raw.len() > LIST_LIMIT {
            let limit = LIST_LIMIT / 1024;
            return Err(format!(
                "a deny list has at most {limit} KiB; nothing changed"
            ));
        }
        // Keep a symbolic link and replace the file behind it.
        let path = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let dir = path.parent().ok_or("missing deny list directory")?;
        // Temporary files are created with mode 0600.
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| fail(&e))?;
        tmp.write_all(raw.as_bytes())
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|e| fail(&e))?;
        tmp.persist(&path).map_err(|e| fail(&e.error))?;
        Ok(())
    }
}

/// What `add` changed.
#[derive(Default, Serialize)]
pub struct Added {
    pub added: usize,
    pub exempted: usize,
    pub unchanged: usize,
}

/// Add names, one per line. With `except`, a new or known name may appear in
/// repositories with these root commits.
pub fn add(raw: &str, except: Option<&[String]>) -> Result<Added> {
    let names = parse(raw)?;
    let _lock = lock()?;
    let mut list = List::load()?;
    let key = match list.key {
        Some(key) => key,
        None => plugins::derived_key(KEY_CONTEXT, true)?.ok_or("no key for the deny list")?,
    };
    let mut out = Added::default();
    for (_, name) in names {
        let hash = hash(&key, name.as_bytes());
        let known = list.names.contains_key(&hash);
        let entry = list.names.entry(hash.clone()).or_insert(Entry {
            hash,
            except: vec![],
        });
        let before = entry.except.len();
        for root in except.unwrap_or_default() {
            if !entry.except.contains(root) {
                entry.except.push(root.clone());
            }
        }
        if !known {
            out.added += 1;
        } else if entry.except.len() > before {
            out.exempted += 1;
        } else {
            out.unchanged += 1;
        }
    }
    list.save(&key)?;
    Ok(out)
}

/// Remove names, one per line: all of them, or none when one is not listed.
pub fn remove(raw: &str) -> Result<usize> {
    let names = parse(raw)?;
    let _lock = lock()?;
    let mut list = List::load()?;
    let key = list.key.ok_or("the deny list is empty")?;
    let mut removed = 0;
    for (line, name) in names {
        if list.names.remove(&hash(&key, name.as_bytes())).is_none() {
            return Err(format!(
                "line {line}: not on the deny list; nothing removed"
            ));
        }
        removed += 1;
    }
    list.save(&key)?;
    Ok(removed)
}

fn lock() -> Result<fs::File> {
    let dir = install::home()?.join(".forge");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    plugins::lock(&dir.join(LOCK))
}

/// The distinct names in `raw` with their line, normalized. Messages give
/// the line only.
fn parse(raw: &str) -> Result<Vec<(usize, String)>> {
    let mut seen = BTreeSet::new();
    let mut names = vec![];
    for (i, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let name = normalize(line).map_err(|e| format!("line {}: {e}", i + 1))?;
        if seen.insert(name.clone()) {
            names.push((i + 1, name));
        }
    }
    if names.is_empty() {
        return Err("no names; pass them on stdin, one per line".into());
    }
    Ok(names)
}

/// A name as it is compared: its letters and digits in lower case.
fn normalize(name: &str) -> Result<String> {
    let runs = runs(name);
    let joined = runs.windows(2).all(|w| joins(&name[w[0].end..w[1].start]));
    let whole = runs.first().is_some_and(|r| r.start == 0)
        && runs.last().is_some_and(|r| r.end == name.len());
    if !joined || !whole {
        return Err(
            "a name has letters and digits, with a single -, _, . or space between its parts"
                .into(),
        );
    }
    if runs.len() > PARTS {
        return Err(format!("a name has at most {PARTS} parts"));
    }
    let out: String = runs
        .iter()
        .map(|r| name[r.clone()].to_lowercase())
        .collect();
    if !LENGTH.contains(&out.chars().count()) {
        return Err(format!(
            "a name has {} to {} letters and digits",
            LENGTH.start(),
            LENGTH.end()
        ));
    }
    Ok(out)
}

/// Whether two runs with this text between them can belong to one name.
/// Generated text often has typographic hyphens and fixed spaces.
fn joins(gap: &str) -> bool {
    matches!(
        gap,
        "-" | "_" | "." | " " | "\u{2010}" | "\u{2011}" | "\u{a0}"
    )
}

/// Where a name can begin in a run: at its start, and after an escape
/// sequence, whose last characters look like a part of the word.
fn begins(text: &str, run: &Range<usize>) -> impl Iterator<Item = usize> {
    // The longest is `u003d`.
    let escaped = (run.start + 1..run.end.min(run.start + 6)).filter(|at| {
        text.is_char_boundary(*at) && super::rules::ends_escape(&text.as_bytes()[..*at])
    });
    std::iter::once(run.start).chain(escaped)
}

/// The runs of letters and digits in `text`.
fn runs(text: &str) -> Vec<Range<usize>> {
    let mut runs = vec![];
    let mut start = None;
    for (at, c) in text.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                runs.push(from..at);
                start = None;
            }
            _ => {}
        }
    }
    runs.extend(start.map(|from| from..text.len()));
    runs
}

fn hash(key: &Key, text: &[u8]) -> String {
    blake3::keyed_hash(key, text).to_hex().to_string()
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// The names one repository must not contain.
pub struct Matcher {
    key: Key,
    hashes: BTreeSet<String>,
}

impl Matcher {
    /// Where names appear in `text`: a run of letters and digits, or up to
    /// four joined by a single `-`, `_`, `.` or space. A name inside another
    /// one is left out, but two names can share a part.
    pub fn scan(&self, text: &str) -> Vec<Range<usize>> {
        let mut found: Vec<Range<usize>> = vec![];
        if self.hashes.is_empty() {
            return found;
        }
        let runs = runs(text);
        for at in 0..runs.len() {
            let ends = |start| Some(start..self.longest(text, start, &runs[at..])?);
            for name in begins(text, &runs[at]).filter_map(ends) {
                if found.last().is_none_or(|last| last.end < name.end) {
                    found.push(name);
                }
            }
        }
        found
    }

    /// The end of the longest name that begins at `start`, in the first run.
    fn longest(&self, text: &str, start: usize, runs: &[Range<usize>]) -> Option<usize> {
        let mut name = String::new();
        let mut longest = None;
        for (i, run) in runs.iter().enumerate().take(PARTS) {
            if i > 0 && !joins(&text[runs[i - 1].end..run.start]) {
                break;
            }
            let part = start.max(run.start)..run.end;
            // A character has at most four bytes: no name is this long.
            if part.len() > LENGTH.end() * 4 {
                break;
            }
            name += &text[part].to_lowercase();
            let len = name.chars().count();
            if len > *LENGTH.end() {
                break;
            }
            if len >= *LENGTH.start() && self.hashes.contains(&hash(&self.key, name.as_bytes())) {
                longest = Some(run.end);
            }
        }
        longest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Key = [7; 32];

    fn matcher(names: &[&str]) -> Matcher {
        let hashes = names
            .iter()
            .map(|name| hash(&KEY, normalize(name).unwrap().as_bytes()))
            .collect();
        Matcher { key: KEY, hashes }
    }

    #[test]
    fn names_are_compared_by_their_letters_and_digits() {
        for name in [
            "Blue-Harbor",
            "blue_harbor",
            "BLUE.HARBOR",
            "blue harbor",
            "BlueHarbor",
        ] {
            assert_eq!(normalize(name).unwrap(), "blueharbor");
        }
        assert_eq!(normalize("Größe-9").unwrap(), "größe9");
        assert_eq!(normalize("a.b.c.d2").unwrap(), "abcd2");
        for bad in [
            "",
            "abc",
            "a-b-c",
            "a.b.c.d.e",
            "blue--harbor",
            "-blue",
            "blue-",
            "blue/harbor",
            "me@host",
        ] {
            assert!(normalize(bad).is_err(), "{bad}");
        }
        assert!(normalize(&"a".repeat(64)).is_ok());
        assert!(normalize(&"a".repeat(65)).is_err());
    }

    #[test]
    fn a_rejected_line_is_not_repeated() {
        let error = parse("harbor\n\nblue/harbor\n").unwrap_err();
        assert!(error.starts_with("line 3: "), "{error}");
        assert!(!error.contains("harbor"), "{error}");
        assert_eq!(
            parse("Harbor\n harbor \r\n").unwrap(),
            [(1, "harbor".into())]
        );
        assert!(parse("\n \n").is_err());
    }

    #[test]
    fn runs_joined_by_one_separator_match() {
        let names = matcher(&["blue-harbor", "lighthouse", "one.two.three.four"]);
        for text in [
            "blueharbor",
            "ssh Blue-Harbor now",
            "/srv/blue_harbor/x",
            "blue.harbor.example",
            "my-blue harbor",
            "BLUE-HARBOR-2",
            "blue\u{2011}harbor",
            "blue\u{a0}harbor",
            // After an escape sequence, and where one only seems to be.
            "{\"hosts\":\"new:\\nblue-harbor\\n\"}",
            "\\tblue-harbor",
            "\\bblue-harbor\\b",
            "\\x20blue-harbor",
            "\u{1b}[1;38;2;255;100;100mblue-harbor",
            "\u{1b}[0;31mblue-harbor\u{1b}[0m",
            "\\u001b[1mblue-harbor",
            "?host%3Dblue-harbor",
            "host\\u003dblue-harbor",
            "C:\\new\\blue-harbor",
            "one-two-three-four-five",
        ] {
            assert_eq!(names.scan(text).len(), 1, "{text}");
        }
        for text in [
            "blue--harbor",
            "blue/harbor",
            "blue\nharbor",
            "blue - harbor",
            "blueharbors",
            "ablueharbor",
            "blue",
            "harbor",
            "one two three five four",
        ] {
            assert_eq!(names.scan(text), [], "{text}");
        }
        let text = "Lighthouse, blue-harbor";
        let found: Vec<_> = names.scan(text).into_iter().map(|at| &text[at]).collect();
        assert_eq!(found, ["Lighthouse", "blue-harbor"]);
    }

    #[test]
    fn a_name_after_a_backslash_keeps_its_first_letter() {
        let names = matcher(&["new-harbor"]);
        assert_eq!(names.scan("C:\\new-harbor").len(), 1);
        assert_eq!(names.scan("\\nnew-harbor").len(), 1);
    }

    #[test]
    fn names_that_share_a_part_are_each_found() {
        let names = matcher(&["blue-harbor", "harbor-light"]);
        assert_eq!(names.scan("blue-harbor-light"), [0..11, 5..17]);
    }

    #[test]
    fn an_exemption_needs_every_root_of_the_repository() {
        let roots = |list: &[&str]| list.iter().map(|r| (*r).to_owned()).collect::<Vec<_>>();
        let entry = Entry {
            hash: String::new(),
            except: roots(&["a", "b"]),
        };
        assert!(!entry.applies(&roots(&["a"])));
        assert!(!entry.applies(&roots(&["b", "a"])));
        assert!(entry.applies(&roots(&["a", "c"])));
        assert!(entry.applies(&[]));
    }

    #[test]
    fn the_longest_name_wins_and_long_runs_are_skipped() {
        let names = matcher(&["blue", "blue-harbor"]);
        assert_eq!(names.scan("blue-harbor")[0], 0..11);
        assert_eq!(names.scan("blue-green")[0], 0..4);
        assert_eq!(names.scan(&format!("{} blue", "x".repeat(5000))).len(), 1);
        assert_eq!(matcher(&[]).scan("blue"), []);
    }
}
