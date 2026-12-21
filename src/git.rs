use crate::{Result, model};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub const PLAN_LIMIT: usize = 2 * 1024 * 1024;
pub const EVENT_LIMIT: usize = 16 * 1024;

pub struct Repo {
    pub root: PathBuf,
    pub branch: String,
}

pub fn canonical(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // Rust returns extended-length paths on Windows, while Git uses drive paths.
    #[cfg(windows)]
    if let Some(raw) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        if let Some(network) = raw.strip_prefix(r"UNC\") {
            return Ok(PathBuf::from(format!(r"\\{network}")));
        }
        return Ok(PathBuf::from(raw));
    }
    Ok(path)
}

fn git(path: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(path)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
    ] {
        cmd.env_remove(key);
    }
    cmd
}

fn output(path: &Path, args: &[&str]) -> Result<String> {
    run(&mut git(path), args)
}

pub fn draft_diff(before: &str, after: &str) -> Result<String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    for (name, data) in [("before", before), ("after", after)] {
        std::fs::write(dir.path().join(name), data).map_err(|e| e.to_string())?;
    }
    let out = git(dir.path())
        .args([
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-prefix",
            "--",
            "before",
            "after",
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.code() != Some(1) {
        return Err("could not preview draft diff".into());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

fn run(cmd: &mut Command, args: &[&str]) -> Result<String> {
    let out = cmd.args(args).output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|_| format!("git {}: non-UTF-8 data", args[0]))
}

pub fn oid(value: &str) -> Result<()> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("expected a full Git object ID".into())
    }
}

/// The branch finished session branches are expected to land on.
pub struct Target {
    /// As named, such as `origin/main`.
    pub name: String,
    pub revision: String,
    /// The local branch of the same name when it differs from a remote
    /// target: work merged there but not yet pushed counts as integrated.
    pub local: Option<String>,
}

/// The outcome of merging two commits in a [`Scratch`] store.
#[derive(Debug, PartialEq, Eq)]
pub enum Merge {
    /// The merged tree.
    Clean(String),
    /// The paths with conflicts, in Git's order.
    Conflict(Vec<String>),
}

/// A disposable object store layered over the repository's objects. Merges
/// and commits written here never reach the repository: no refs, no objects.
pub struct Scratch {
    root: PathBuf,
    objects: std::ffi::OsString,
    tmp: tempfile::TempDir,
}

impl Scratch {
    fn command(&self) -> Command {
        let mut cmd = git(&self.root);
        cmd.env("GIT_OBJECT_DIRECTORY", self.tmp.path())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.objects);
        cmd
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        run(&mut self.command(), args)
    }

    /// `git merge-tree --write-tree` of two commits; Git 2.38 or later.
    pub fn merge(&self, ours: &str, theirs: &str) -> Result<Merge> {
        oid(ours)?;
        oid(theirs)?;
        let out = self
            .command()
            .args([
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                ours,
                theirs,
            ])
            .output()
            .map_err(|e| format!("git: {e}"))?;
        let raw = String::from_utf8(out.stdout).map_err(|_| "git merge-tree: non-UTF-8 data")?;
        let mut fields = raw.split_terminator('\0');
        let tree = fields.next().unwrap_or_default();
        match out.status.code() {
            Some(0) => {
                oid(tree)?;
                Ok(Merge::Clean(tree.into()))
            }
            Some(1) => {
                let mut paths: Vec<String> = fields.map(String::from).collect();
                paths.dedup();
                Ok(Merge::Conflict(paths))
            }
            _ => Err(format!(
                "git merge-tree: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
        }
    }

    /// A fixed, unsigned commit of `tree` on two parents, for a follow-up merge.
    pub fn commit(&self, tree: &str, parents: [&str; 2]) -> Result<String> {
        oid(tree)?;
        let mut cmd = self.command();
        for (name, value) in [
            ("GIT_AUTHOR_NAME", "forge"),
            ("GIT_AUTHOR_EMAIL", "forge@localhost"),
            ("GIT_AUTHOR_DATE", "@0 +0000"),
            ("GIT_COMMITTER_NAME", "forge"),
            ("GIT_COMMITTER_EMAIL", "forge@localhost"),
            ("GIT_COMMITTER_DATE", "@0 +0000"),
        ] {
            cmd.env(name, value);
        }
        // A configured commit.gpgSign would otherwise ask for the signing key.
        let commit = run(
            &mut cmd,
            &[
                "commit-tree",
                "--no-gpg-sign",
                tree,
                "-p",
                parents[0],
                "-p",
                parents[1],
                "-m",
                "forge probe",
            ],
        )?;
        let commit = commit.trim();
        oid(commit)?;
        Ok(commit.into())
    }
}

#[derive(Serialize)]
pub struct Worktree {
    pub path: String,
    /// The bare repository itself, listed first when a bare repository has
    /// linked worktrees. It has no checkout.
    #[serde(skip)]
    pub bare: bool,
    pub branch: Option<String>,
    pub revision: Option<String>,
    pub locked: bool,
    pub prunable: bool,
    pub archived_path: bool,
    pub role: &'static str,
    pub session: Option<String>,
    pub task: Option<String>,
}

pub fn branch_session(branch: &str) -> Option<(&str, Option<&str>)> {
    let parts: Vec<_> = branch.split('/').collect();
    match parts.as_slice() {
        ["forge", s, "session"] => Some((s, None)),
        ["forge", s, "task", t] => Some((s, Some(t))),
        _ => None,
    }
}

impl Repo {
    pub fn common(&self) -> Result<PathBuf> {
        let dir = self.run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        canonical(Path::new(dir.trim_end_matches('\n')))
    }

    pub fn changes(&self) -> Result<Vec<String>> {
        let out = self.run(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])?;
        out.split_terminator('\0')
            .map(|s| {
                s.get(3..)
                    .map(str::to_owned)
                    .ok_or_else(|| "invalid Git status".into())
            })
            .collect()
    }

    pub fn clean(&self) -> Result<()> {
        self.check_changes(None)
    }

    pub fn check_changes(&self, task: Option<&model::Task>) -> Result<()> {
        let changes = self.scoped_changes(task)?;
        if !changes.is_empty() {
            return Err(format!("dirty checkout: {}", self.root.display()));
        }
        Ok(())
    }

    pub fn scoped_changes(&self, task: Option<&model::Task>) -> Result<Vec<String>> {
        let dir = self.run(&["rev-parse", "--absolute-git-dir"])?;
        for name in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
        ] {
            if Path::new(dir.trim_end_matches('\n'))
                .join(name)
                .try_exists()
                .map_err(|e| e.to_string())?
            {
                return Err(format!("unfinished Git operation: {name}"));
            }
        }
        let changes = self.changes()?;
        if let Some(task) = task
            && let Some(path) = changes.iter().find(|p| !task.owns.contains(p))
        {
            return Err(format!("{} does not own {path:?}", task.id));
        }
        Ok(changes)
    }

    pub fn task_refs(&self, id: &str) -> Result<BTreeMap<String, String>> {
        model::id(id)?;
        let prefix = format!("refs/heads/forge/{id}/task/");
        let raw = self.run(&[
            "for-each-ref",
            "--format=%(refname:strip=5) %(objectname)",
            &prefix,
        ])?;
        raw.lines()
            .map(|line| {
                let (task, hash) = line.split_once(' ').ok_or("malformed task ref")?;
                oid(hash)?;
                Ok((task.to_owned(), hash.to_owned()))
            })
            .collect()
    }

    pub fn ancestor(&self, base: &str, head: &str) -> Result<()> {
        oid(base)?;
        oid(head)?;
        self.run(&["merge-base", "--is-ancestor", base, head])
            .map(|_| ())
            .map_err(|_| format!("{head} does not contain {base}"))
    }

    /// Resolve conflicts in a disposable object store. The resulting tree must
    /// contain exactly the reviewed contents on every submitted path.
    pub fn merge_preview(&self, head: &str, revision: &str, files: &[String]) -> Result<String> {
        oid(head)?;
        oid(revision)?;
        let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let objects =
            std::env::join_paths([self.common()?.join("objects")]).map_err(|e| e.to_string())?;
        let preview = |args: &[&str]| {
            run(
                git(&self.root)
                    .env("GIT_OBJECT_DIRECTORY", tmp.path())
                    .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects),
                args,
            )
        };
        let raw = preview(&["merge-tree", "--write-tree", head, revision])
            .map_err(|e| format!("merge conflict or unavailable merge-tree: {e}"))?;
        let tree = raw.trim();
        oid(tree)?;
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            revision,
            tree,
            "--",
        ];
        args.extend(files.iter().map(String::as_str));
        preview(&args).map_err(|_| "merge would change reviewed contents")?;
        let delta = preview(&[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            head,
            tree,
            "--",
        ])?;
        if delta
            .split_terminator('\0')
            .any(|p| !files.iter().any(|f| f == p))
        {
            return Err("unreviewed paths in merge result".into());
        }
        Ok(tree.into())
    }

    /// A disposable object store over this repository's objects.
    pub fn scratch(&self) -> Result<Scratch> {
        let objects =
            std::env::join_paths([self.common()?.join("objects")]).map_err(|e| e.to_string())?;
        Ok(Scratch {
            root: self.root.clone(),
            objects,
            tmp: tempfile::tempdir().map_err(|e| e.to_string())?,
        })
    }

    /// Session IDs whose branch exists only as a remote-tracking ref, such as
    /// `origin/forge/ID/session` without a local `forge/ID/session`.
    pub fn remote_sessions(&self, local: &BTreeMap<String, String>) -> Result<BTreeSet<String>> {
        let raw = self.run(&[
            "for-each-ref",
            "--format=%(refname:strip=3)",
            "refs/remotes/*/forge/*/session",
        ])?;
        Ok(raw
            .lines()
            .filter_map(|branch| match branch_session(branch) {
                Some((id, None)) if !local.contains_key(id) => Some(id.to_owned()),
                _ => None,
            })
            .collect())
    }

    /// Resolve a ref to `(name, commit)` when it exists.
    fn find(&self, name: &str) -> Option<(String, String)> {
        self.rev(name).ok().map(|rev| (name.to_owned(), rev))
    }

    /// Where finished session branches are expected to land: `into` when
    /// given, else the remote default branch, else a local main or master.
    pub fn integration_target(&self, into: Option<&str>) -> Result<Option<Target>> {
        if let Some(name) = into {
            let revision = self
                .rev(name)
                .map_err(|_| format!("--into {name}: no such commit"))?;
            return Ok(Some(Target {
                name: name.to_owned(),
                revision,
                local: None,
            }));
        }
        let remote_head = self
            .run(&[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ])
            .ok()
            .map(|name| name.trim().to_owned());
        let found = remote_head
            .iter()
            .map(String::as_str)
            .chain(["origin/main", "origin/master", "main", "master"])
            .find_map(|name| self.find(name));
        Ok(found.map(|(name, revision)| {
            let local = name
                .strip_prefix("origin/")
                .and_then(|branch| self.rev(&format!("refs/heads/{branch}")).ok())
                .filter(|local| *local != revision);
            Target {
                name,
                revision,
                local,
            }
        }))
    }

    pub fn root(dir: &Path) -> Result<PathBuf> {
        let path = output(dir, &["rev-parse", "--show-toplevel"])?;
        Ok(PathBuf::from(path.trim_end_matches('\n')))
    }

    pub fn open(dir: &Path) -> Result<Self> {
        let info = output(
            dir,
            &[
                "rev-parse",
                "--show-toplevel",
                "--symbolic-full-name",
                "HEAD",
            ],
        )?;
        let (path, head) = info
            .trim_end_matches('\n')
            .rsplit_once('\n')
            .ok_or("missing Git HEAD")?;
        Ok(Self {
            root: PathBuf::from(path),
            branch: head.strip_prefix("refs/heads/").unwrap_or_default().into(),
        })
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        output(&self.root, args)
    }

    pub fn rev(&self, reference: &str) -> Result<String> {
        let hash = self.run(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ])?;
        oid(hash.trim())?;
        Ok(hash.trim().into())
    }

    pub fn refs(dir: &Path) -> Result<BTreeMap<String, String>> {
        let raw = output(
            dir,
            &[
                "for-each-ref",
                "--format=%(refname:strip=2) %(objectname)",
                "refs/heads/forge/*/session",
            ],
        )?;
        let mut refs = BTreeMap::new();
        for line in raw.lines() {
            let (branch, hash) = line.split_once(' ').ok_or("malformed ref")?;
            if let Some((id, None)) = branch_session(branch) {
                oid(hash)?;
                refs.insert(id.to_owned(), hash.to_owned());
            }
        }
        Ok(refs)
    }

    pub fn worktrees(&self, refs: &BTreeMap<String, String>) -> Result<Vec<Worktree>> {
        let raw = self.run(&["worktree", "list", "--porcelain", "-z"])?;
        let mut result = Vec::new();
        for block in raw.split("\0\0").filter(|b| !b.is_empty()) {
            let field = |key| block.split('\0').find_map(|s| s.strip_prefix(key));
            let branch = field("branch refs/heads/");
            let path = field("worktree ").ok_or("worktree path missing")?;
            let parts: Vec<_> = branch.unwrap_or_default().split('/').collect();
            let (role, session, task) = match parts.as_slice() {
                ["forge", s, "session"] => ("session", Some(*s), None),
                ["forge", s, "task", t] => {
                    let role = if refs.contains_key(*s) {
                        "task"
                    } else {
                        "orphan_task"
                    };
                    (role, Some(*s), Some(*t))
                }
                ["forge", s, "input"] => ("input", Some(*s), None),
                ["forge", _, suffix] if suffix.starts_with("batch-") => {
                    ("legacy_batch", None, None)
                }
                ["forge", ..] => ("unresolved", None, None),
                _ if branch.is_none() => ("detached", None, None),
                _ => ("other", None, None),
            };
            result.push(Worktree {
                path: path.into(),
                bare: block.split('\0').any(|s| s == "bare"),
                archived_path: path.split('/').any(|p| p == "archived"),
                branch: branch.map(String::from),
                revision: field("HEAD ").map(String::from),
                locked: field("locked").is_some(),
                prunable: field("prunable").is_some(),
                role,
                session: session.map(String::from),
                task: task.map(String::from),
            });
        }
        Ok(result)
    }

    pub fn check_destination(&self, path: &Path) -> Result<()> {
        if !path.is_absolute() || path.symlink_metadata().is_ok() {
            return Err("expected a new absolute worktree destination".into());
        }
        let parent = path.parent().ok_or("invalid destination")?;
        let real = canonical(parent)?;
        if real != parent
            || path
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err("use a canonical worktree parent".into());
        }
        if self
            .worktrees(&Self::refs(&self.root)?)?
            .iter()
            .any(|wt| path.starts_with(&wt.path) || Path::new(&wt.path).starts_with(path))
            || real
                .ancestors()
                .any(|p| p.join(".git").symlink_metadata().is_ok())
        {
            return Err("refusing a nested worktree".into());
        }
        Ok(())
    }

    pub fn create_worktree(&self, branch: &str, path: &Path, base: &str) -> Result<()> {
        self.check_destination(path)?;
        oid(base)?;
        self.run(&[
            "worktree",
            "add",
            "-b",
            branch,
            "--",
            path.to_str().ok_or("invalid destination")?,
            base,
        ])?;
        Ok(())
    }

    pub fn delta(&self, base: &str, head: &str, task: &model::Task) -> Result<Vec<String>> {
        let files = self.changed(base, head)?;
        for path in &files {
            if !task.owns.contains(path) {
                return Err(format!("{} does not own {path:?}", task.id));
            }
        }
        Ok(files)
    }

    pub fn changed(&self, base: &str, head: &str) -> Result<Vec<String>> {
        oid(base)?;
        oid(head)?;
        self.run(&["merge-base", "--is-ancestor", base, head])
            .map_err(|_| "task revision does not descend from its base")?;
        let raw = self.run(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--no-renames",
            "--name-only",
            "-z",
            base,
            head,
            "--",
        ])?;
        let files: Vec<_> = raw.split_terminator('\0').map(String::from).collect();
        if files.is_empty() {
            return Err("empty task delta".into());
        }
        Ok(files)
    }

    pub fn integrated(&self, revision: &str, paths: &[String], integrated: &str) -> Result<()> {
        self.ancestor(revision, integrated)
            .map_err(|_| "submission not integrated into session HEAD")?;
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            revision,
            integrated,
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        self.run(&args)
            .map_err(|_| "integrated paths differ from reviewed submission")?;
        Ok(())
    }
}

/// One Git process for the whole inventory, with bounded individual reads.
pub struct Blobs {
    child: Child,
    pipe: ChildStdin,
    out: BufReader<ChildStdout>,
}

impl Blobs {
    pub fn open(dir: &Path) -> Result<Self> {
        let mut child = git(dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pipe = child.stdin.take().ok_or("missing git stdin")?;
        let out = BufReader::new(child.stdout.take().ok_or("missing git stdout")?);
        Ok(Self { child, pipe, out })
    }

    pub fn read(&mut self, rev: &str, path: &str, limit: usize) -> Result<Option<String>> {
        oid(rev)?;
        model::safe_file(path)?;
        writeln!(self.pipe, "{rev}:{path}").map_err(|e| e.to_string())?;
        Self::reply(&mut self.out, path, limit)
    }

    /// Pipeline branch lookups without buffering every plan in memory.
    /// A concurrent writer keeps both pipes draining even for large replies.
    pub fn scan(
        &mut self,
        requests: &[(&str, &str, String)],
        mut visit: impl FnMut(&str, Result<Option<String>>),
    ) -> Result<()> {
        let mut input = Vec::new();
        for (_, rev, path) in requests {
            oid(rev)?;
            model::safe_file(path)?;
            writeln!(input, "{rev}:{path}").map_err(|e| e.to_string())?;
        }
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| self.pipe.write_all(&input));
            for (key, _, path) in requests {
                visit(key, Self::reply(&mut self.out, path, PLAN_LIMIT));
            }
            writer
                .join()
                .map_err(|_| "Git request writer failed")?
                .map_err(|e| e.to_string())
        })
    }

    fn reply(out: &mut BufReader<ChildStdout>, path: &str, limit: usize) -> Result<Option<String>> {
        let mut header = String::new();
        out.read_line(&mut header).map_err(|e| e.to_string())?;
        if header.ends_with(" missing\n") {
            return Ok(None);
        }
        let parts: Vec<_> = header.split_whitespace().collect();
        let [_, kind, size] = parts.as_slice() else {
            return Err("invalid git cat-file reply".into());
        };
        let len = size
            .parse::<usize>()
            .map_err(|_| "invalid Git object size")?;
        if *kind != "blob" || len > limit {
            std::io::copy(&mut out.by_ref().take(len as u64 + 1), &mut std::io::sink())
                .map_err(|e| e.to_string())?;
            return Err(format!("invalid or oversized object at {path}"));
        }
        let mut buf = vec![0; len + 1];
        out.read_exact(&mut buf).map_err(|e| e.to_string())?;
        if buf.pop() != Some(b'\n') {
            return Err("truncated git cat-file reply".into());
        }
        String::from_utf8(buf)
            .map(Some)
            .map_err(|_| format!("{path} is not UTF-8"))
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
