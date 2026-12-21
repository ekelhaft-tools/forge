//! Receipts bind a project-defined check to one submission and outcome.
use crate::{Result, events::Outcome, git, model, session};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    revision: String,
    check: String,
    outcome: Outcome,
    receipt: String,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Envelope {
    Check(Receipt),
    // Replay only: preserve the original object and digest. Its producer's
    // fields are opaque; the immutable event carries the recorded outcome.
    Historical {
        revision: String,
        check: String,
        receipt: serde_json::Map<String, serde_json::Value>,
    },
}

impl Envelope {
    pub fn read(path: &Path) -> Result<Self> {
        let raw = session::read(path, git::EVENT_LIMIT)?;
        serde_json::from_str(&raw)
            .map(Self::Check)
            .map_err(|e| format!("receipt: {e}"))
    }

    pub fn reference(&self, revision: &str, check: &str, outcome: Outcome) -> Result<String> {
        let matches = match self {
            Self::Check(record) => {
                model::text(&record.receipt)?;
                record.revision == revision && record.check == check && record.outcome == outcome
            }
            Self::Historical {
                revision: rev,
                check: name,
                receipt,
            } => rev == revision && name == check && !receipt.is_empty(),
        };
        if !matches {
            return Err("receipt revision, check or outcome mismatch".into());
        }
        let raw = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        Ok(format!("forge-envelope:blake3:{}", blake3::hash(&raw)))
    }
}
