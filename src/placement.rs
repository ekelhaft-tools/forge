//! Bind managed task checkouts to the registered primary checkout and common dir.
use crate::{
    Result,
    git::{Blobs, Repo, Worktree},
    install, model, session,
};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

const MARKER: &str = ".forge-repository.md";
const MARKER_LIMIT: usize = 16384;
// The marker's lines; `Placement::marker` writes them and `Marker::parse` reads them.
const HEADING: &str = "# FORGE repository identity";
const REPO_ID: &str = "- **Repo-id:** `";
const PRIMARY: &str = "- **Primary checkout (MAIN):** `";
const COMMON: &str = "- **Git common directory:** `";

/// The per-user directory holding one worktree namespace per repository.
pub fn namespace_root() -> Result<PathBuf> {
    Ok(install::home()?.join(".forge/worktrees"))
}

/// Repository identity recorded in a namespace by `Placement::prepare`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Marker {
    pub repo_id: String,
    pub primary: PathBuf,
    pub common: PathBuf,
}

impl Marker {
    /// Parse exactly the document that `Placement::marker` writes: the heading
    /// and each of its three fields once, with absolute paths.
    pub fn parse(raw: &str) -> Result<Self> {
        let mut lines = raw.lines();
        if lines.next() != Some(HEADING) {
            return Err("missing marker heading".into());
        }
        let mut fields: [Option<&str>; 3] = [None; 3];
        for line in lines.filter(|line| !line.is_empty()) {
            let (slot, rest) = [REPO_ID, PRIMARY, COMMON]
                .iter()
                .enumerate()
                .find_map(|(slot, prefix)| line.strip_prefix(prefix).map(|rest| (slot, rest)))
                .ok_or("unknown marker field")?;
            let value = rest
                .strip_suffix('`')
                .filter(|value| !value.is_empty() && !value.contains('`'))
                .ok_or("malformed marker value")?;
            if fields[slot].replace(value).is_some() {
                return Err("repeated marker field".into());
            }
        }
        let [Some(repo_id), Some(primary), Some(common)] = fields else {
            return Err("incomplete marker".into());
        };
        model::id(repo_id)?;
        let [primary, common] = [primary, common].map(PathBuf::from);
        for path in [&primary, &common] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
            {
                return Err("marker paths must be absolute and canonical".into());
            }
        }
        Ok(Self {
            repo_id: repo_id.into(),
            primary,
            common,
        })
    }
}

/// Worktree namespaces below one root, in directory name order.
#[derive(Debug, Default)]
pub struct Namespaces {
    /// Each marked namespace with its marker, or why the marker was rejected.
    pub markers: Vec<(PathBuf, Result<Marker>)>,
    /// Namespace directories without a marker, such as older layouts.
    pub unmarked: usize,
}

/// List the namespace markers below `root` (see `namespace_root`) without
/// creating, locking or changing anything. A missing root has no namespaces;
/// symbolic links are not followed.
pub fn namespaces(root: &Path) -> Result<Namespaces> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Namespaces::default()),
        Err(e) => return Err(format!("{}: {e}", root.display())),
    };
    let mut dirs = vec![];
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    let mut found = Namespaces::default();
    for dir in dirs {
        let path = dir.join(MARKER);
        if matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            found.unmarked += 1;
            continue;
        }
        let marker = session::read(&path, MARKER_LIMIT)
            .and_then(|raw| Marker::parse(&raw))
            .and_then(|marker| {
                if dir.file_name().and_then(|name| name.to_str()) == Some(&marker.repo_id) {
                    Ok(marker)
                } else {
                    Err("marker repo id differs from its namespace".into())
                }
            });
        found.markers.push((dir, marker));
    }
    Ok(found)
}

#[derive(Serialize)]
pub struct Placement {
    repo_id: String,
    primary: PathBuf,
    common: PathBuf,
    pub root: PathBuf,
    bound: bool,
}

/// The checkout that stands for the repository. That is the main one. A bare
/// repository has none, so a linked checkout stands in: the one its namespace
/// already names, else the first outside FORGE's namespaces. Git lists linked
/// checkouts by path, so the first one can change with every new checkout.
pub fn primary<'t>(common: &Path, trees: &'t [Worktree]) -> Result<&'t Worktree> {
    let first = trees.first().ok_or("no primary worktree")?;
    if !first.bare {
        return Ok(first);
    }
    let root = namespace_root()?;
    let linked = || trees.iter().filter(|t| !t.bare && !t.prunable);
    let named = namespaces(&root)?
        .markers
        .into_iter()
        .filter_map(|(_, marker)| marker.ok())
        .find(|marker| marker.common == common)
        .and_then(|marker| linked().find(|t| Path::new(&t.path) == marker.primary));
    // Git reports resolved paths.
    let root = crate::git::canonical(&root).unwrap_or(root);
    named
        .or_else(|| linked().find(|t| !Path::new(&t.path).starts_with(&root)))
        .ok_or_else(|| "no primary worktree: add a checkout to the bare repository".into())
}

impl Placement {
    pub fn main(&self) -> Result<Repo> {
        let primary = Repo::open(&self.primary)?;
        if primary.common()? != self.common {
            return Err("primary repository changed".into());
        }
        Ok(primary)
    }

    pub fn batch(&self, state: &crate::events::State) -> PathBuf {
        let number = state
            .plan
            .batches
            .iter()
            .position(|b| {
                b.tasks
                    .iter()
                    .any(|id| state.tasks[id].integrated.is_none())
            })
            .unwrap_or(state.count)
            + 1;
        self.root
            .join(&state.session)
            .join(format!("batch-{number}"))
    }

    pub fn inspect(repo: &Repo, trees: &[Worktree]) -> Result<Self> {
        let common = repo.common()?;
        let tree = self::primary(&common, trees)?;
        let primary = PathBuf::from(&tree.path);
        if !trees.iter().any(|t| Path::new(&t.path) == repo.root)
            || Repo::open(&primary)?.common()? != common
        {
            return Err("unregistered checkout or primary repository mismatch".into());
        }
        let mut blobs = Blobs::open(&primary)?;
        let head = tree.revision.as_deref().ok_or("missing primary revision")?;
        let declared = blobs.read(head, ".forge/repo-id", 256)?;
        let readme = blobs
            .read(head, ".forge/README.md", crate::git::PLAN_LIMIT)?
            .unwrap_or_default();
        let mut ids = readme
            .lines()
            .filter_map(|s| s.strip_prefix("- **Repo-id:** `"));
        let doc = ids
            .next()
            .map(|line| {
                line.split_once('`')
                    .map(|(key, _)| key)
                    .ok_or("invalid Repo-id declaration")
            })
            .transpose()?;
        let explicit = declared.as_deref().map(str::trim);
        if ids.next().is_some() || (explicit.is_some() && doc.is_some() && explicit != doc) {
            return Err("conflicting repo-id declarations".into());
        }
        let repo_id = explicit.or(doc).map(str::to_owned).unwrap_or_else(|| {
            format!(
                "git-{}",
                &blake3::hash(common.as_os_str().as_encoded_bytes()).to_hex()[..20]
            )
        });
        model::id(&repo_id)?;
        let root = namespace_root()?.join(&repo_id);
        if !root.is_absolute()
            || root
                .components()
                .any(|c| c == std::path::Component::ParentDir)
            || trees.iter().any(|w| root.starts_with(&w.path))
        {
            return Err("unsafe worktree namespace".into());
        }
        install::parents(&root, false)?;
        let marker = root.join(MARKER);
        let mut result = Self {
            repo_id,
            primary,
            common,
            root,
            bound: false,
        };
        match marker.symlink_metadata() {
            Ok(_) => {
                let raw = session::read(&marker, MARKER_LIMIT)?;
                if raw.trim_end() != result.marker()?.trim_end() {
                    return Err(format!("repository marker mismatch: {}", marker.display()));
                }
                result.bound = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if (result.root.exists()
                    && fs::read_dir(&result.root)
                        .map_err(|e| e.to_string())?
                        .next()
                        .is_some())
                    || trees
                        .iter()
                        .any(|w| Path::new(&w.path).starts_with(&result.root))
                {
                    return Err("occupied namespace without repository marker".into());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
        Ok(result)
    }

    fn marker(&self) -> Result<String> {
        for path in [&self.primary, &self.common] {
            if path.to_str().is_none_or(|s| s.contains(['\n', '\r', '`'])) {
                return Err("invalid marker path".into());
            }
        }
        Ok(format!(
            "{HEADING}\n\n{REPO_ID}{}`\n{PRIMARY}{}`\n{COMMON}{}`\n",
            self.repo_id,
            self.primary.display(),
            self.common.display()
        ))
    }

    pub fn check(&self, path: &Path, trees: &[Worktree]) -> Result<()> {
        if !path.starts_with(&self.root)
            || !matches!(path.symlink_metadata(),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            || trees
                .iter()
                .any(|w| path.starts_with(&w.path) || Path::new(&w.path).starts_with(path))
        {
            return Err(format!("occupied or nested worktree: {}", path.display()));
        }
        install::parents(path.parent().ok_or("missing parent")?, false)?;
        if path
            .ancestors()
            .skip(1)
            .any(|p| p.join(".git").symlink_metadata().is_ok())
        {
            return Err("nested Git repository".into());
        }
        Ok(())
    }

    pub fn prepare(&self, parent: &Path) -> Result<()> {
        install::parents(&self.root, true)?;
        if !self.bound {
            session::write_new(&self.root, MARKER, self.marker()?.as_bytes())?;
        }
        install::parents(parent, true)
    }
}

pub fn registered(repo: &Repo, tree: &Worktree) -> Result<Repo> {
    let path = Path::new(&tree.path);
    if crate::git::canonical(path)? != path || tree.prunable {
        return Err(format!("invalid worktree registration: {}", tree.path));
    }
    let checkout = Repo::open(path)?;
    if checkout.root != path
        || tree.branch.as_ref() != Some(&checkout.branch)
        || checkout.common()? != repo.common()?
    {
        return Err(format!("worktree identity mismatch: {}", tree.path));
    }
    Ok(checkout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(root: &Path) -> Placement {
        Placement {
            repo_id: "app".into(),
            primary: PathBuf::from("/work/app"),
            common: PathBuf::from("/work/app/.git"),
            root: root.join("app"),
            bound: false,
        }
    }

    #[test]
    fn marker_round_trips_through_the_reader() {
        let written = placement(Path::new("/home/u/.forge/worktrees"))
            .marker()
            .unwrap();
        assert_eq!(
            Marker::parse(&written).unwrap(),
            Marker {
                repo_id: "app".into(),
                primary: PathBuf::from("/work/app"),
                common: PathBuf::from("/work/app/.git"),
            }
        );
    }

    #[test]
    fn malformed_markers_are_rejected() {
        let good = placement(Path::new("/r")).marker().unwrap();
        let cases = [
            (
                good.replace("# FORGE repository identity", "# Other"),
                "heading",
            ),
            (good.replace("- **Repo-id:** `app`\n", ""), "incomplete"),
            (good.clone() + "- **Repo-id:** `app`\n", "repeated"),
            (good.clone() + "- **Owner:** `someone`\n", "unknown"),
            (good.replace("`/work/app`", "`work/app`"), "absolute"),
            (good.replace("`/work/app`", "`/work/../app`"), "absolute"),
            (good.replace("`/work/app`", "``"), "malformed"),
            (good.replace("`app`", "`../app`"), "invalid identifier"),
        ];
        for (raw, needle) in cases {
            let error = Marker::parse(&raw).unwrap_err();
            assert!(error.contains(needle), "{needle}: {error}");
        }
    }

    #[test]
    fn namespaces_lists_markers_and_counts_unmarked_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("worktrees");
        assert_eq!(namespaces(&root).unwrap().markers.len(), 0);
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(
            root.join("app").join(MARKER),
            placement(&root).marker().unwrap(),
        )
        .unwrap();
        fs::create_dir_all(root.join("legacy/batch-1")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        fs::write(
            root.join("other").join(MARKER),
            placement(&root).marker().unwrap(),
        )
        .unwrap();
        fs::write(root.join("stray-file"), "").unwrap();
        let before = fs::read_dir(&root).unwrap().count();
        let found = namespaces(&root).unwrap();
        assert_eq!(found.unmarked, 1);
        assert_eq!(found.markers.len(), 2);
        assert_eq!(found.markers[0].0, root.join("app"));
        assert_eq!(found.markers[0].1.as_ref().unwrap().repo_id, "app");
        assert!(
            found.markers[1]
                .1
                .as_ref()
                .unwrap_err()
                .contains("differs from its namespace")
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), before);
    }
}
