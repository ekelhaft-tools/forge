---
description: Summarize committed FORGE sessions
argument-hint: '[session-id]'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Run forge status --json or forge status SESSION --json. Read-only. Show workflow phase, completed/total tasks, update time, errors and sessions inactive over 14 days.
