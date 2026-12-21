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

#[derive(Serialize)]
pub struct Placement {
    repo_id: String,
    primary: PathBuf,
    common: PathBuf,
    pub root: PathBuf,
    bound: bool,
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
        let primary = PathBuf::from(&trees.first().ok_or("no primary worktree")?.path);
        let common = repo.common()?;
        if !trees.iter().any(|t| Path::new(&t.path) == repo.root)
            || Repo::open(&primary)?.common()? != common
        {
            return Err("unregistered checkout or primary repository mismatch".into());
        }
        let mut blobs = Blobs::open(&primary)?;
        let head = trees[0]
            .revision
            .as_deref()
            .ok_or("missing primary revision")?;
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
        let root = install::home()?.join(".forge/worktrees").join(&repo_id);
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
                let raw = session::read(&marker, 16384)?;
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
            "# FORGE repository identity\n\n- **Repo-id:** `{}`\n- **Primary checkout (MAIN):** `{}`\n- **Git common directory:** `{}`\n",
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
