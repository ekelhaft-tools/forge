---
description: Record a FORGE abort while preserving work
argument-hint: '<session-id>'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Show phase and task counts, ask for a reason and confirm intent. Use forge abort SESSION --by ACTOR --reason REASON. Preserve work by default. Require separate confirmation of exact registered paths for cleanup; never delete branches without showing affected commits and obtaining the repository's second confirmation.
