---
description: Check the plan and record the FORGE verdict
argument-hint: '<session-id>'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Read the plan rules. Run forge validate SESSION --json, then --apply to record validation.md when authorized. Preserve existing verdicts without explicit replacement approval. Report every error and warning. Never fix the plan or acknowledge warnings for the user.
