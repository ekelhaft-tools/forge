---
description: Preview or run the committed FORGE checks for a session or task
argument-hint: '<session-id> [--task TASK] [--block N,...]'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Use forge checks SESSION --json, adding --task TASK for a pending checks request and --block 1,3 for selected fences. Read the committed checks.md at the reported revision. Distinguish entry points from helpers and examples. Run only the authorized selection on the project's designated host by repeating the preview with --apply --digest DIGEST. Report the executed blocks, log hashes and outcome. For task checks return only the resulting reply to forge execute, including on failure. Never infer a pass from a preview.
