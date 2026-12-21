//! Advisory weight limits for Markdown sessions. A plan read by every agent
//! should stay small; exceeding the budget yields validation warnings that
//! approval must acknowledge, never errors. `PLAN_LIMIT` stays the hard cap.
use crate::{
    Result,
    git::{Blobs, PLAN_LIMIT},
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
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            plan_bytes: 64 * 1024,
            checks_bytes: 32 * 1024,
            tasks: 15,
            checks: 20,
        }
    }
}

/// An exceeded limit: the session file it concerns and the message.
pub(super) type Excess = (&'static str, String);

impl Budget {
    /// Read the budget committed at `rev`, so approval re-checks the same
    /// limits. An invalid file falls back to the defaults with a reason.
    pub(super) fn load(blobs: &mut Blobs, rev: &str) -> Result<(Self, Option<String>)> {
        let Some(raw) = blobs.read(rev, FILE, PLAN_LIMIT)? else {
            return Ok((Self::default(), None));
        };
        Ok(match toml::from_str(&raw) {
            Ok(budget) => (budget, None),
            Err(e) => (
                Self::default(),
                Some(format!("invalid budget: {}; using defaults", e.message())),
            ),
        })
    }

    /// Compare the plan, its task count and an optional `checks.md`.
    pub(super) fn exceeded(&self, plan: &str, tasks: usize, checks: Option<&str>) -> Vec<Excess> {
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
            match crate::operations::Checks::executable(raw) {
                Ok(count) => check("checks.md", count, self.checks, "executable blocks"),
                Err(e) if self.checks != 0 => {
                    out.push(("checks.md", format!("cannot count executable blocks: {e}")));
                }
                Err(_) => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Budget;

    #[test]
    fn zero_disables_and_limits_are_exclusive() {
        let budget: Budget = toml::from_str("plan_bytes = 4\ntasks = 0").unwrap();
        assert!(budget.exceeded("1234", 99, None).is_empty());
        let rows = budget.exceeded("12345", 16, None);
        assert_eq!(rows, [("plan.md", "5 bytes exceed budget 4".to_string())]);
    }

    #[test]
    fn checks_count_only_executable_fences() {
        let budget: Budget = toml::from_str("checks = 1").unwrap();
        let raw = "```bash\ntrue\n```\n\n```json\n{}\n```\n";
        assert!(budget.exceeded("", 0, Some(raw)).is_empty());
        let raw = format!("{raw}\n```sh\ntrue\n```\n");
        let rows = budget.exceeded("", 0, Some(&raw));
        assert_eq!(rows[0].1, "2 executable blocks exceed budget 1");
        assert!(budget.exceeded("", 0, Some("```bash\n")).len() == 1);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Budget>("plan = 1").is_err());
        assert!(toml::from_str::<Budget>("tasks = -1").is_err());
    }
}
