# Measuring FORGE on a repository

Use the same verified executable, checkout and local refs throughout a run.
Keep repository-specific results with the project being measured.

## Compatibility

Record the OS, CPU, Git and FORGE versions. Capture `forge status --json`,
`forge worktrees --json`, `forge analytics --json` and `forge migrate --all
--json` without applying changes. Count missing plans separately from
incompatible records. Check that the dispatcher refs and checkout status
are identical before and after the measurements.

## Context size

Pair each `forge context SESSION` result with `plan.md` and `status.md`
from the same dispatcher revision. Compare the default text output with
the full documents, the plan alone, and an excerpt of the first 80 plan
lines and last 80 status lines. Count text and JSON separately. Record the
tokenizer and its version, the sample size, median tokens per input and
the median paired reduction. Charge follow-up reads separately: a handoff
does not replace the full record.

## Query latency

Warm up once, then time fresh processes with a monotonic clock. Compare
`--version`, `context SESSION` and the same query with its unchanged
`--since` cursor. Report the sample count, median, range and output bytes.
Identify emulation and distinguish per-process peak memory from aggregate
memory across FORGE and its Git subprocesses.
