//! Advisory weight limits for Markdown sessions. A plan read by every agent
//! should stay small; exceeding the budget yields validation warnings that
//! approval must acknowledge, never errors. `PLAN_LIMIT` stays the hard cap.
//!
//! `plugin_bytes` is the exception: provider notes exist only when a packet
//! is built, so validation cannot weigh them. It caps the notes of each
//! execute and handoff packet instead.
use crate::{
    git::{Blobs, PLAN_LIMIT, Repo},
    plugins::PacketBudget,
};
use serde::Deserialize;

/// Committed per repository; plan tasks cannot own it (reserved `.forge/`).
pub(super) const FILE: &str = ".forge/budget.toml";

/// Limits per session; `0` disables a metric.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Budget {
    plan_bytes: usize,
    checks_bytes: usize,
    tasks: usize,
    checks: usize,
    /// Provider notes per packet, applied when the packet is built.
    plugin_bytes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            plan_bytes: 64 * 1024,
            checks_bytes: 32 * 1024,
            tasks: 15,
            checks: 20,
            plugin_bytes: 16 * 1024,
        }
    }
}

/// This module is private to `workflow`, so the packet builders in
/// `operations` read `plugin_bytes` through the plugin type.
impl PacketBudget {
    /// `plugin_bytes` committed at `rev`. Like validation, an unreadable or
    /// invalid budget falls back to the defaults; it never fails a command.
    pub(crate) fn at(repo: &Repo, rev: &str) -> Self {
        let budget = match Blobs::open(&repo.root) {
            Ok(mut blobs) => Budget::load(&mut blobs, rev).0,
            Err(_) => Budget::default(),
        };
        Self(budget.plugin_bytes)
    }
}

/// An exceeded limit: the session file it concerns and the message.
pub(super) type Excess = (&'static str, String);

impl Budget {
    /// Read the budget committed at `rev`, so approval re-checks the same
    /// limits. A file that cannot be read or parsed (not UTF-8, oversized,
    /// a directory, invalid TOML) falls back to the defaults with a reason.
    pub(super) fn load(blobs: &mut Blobs, rev: &str) -> (Self, Option<String>) {
        let reason = match blobs.read(rev, FILE, PLAN_LIMIT) {
            Ok(None) => return (Self::default(), None),
            Ok(Some(raw)) => match toml::from_str(&raw) {
                Ok(budget) => return (budget, None),
                Err(e) => e.message().to_string(),
            },
            Err(e) => e,
        };
        let reason = format!("invalid budget: {reason}; using defaults");
        (Self::default(), Some(reason))
    }

    /// Compare the plan, its task count and an optional `checks.md` with its
    /// executable fence count. `fences` is `None` when `checks.md` cannot be
    /// parsed: validation reports that separately, never as a budget excess.
    pub(super) fn exceeded(
        &self,
        plan: &str,
        tasks: usize,
        checks: Option<&str>,
        fences: Option<usize>,
    ) -> Vec<Excess> {
        let mut out = vec![];
        let mut check = |file, value: usize, limit: usize, unit: &str| {
            if limit != 0 && value > limit {
                out.push((file, format!("{value} {unit} exceed budget {limit}")));
            }
        };
        check("plan.md", plan.len(), self.plan_bytes, "bytes");
        check("plan.md", tasks, self.tasks, "tasks");
        if let Some(raw) = checks {
            check("checks.md", raw.len(), self.checks_bytes, "bytes");
        }
        if let Some(count) = fences {
            check("checks.md", count, self.checks, "executable blocks");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Budget;
    use crate::operations::Checks;

    #[test]
    fn zero_disables_and_limits_are_exclusive() {
        let budget: Budget = toml::from_str("plan_bytes = 4\ntasks = 0").unwrap();
        assert!(budget.exceeded("1234", 99, None, None).is_empty());
        let rows = budget.exceeded("12345", 16, None, None);
        assert_eq!(rows, [("plan.md", "5 bytes exceed budget 4".to_string())]);
    }

    #[test]
    fn checks_count_only_executable_fences() {
        let budget: Budget = toml::from_str("checks = 1").unwrap();
        let exceeded = |raw: &str| {
            let fences = Checks::executable(raw).ok();
            budget.exceeded("", 0, Some(raw), fences)
        };
        let raw = "```bash\ntrue\n```\n\n```json\n{}\n```\n";
        assert!(exceeded(raw).is_empty());
        let raw = format!("{raw}\n```sh\ntrue\n```\n");
        let row = (
            "checks.md",
            "2 executable blocks exceed budget 1".to_string(),
        );
        assert_eq!(exceeded(&raw), [row]);
        // An unparseable checks.md is no budget excess; validation reports it.
        assert!(Checks::executable("```bash\n").is_err());
        assert!(exceeded("```bash\n").is_empty());
    }

    #[test]
    fn plugin_bytes_defaults_and_never_affects_validation() {
        assert_eq!(Budget::default().plugin_bytes, 16384);
        let budget: Budget = toml::from_str("plugin_bytes = 0").unwrap();
        assert_eq!(budget.plugin_bytes, 0);
        let budget: Budget = toml::from_str("plugin_bytes = 1").unwrap();
        assert_eq!(budget.plan_bytes, Budget::default().plan_bytes);
        assert!(budget.exceeded(&"x".repeat(1024), 1, None, None).is_empty());
        assert!(toml::from_str::<Budget>("plugin_bytes = -1").is_err());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Budget>("plan = 1").is_err());
        assert!(toml::from_str::<Budget>("tasks = -1").is_err());
    }
}
