---
description: Audit a FORGE session against its baseline
argument-hint: '<session-id>'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Run forge diff SESSION --json. Read-only. Report the baseline, counts, per-task changes, scope leaks and missed promises. If no baseline is recorded, stop. Do not guess one.
