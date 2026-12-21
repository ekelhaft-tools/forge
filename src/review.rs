//! Optional cross-family review. FORGE compares family strings that the
//! caller reports or the repository maps to actors. It never derives a family
//! from a model name and never chooses a model.
use crate::{
    Result,
    git::{Blobs, PLAN_LIMIT, Repo},
    model,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const FILE: &str = ".forge/review.toml";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    cross_family: bool,
    #[serde(default)]
    families: BTreeMap<String, String>,
}

/// The committed repository default and actor mapping.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub cross_family: bool,
    pub families: BTreeMap<String, String>,
}

impl Config {
    pub fn parse(raw: &str) -> Result<Self> {
        let raw: Raw = toml::from_str(raw).map_err(|e| format!("{FILE}: {e}"))?;
        let mut families = BTreeMap::new();
        for (actor, family) in raw.families {
            model::id(&actor).map_err(|e| format!("{FILE}: {e}"))?;
            families.insert(actor, family_id(&family)?);
        }
        Ok(Self {
            cross_family: raw.cross_family,
            families,
        })
    }

    /// Read the file committed at `rev`; `None` when the repository has none.
    pub fn load(blobs: &mut Blobs, rev: &str) -> Result<Option<Self>> {
        blobs
            .read(rev, FILE, PLAN_LIMIT)?
            .map(|raw| Self::parse(&raw))
            .transpose()
    }

    pub fn at(repo: &Repo, rev: &str) -> Result<Option<Self>> {
        Self::load(&mut Blobs::open(&repo.root)?, rev)
    }
}

/// The effective policy pinned in a Markdown validation report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub cross_family: bool,
    /// Which input requires the rule: plan, repository, both or none.
    pub source: String,
    pub families: BTreeMap<String, String>,
}

impl Policy {
    /// A plan can switch the rule on but never off.
    pub fn effective(plan: bool, repository: Option<&Config>) -> Option<Self> {
        if !plan && repository.is_none() {
            return None;
        }
        let repo = repository.is_some_and(|c| c.cross_family);
        Some(Self {
            cross_family: plan || repo,
            source: match (plan, repo) {
                (true, true) => "both",
                (true, false) => "plan",
                (false, true) => "repository",
                (false, false) => "none",
            }
            .into(),
            families: repository.map(|c| c.families.clone()).unwrap_or_default(),
        })
    }
}

/// Families are identifiers compared case-insensitively.
pub fn family_id(raw: &str) -> Result<String> {
    model::id(raw).map_err(|_| format!("invalid family {raw:?}"))?;
    Ok(raw.to_ascii_lowercase())
}
