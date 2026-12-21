---
description: List, read and edit FORGE session Markdown
argument-hint: '<list|show|add|update|remove> <session-id> [name]'
disable-model-invocation: true
---

Input: `$ARGUMENTS`. Load forge-workflow. Follow .forge/workflows/README.md when present. Use .forge/sessions/<id>/ and preserve user decisions. Ask for any required missing input. The CLI is optional; use FORGE_BIN or `forge` on PATH if installed. Preview first; never overwrite existing work or invent authorization.

Use forge artifact list SESSION --json or forge artifact show SESSION NAME --json. Preview add or update with --file FILE, or remove with no file. Review the diff and ask before replacing or deleting work. For authorized changes add --apply, and for updates and removals pass --digest CURRENT from show. Use validate for generated validation.md, execute for status.md and abort for aborted.md. Report stale validation and never invent approvals.
