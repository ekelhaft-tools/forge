# FORGE manual

New to FORGE? Start with the [field guide](https://forge.ekelhaft.tools/docs/).
This manual is the complete reference.

A local Rust CLI for handing work between people and agents in Git. One binary,
one repository, no service. Git is the only runtime dependency. Build with
Rust 1.95+ and Cargo:

```sh
cargo build --locked --release
F="$PWD/target/release/forge"
"$F" --help
```

Use the explicit path if a previous `forge` wrapper is installed. All commands
accept `-C <checkout>` and `--json`. Command failures return a nonzero exit
code; JSON execution errors contain `error`. CLI usage errors go to stderr.

The [static landing page](../site/index.html), [agent install guide](../site/ai-install.txt),
[changelog](../site/changes.txt) and [update guide](../site/update.txt) are
release templates. See [building and checking a release](release.md)
for the Linux, macOS and Windows matrix and local web preview.

## Contents

- [Relative paths](#relative-paths)
- [Check an update](#check-an-update)
- [Install harness adapters](#install-harness-adapters)
- [Run a Markdown session](#run-a-markdown-session)
- [Get oriented](#get-oriented)
- [Migrate a legacy session](#migrate-a-legacy-session)
- [Edit a native draft](#edit-a-native-draft)
- [Execute an approved session inside your harness](#execute-an-approved-session-inside-your-harness)
- [Project constitution](#project-constitution)
- [Plugins](#plugins)
- [Secret scan](#secret-scan)
- [Cross-family review](#cross-family-review)
- [Run a native session manually](#run-a-native-session-manually)
- [Recursive orchestration](#recursive-orchestration)
- [Managed execution](#managed-execution)
- [Local diagnostics](#local-diagnostics)

## Relative paths

A relative path in an option starts at the current directory, also with
`-C`. This covers `--file`, `--reply`, `--config`, `--prices` and `--repo`.
Two commands differ:

| Option | Starts at |
| --- | --- |
| `verify --receipt-file` | the root of the checkout, also from a subdirectory |
| `update check --guide` and `--candidate` | the directory given by `-C` |

An absolute path means the same everywhere.

## Check an update

Save `/update.txt` from the trusted release site locally. Run the **installed**
FORGE 0.2+ executable by absolute path, even outside a Git repo:

```sh
"$F" update check --guide update.txt --json
# Download the reported URL separately, retaining the release filename.
"$F" update check --guide update.txt --candidate "$FILE" --json
```

FORGE compares numeric versions, checks the revision and release directory,
selects the running platform and hashes the installed file. Status is `current`,
`same_version_mismatch` (inspect a local build) or `update_available`. When
FORGE runs through a symbolic link, as package managers set one up, it hashes
the file behind the link. The candidate must be a regular file. A
downgrade, ambiguous checksums, wrong filename or candidate hash mismatch
fails. Require `candidate_verified: true` before using the download. With no
candidate this field is `null`. The command runs offline, never executes the
download and writes nothing. SHA-256 checks integrity against the supplied
guide; it cannot authenticate that guide. For a first install, a 0.1 upgrade
or an architecture change, use the system checksum tool per the guide.

## Install harness adapters

```sh
export FORGE_BIN="$F"
"$F" install --dry-run --json                 # discover existing adapters
"$F" install opencode claude codex --dry-run
"$F" install opencode claude codex
"$F" install opencode,claude,codex --check
"$F" install --global --all --dry-run
```

By default `install` adds the [forge-workflow skill](../adapters/forge-workflow.md)
at the Git project root. `--global` instead targets the current user, works
outside Git and binds the invoked executable's absolute path. Project copies
use `forge` on `PATH`. `FORGE_BIN` takes precedence in both cases. This installs
the adapters only; it does not replace a binary or edit host configuration.
Besides the phases of a session, the skill points the agent to `inbox`,
`overlaps`, `pause`, `resume`, `release` and `doctor`.

### Optional ticket setup

```sh
"$F" install --global opencode --tickets --dry-run
"$F" install --global opencode --tickets
"$F" install --global opencode --tickets --check
```

Ask your agent: **Use forge-tickets to set up my ticket system.** The
[portable adapter](../adapters/forge-tickets.md) helps it discover a connector,
guide sign-in and check one ticket read-only. The harness owns credentials
and remote operations. FORGE checks local references and coverage offline.
Add `--tickets` to include this skill alongside the workflow skill on any
selected harness. Installing it alone does not connect an account. Markdown
plans need no ticket references, account or connector.

| Harness | Project directory | User directory | Execute an approved session |
| --- | --- | --- | --- |
| `opencode` | `.opencode` | `$XDG_CONFIG_HOME/opencode` (default `~/.config/opencode`) | `/forge-execute SESSION` |
| `claude` | `.claude` | `~/.claude` | `/forge-execute SESSION` |
| `codex` | `.agents` | `~/.agents` | `$forge-execute SESSION` |
| `cursor` | `.cursor` | `~/.cursor` | `/forge-execute SESSION` |
| `gemini` | `.gemini` | `~/.gemini` | `/forge-execute SESSION` |
| `antigravity` (alias `agy`) | `.agents` | `~/.gemini/config` | `/forge-execute SESSION` |
| `copilot` | `.github` | `~/.copilot` | `/forge-execute SESSION` |
| `kiro` | `.kiro` | `~/.kiro` | `/forge-execute SESSION` |

Every harness gets `skills/forge-workflow/SKILL.md` and the same eleven
entries: `forge-brainstorm`, `forge-research`, `forge-plan`, `forge-validate`,
`forge-execute`, `forge-context`, `forge-artifact`, `forge-checks`, `forge-status`,
`forge-diff` and `forge-abort`. That makes twelve files, and fourteen for
Codex, which gets two policy files as well; `--tickets` adds one more.
Use the native entry style above for `forge-context SESSION [TASK]`. It reads
the compact context and checks live readiness without editing the checkout. Harnesses
can discover each other's skill directories. `--all` selects all eight.
`forge-execute` and `forge-abort` change state or discard work, so only the
user starts them. Claude Code commands carry `disable-model-invocation: true`.
The skills for Cursor, Copilot and Antigravity carry the same key, and Codex
gets `skills/forge-execute/agents/openai.yaml` and its `forge-abort`
counterpart with `allow_implicit_invocation: false`. Kiro documents no such
switch, so its skill descriptions say to run only when the user asks. A
changed policy file takes the template reply, not a merge.
`--dry-run` reports `missing`, `current`, `adapted` or `conflict` for each
file. `--check` accepts stock and reviewed
adapted files and exits nonzero on missing or conflicting files. Symlinks
and non-regular files block installation.

Antigravity CLI (`agy`) replaced Gemini CLI for free, Google AI Pro and
Ultra accounts on 2026-06-18. Its custom slash commands are skills, each
offered as `/<skill-name>`. In a project it reads `.agents/skills/`, the directory Codex
uses, so FORGE writes each shared file once and reports it under `codex`
when both are selected or discovered. For the user it reads
`~/.gemini/config/skills/`, which the Antigravity App and IDE share. Keep
`gemini` for Gemini CLI on an enterprise licence or a paid API key. The
Antigravity CLI gives Gemini CLI's `~/.gemini/skills/` the highest priority,
so keep both user installs current: `forge install gemini,antigravity --global`.

### Upgrade existing harness adapters

With no harness names, `forge install` selects only harnesses with existing
FORGE adapters in the chosen scope. It needs no project-specific config,
session or remote. For a first install, name the harnesses or use `--all`.
Keep `--tickets` explicit for optional ticket adapter upgrades.
OpenCode's legacy `command/forge-*.md` and flat `skills/forge-workflow.md`
or `skills/forge-tickets.md` are upgraded in place. If two files define the
same entry, resolve the duplicate before installing. Unrelated commands
and custom paths outside the catalog are left alone.

Copilot project installations use `.github/skills/forge-<phase>/SKILL.md`.
When upgrading an older project, each matching `.github/prompts/forge-<phase>.prompt.md`
appears as `legacy_prompt` on the destination skill. Read both the old prompt
and any existing skill. Reply using the **skill path** and merge local rules
from both. Use the skill's native header, not the prompt's `agent` field.
Review `changes[].retire_prompt`: applying the reply removes that specific
prompt only after verifying the published skill and the old prompt's digest.
Both paths are bound to the preview. Other prompts are left alone.

Use the latest verified binary, including when the executable is already
current. On different local files `install` asks the **calling LLM** to
migrate the selected adapters. No adapters are written while waiting.
`--dry-run --json` returns `status: waiting` with a `migration` request;
plain install and `--check` return the same request with a nonzero exit.

```sh
"$F" install opencode --dry-run --json
# The current harness reads each conflict and prepares one reply.
"$F" install opencode --reply reply.json --dry-run --json
"$F" install opencode --reply reply.json --json
"$F" install opencode --check --json
```

Keep the same checkout, harnesses, `--global` and `--tickets` selection.
Compare each conflicting path with `migration.templates[template_digest]`.
Return one resolution per conflict via `--reply FILE` or `--reply -`
(stdin, 4 MiB max). Use `template` for an obsolete stock file or `merge`
for local rules and native routing. Include just the additions:

```json
{
  "request_id": "<migration.request_id>",
  "files": [
    {"path":"<absolute path from adapters>","result":"template"},
    {"path":"<another path>","result":"merge","frontmatter":"agent: dispatcher","instructions":"Follow the repository review gate."}
  ]
}
```

FORGE renders the current prompt, preserving the native argument syntax.
`frontmatter` is optional, one additional `key: value` per line in Markdown.
Alternatively `"preserve_metadata": true` retains an existing, reviewed
Markdown header (including nested settings) or non-prompt TOML settings
while replacing the old prompt. Review that header for compatibility.
Gemini command additions go inside the TOML prompt. Missing files use stock
templates unless explicitly included in a migration. `changes` previews the
resolved contents. The request binds the release, scope, paths, local bytes
and templates. A stale, incomplete or out-of-scope reply fails before writing.
Publication is atomic per file. Merged adapters carry a BLAKE3 comment binding
their contents to the template. A change on either side reopens the handoff.
Git checkout line endings (LF or CRLF) are equivalent for this check.
This is separate from `forge migrate`, which imports session plans.

## Run a Markdown session

The harness owns the conversation, planning, implementation and independent
review. Follow the repository's `.forge/workflows/README.md` and templates
when present. The CLI records the results in `.forge/sessions/<id>/` on
`forge/<id>/session`. Preview artifact commands without `--apply`.

```sh
BASE=$(git rev-parse HEAD)
"$F" brainstorm demo --file "$OPTIONS" --apply --json
# Continue in the returned dispatcher. Commit each reviewed artifact there.
# Ask the user to select a direction before research.
"$F" research demo --file "$FINDINGS" --apply --json
"$F" plan demo --file "$PLAN" --apply --json
"$F" validate demo --apply --json
# Inspect validation.md, commit the artifacts, obtain explicit approval.
"$F" approve demo --base "$BASE" --digest "$DIGEST" --by owner
# Commit the approval event before dispatch.
"$F" execute demo --recursive --json
"$F" execute demo --recursive --by worker --apply --json
```

`brainstorm.md` needs `## Options`. `research.md` records `## Chosen direction`
and `## Code map`. For small work `brainstorm.md` may carry both sections
itself once the human has chosen; `research.md` is then optional and
implement packets point to `brainstorm.md`. An empty `research.md` still
counts as present and fails preparation; committing one after validation
makes the report stale. See the
[workflow skill](../adapters/forge-workflow.md) for the task and batch schema.
`validate` reports findings even on invalid plans:
inspect `verdict`, not just the exit code. Only `--apply` records the report.
Replacing it requires the previous `--replace VALIDATION_DIGEST`. Approval
pins the exact inputs and report, including plan SHA-256. Errors stop work.
Tasks of one parallel batch must not share a file, and none may own a path
inside another one's path: `foo` and `foo/bar` are a `parallel_conflict`.
Write the full commit ID for `--base` in lowercase, as Git prints it.
Use `--ack-warnings` only after human acknowledgment, `--gate-receipt REF`
for reviewed entry prerequisites and `--single-branch` for Mode B.

`validate` also weighs each session against the repository budget in a
committed `.forge/budget.toml`. Without the file these defaults apply, and
keys left out of it keep them:

```toml
plan_bytes = 65536    # size of plan.md
checks_bytes = 32768  # size of checks.md
tasks = 15            # tasks in plan.md
checks = 20           # executable fences in checks.md
plugin_bytes = 16384  # provider notes per packet, not checked by validate
```

`plugin_bytes` caps the [provider notes](#plugins) in each execute packet
and handoff row when it is built. `validate` cannot weigh notes that do
not exist yet, so this limit never yields a warning. FORGE releases
without plugins reject the key and report the whole file as invalid.

`0` disables a limit. Every excess is a `budget` warning, so approval needs
`--ack-warnings`; an unreadable or invalid file yields one warning and the
defaults. A `checks.md` that cannot be parsed yields a `checks` warning
whatever the budget. Only the file committed at the dispatcher head counts,
and no plan task can own it. Commit it on the base before the session
starts: approval rejects changes outside session artifacts between base
and dispatcher head. Prefer smaller plans or delegated child sessions to
acknowledging a heavy plan. Records above 2 MiB stay rejected regardless
of the budget.

A task may add `- **Effort**: mechanical` or `judgement`. FORGE carries the
hint in handoff rows and execute packets and never acts on it. A
`- **Review**: cross-family` line between the plan title and the first
section switches on [cross-family review](#cross-family-review) for this
plan. Both fields count only in this exact list form; another value or two
contradicting lines are validation errors.

The dispatcher updates `status.md` and only the task status fields in
`plan.md`. `diff demo` audits the cumulative changes against the recorded
baseline. `abort demo --by owner --reason TEXT` records `aborted.md` and
preserves work. Commit manual control records before resuming execution.

### Manage Markdown artifacts

`forge artifact` (short form: `forge md`) works on one session's `.md`
files. Use the filename or omit `.md`. Read the working copy from the
matching dispatcher or task checkout; from other branches read the
committed dispatcher revision. `list` returns names, sizes and BLAKE3
digests. `show` includes the full content.

```sh
"$F" artifact list demo --json
"$F" artifact show demo research.md --json
"$F" artifact add demo checks.md --file ./checks.md
"$F" artifact add demo checks.md --file ./checks.md --apply
"$F" artifact update demo research --file ./revised.md --json
"$F" artifact update demo research --file ./revised.md --digest "$CURRENT" --apply
"$F" artifact remove demo bench-notes.md --json
"$F" artifact remove demo bench-notes.md --digest "$NOTES_DIGEST" --apply
```

`create`, `read` and `delete` alias `add`, `show` and `remove`. `--file -`
reads UTF-8 from stdin. Preview the diff first. Updates and removals require
the current file's digest on apply. Removal requires the committed version
with no staged or local edits. No operation stages or commits the result.

- `brainstorm`, `research` and `plan` use the same creation rules as the
  phase commands. Edit drafts before approval and remove dependent documents
  first, in reverse order. Preserve human decisions.
- Extra files such as `checks.md` and `bench-notes.md` are pinned in
  `validation.md` by content. Updating any validated input leaves the report
  intact and marks it stale. Revalidate before requesting approval.
- `artifact add demo validation` and `artifact update demo validation`
  generate a fresh report without `--file`. To replace it, use the digest
  from `artifact show demo validation` or `validate`'s `validation_digest`.
  An unapproved, committed report can be removed explicitly.
- After approval, an active implementer can edit only declared supplementary
  files in the assigned checkout. Approval freezes the preparation and
  verdict. Inspect `status.md` and `aborted.md` using `show`; the dispatcher
  generates these from execution and abort events.

## Get oriented

```sh
"$F" doctor --json
"$F" next --json
"$F" overlaps --json
"$F" analytics --json
"$F" -C ../player context playback
"$F" -C ../player context playback --task T2
"$F" -C ../player validate playback --json
"$F" -C ../player status --json
"$F" -C ../player worktrees --json
```

`status` inventories local `forge/<session>/session` branches by commit, even
when their directories are absent from this checkout. `status <session>` shows
the whole plan. `context` defaults to the current session and, on a
`forge/<session>/task/<id>` branch, the current task. Pass a session explicitly
to see its overview. Open work comes first. `--limit` accepts 1–64 tasks
(default 8). The compact JSON budget is 12 KiB, dropping whole rows with an
omitted count. A single record too large for context requires `status <session>
--json`. Use `--task` for file scope, dependencies and checks.

For repeated queries, keep the `cursor` from `context --json` and send it back
with `--since <cursor>`. An identical view returns `unchanged`. The cursor
binds the full session ref map, query, source, plan and event tip. A change to
another session may change incoming references, so it invalidates the cursor.
There is no cache file. Task branch commits, dirty code and uncommitted changes
in *other* checkouts are outside the view. Use `diff` for a claimed task.

On the matching native dispatcher branch, named queries include working-tree
plan and event files. Everywhere else they read the dispatcher commit. Commit
the workflow records before handing off to another checkout.

`next [SESSION] [--task ID]` checks live branches, the dispatcher and task
checkouts. Its JSON has `action`, `blockers`, `parallel` and task records
with scope, claim base, current head, submission, review and missing passes.
Commit pending dispatcher records before handing off. `next` infers the
task on its branch; specify a session when several are available outside
FORGE branches. `handoff SESSION TASK [--role implementer|reviewer] --json`
returns one complete packet. A requested role fails if it cannot act.
`reconcile [SESSION]` diagnoses missing, dirty, divergent or unowned work
without changing it. `doctor` checks identity and registration; inspect `ok`
and `issues` in diagnostics, not only the process exit code.

`analytics [SESSION]` reads committed dispatcher snapshots. It separates
Markdown status counts from native event history. The longest chain counts
tasks. Peak claims is the highest simultaneous open claim count within a
single session. Retries and failed verifications count even after a later
pass. FORGE never estimates tokens, keeps no clocks or telemetry and makes
no external calls: it shows token usage only where a harness reported it
and says "not reported" otherwise.
`report [SESSION]` renders Markdown for a PR, or structured data plus the
Markdown with `--json`. It does not publish anything.

### What waits on you

```sh
"$F" inbox
"$F" inbox --json
"$F" inbox --repo ../player --only
```

```text
approve · player/playback · 2026-03-02 · validated plan awaits approval
  forge validate playback
resolve · player/seek · 2026-03-01 · finished; conflicts with origin/main in 2 files: src/seek.rs
  forge overlaps seek
integrate · player/loops · 2026-03-05 · finished; not in origin/main
  forge overlaps loops
handoff · shop/checkout · 2026-03-04 · complete; open the pull request
  forge report checkout
4 waiting · 2 repositories
```

`inbox` lists, across your local repositories, every session or task that
needs a decision or an action from a person. Run each printed `forge …`
line inside that repository; `--json` carries its `checkout` path and
`args`. Run a `plugin` item's line in a repository the provider applies
to, one whose root commit is among the item's `repos`: elsewhere
`plugins --check` skips the provider and its item stays. For the status
file item, any repository that a provider applies to will do.

Repositories come from three places:

- every namespace under `~/.forge/worktrees` with a `.forge-repository.md`
  marker, which FORGE writes when it places a dispatcher. A marker that cannot
  be read, or names another repo id than its directory, lists the namespace
  as `error`. Directories without a marker are counted in `skipped.unmarked`;
- the checkout given by `-C` (default: the current directory), when it is
  inside Git;
- each `--repo PATH`. A path that is not a Git checkout fails the command.

`--only` skips the namespaces. Checkouts that share a Git common directory
count once, so a linked worktree and its primary checkout are one repository.
Text output names a repository by its repo id, else by its primary checkout's
directory name, and prints no absolute paths. A repository is `ok`, `missing`
(the recorded primary checkout is gone), `moved` (another repository lives
there now) or `error` (see its `error` field); only `ok` repositories are read.

| Kind | Asks you to | Inspect with |
| ---- | ----------- | ------------ |
| `approve` | approve a validated plan or a published native plan | `validate SESSION`, `status SESSION` |
| `acknowledge_warnings` | read the warnings, then approve with `--ack-warnings` | `validate SESSION` |
| `choose_direction` | pick an option from the committed brainstorm | `artifact show SESSION brainstorm` |
| `resolve` | clear a hold, blocker, failed validation or unreadable session, or an uncommitted or unreadable dispatcher checkout; bring a finished branch up to date where it conflicts with the integration target or shares no history with it; or find out why a branch cannot be compared with it | `next SESSION`, `status SESSION`, `validate SESSION`, `overlaps SESSION` |
| `resume` | resume a paused session | `status SESSION` |
| `revalidate` | validate again after the plan changed | `validate SESSION` |
| `changes_requested` | follow up on changes a reviewer requested for a task | `context SESSION --task ID` |
| `integrate` | integrate reviewed and verified work of a native session, or merge a finished session branch that is not in the integration target | `next SESSION --task ID`, `overlaps SESSION` |
| `handoff` | open the pull request of a complete Markdown session, or hand off and archive a native one | `report SESSION` |
| `plugin` | fix a failing context provider, a malformed plugin registry or an unreadable provider status file; local, tied to no repository (see [Plugins](#plugins)) | `plugins`, `plugins --check` |

Items are ordered by this table, then by the oldest dispatcher commit;
`plugin` items, which have none, by provider name. Work that waits on an
agent is not listed: research, an unvalidated plan, a native draft, and
claimed, submitted or delegated tasks. Aborted sessions are not listed
either. Historical records (legacy plans, unbound validation reports that
`validate --apply` did not write, legacy executing or merged sessions)
only add to the repository's `historical` count once their branch is in
the integration target or shares no history with it. A Markdown session
whose pull request handoff is recorded gets no `handoff` item, since
execution archives it; a hold, blocker or uncommitted dispatcher change
still shows as `resolve`.

A finished session is one whose work is done: phase `complete` or `archived`,
a Markdown status of complete or merged, or every task `done`, `aborted`,
`dropped` or `skipped` with at least one `done`. When a finished session's
branch is not in the integration target, `inbox` lists it as `integrate`, or
as `resolve` when merging it into the target would conflict; the reason names
the first conflicting file, and `builds on SESSION` when the branch contains
another session branch that is not in the target either, as a stacked pull
request does. Integrate that one first, or compare with it via
`overlaps SESSION --into forge/BASE/session`. This holds for legacy Markdown sessions too,
archived ones included: a pull request may still be open. A legacy session
with open tasks whose branch is not in the target, but shares history with
it, is open work: it is not historical and gets the dispatcher check, and
`overlaps` shows its conflicts. A branch that was squash-merged and then
changed again on the target cannot be told apart from new work: delete such a
branch once you know its work landed.

A branch that shares no commit with the target, as session branches do after
the target's history was rewritten or when they start from an orphan commit,
cannot be merged: Git refuses unrelated histories, so no pull request can
land it either. Such a branch of a historical or archived session, running
legacy sessions included, raises no item: these are records, and the
session's work landed another way or not at all. A finished session that is
still open, such as a complete Markdown session whose handoff is recorded,
is listed as `resolve` with `no shared history with TARGET`: rebase its
branch onto the target, or archive the session once its work landed another
way. `overlaps` names every such branch. Any other failed comparison is
listed as `resolve` with `cannot compare with TARGET`, whatever the phase;
`overlaps SESSION` shows Git's message.

The integration target is the remote default branch (`origin/HEAD`), else
`origin/main`, `origin/master`, `main` or `master`, as the refs stand after
your last fetch. Work merged into the local branch of the same name but not
pushed yet counts as integrated. A branch counts as integrated when the target
contains it, or when merging it would change nothing but its own
`.forge/sessions/SESSION/` records, as after a squash merge or a later status
commit. Each repository reports its target as `into` (null when there is
none, which keeps the behaviour of FORGE 0.4.0) and, as `remote_only`, the
number of `forge/<session>/session` branches that exist only as
remote-tracking refs: they are not read, and text output says so. Create a
local branch to include one.

`inbox` reads committed `forge/<session>/session` refs, as `status` does
(`"scope":"local_committed_refs"`). Its one live check asks whether an
open session's registered dispatcher checkout has uncommitted changes.
Task checkouts are never opened. It also reads `~/.forge/plugins.toml`
and, when that lists providers, `~/.forge/plugins/status.json`. Dates are
committer dates, or a provider's last call for `plugin` items; there is no
clock, so the same refs and plugin files give the same output. The command
is read-only: it takes no lock, writes no file, refreshes no Git index and
makes no network call. Probe merges run with `git merge-tree` in a
temporary object store: the repository gains no refs and no objects,
though Git may refresh the timestamp of an object it already has. It exits
0 whenever it runs, with or without items and with unavailable
repositories; only a command error such as a non-Git `--repo` fails. A
linked worktree of a bare repository is read like any other checkout.
A bare repository has no checkout of its own, so one of its linked worktrees
is the primary checkout: the one that the namespace marker names, or the first
one outside `~/.forge/worktrees` while there is no marker.

### Token usage and cost

A harness may add `model` and `usage` to any execute reply (see Request
protocol 1). FORGE validates both and stores them on the event the reply
produces: `Submitted`, `Verified`, `Reviewed`, `Delegated` or `HandedOff`.
Events are committed, so the figures become part of the session history
and travel with its branch: anyone who can read the branch can read them.
A harness working on a public repository can leave the fields out. FORGE
releases without this feature cannot replay sessions that contain them.

`analytics` adds a `usage` object. Input, output, cache read and cache
write tokens stay apart and are never combined into one total or ranking:
each kind has its own sum, report count and ranking of the largest replies
(`top`) and tasks (`tasks`, with attempts, retries, reviews and
verifications). `shares` gives each kind's percentage of all tokens in the
replies that reported all four kinds. The text output has the same
percentages behind each sum and says how many replies they cover, as in
`31.5 % of 4 complete`; the sum itself counts every reply.
`models` compares replies, tokens, costs, submissions, first-pass
approvals, change requests, failed checks and completed tasks per model;
`per_completed_task` averages each figure over the implementation replies
of completed submissions that reported it, with the number of reports;
earlier retries, reviews and verifications are not part of it. Each `top`
and `tasks` list holds at most five entries and `models` at most twenty,
by number of replies; `omitted` counts the rest. A token sum beyond the
64-bit range is written as a decimal string. A missing token figure stays
`null` or "not reported", never zero, and a cost list without entries is
empty. Without any report the text output says `Usage: not reported`.

Costs come from the harness (`usage.cost`) or from a local price list in
TOML, priced per million tokens:

```toml
currency = "USD"
[models.example-model-a]
input = "1.00"
output = "4.00"
cache_read = "0.10"
cache_write = "1.25"
```

`analytics [SESSION] [--recursive] --prices FILE` prices each reply whose
model and every reported token kind have a price, rounded once per reply,
and counts replies with token figures it cannot price as `unpriced`. A
reported count of zero costs nothing and needs no price. FORGE ships no
prices and fetches none.
A cost ranking appears only when every reply with usage has a cost in a
single currency; it takes the reported cost and, where none was reported,
the priced one. Amounts are decimal strings; currencies are not converted.

### Historical sessions

Discovery of an existing `plan.md` grants no execution rights.
The historical importer accepts plain and bold task fields, named
IDs, qualified categories, annotated paths and batch tables. Ambiguous scope
is flagged. `no_plan` and `incompatible` are explicit inventory states. The
last status heading is a **pointer** into the committed `status.md`; the
referencing sessions are textual matches in other plans. Neither confers
approval. Inspect the relevant section at the reported revision before acting:

```sh
git -C ../player show "$REV":.forge/sessions/playback/status.md
```

Worktree roles come from Git's registration and branch spelling. `orphan_task`
means the local dispatcher ref was absent. `archived_path`, `locked` and
`prunable` are independent hints. No checkout is cleaned up or moved.

### Overlapping sessions

```sh
"$F" overlaps --json
"$F" -C ../player overlaps playback --json
"$F" -C ../player overlaps playback --task T2 --json
"$F" overlaps --into origin/release
```

`overlaps [SESSION] [--task ID]` compares the declared scope of open work
across all local `forge/<session>/session` refs, offline and without writing.
Two tasks of different sessions overlap when an owned path equals the other
or is its directory prefix, the rule that also blocks claims. Every
overlapping path pair is listed. Tasks of one session are not compared, nor
a delegated task with its child sessions: plan validation and inherited
scope govern them. Nor is a pending task that depends on the delegated one,
directly or through others, because it starts only after the child. Archived, aborted, complete and merged sessions are
skipped, as are `done`, `aborted`, `dropped` and `skipped` tasks. Sessions
without a plan appear under `unscoped`, unreadable ones under `incompatible`.

Each side has `status`, `reserved` (an owner holds the paths until
integration, so a claim on the other side waits) and `exact` (false when a
legacy `Files` field was annotated). `waiting` lists `submitted` and
`approved` tasks oldest first, with `since`, `age_seconds` at `as_of` and
their number of overlaps. `since` is the committer date of the dispatcher
commit that recorded the current submission: uncommitted events are
invisible, rewritten dispatcher history resets it, and an undatable entry
keeps a null age. `SESSION` limits pairs and waiting work to that session
and puts it on the left; `--task` narrows further. Owned paths are a
forecast; `diff` shows what a task actually changed.

```text
Not in origin/main @ e438e4c3: 5 branches · 1 conflicts with it · 1 colliding pair · 51 integrated
conflict seek (executing, finished) · 2 files: src/seek.rs, README.md
ready to integrate: loops, sync (on waveform)
in progress: waveform
loops then sync · 1 file: src/deck.rs
pairs compare only finished branches that merge cleanly; not compared: scrubber, seek, waveform
no shared history with origin/main: scrubber
```

`integration` probes every session branch that was not aborted, in any
phase, against the integration target `inbox` uses, or `--into REF`. It
counts the branches already `integrated` and lists the rest in `branches`,
each with `phase`, `finished`, `on` and `state`: `clean`; `conflict` with
the conflicting `files`; `unrelated` when the branch shares no commit with
the target, so Git refuses to merge it, as after a history rewrite; or
`error` with Git's message when the probe failed. Text output names
unrelated branches on one line, `no shared history with TARGET`, and each
failed probe on a line of its own. `on` names the nearest other branches in
this list that the branch contains, so a stacked branch shows what must land
before it; a conflict it inherits from them shows on both. `pairs` lists two
finished, clean branches where the second conflicts once the first has
landed on the target, with the conflicting `files`; branches that touch no
common path are not merged at all. A branch that already conflicts with the
target, shares no history with it or could not be probed is not paired:
bring it up to date first, and its pairs follow. A branch in progress is not
paired either, so zero colliding pairs is no promise for running work.
`unpaired` names the sessions left out for either reason, also in text output.
A pair whose probe fails is listed with its `error`, no `files`, and does not
count as colliding. No failed probe fails the command. `SESSION` limits
branches and pairs to that session; `unpaired` then names what it was not
compared with, or only the session itself when it is not paired. The probe uses
committed refs as they stand, without a fetch; merges run in a temporary object
store as for `inbox`. `remote_only` counts session branches that exist only as
remote-tracking refs. `integration` is null when no target is found.

## Migrate a legacy session

```sh
"$F" migrate --all --json                 # Local dispatcher branches
"$F" migrate --all --from HEAD --json     # One committed .forge/sessions tree
"$F" migrate demo --to demo-v2            # Read-only preview with draft TOML
```

Use `--from <ref>` for sessions stored directly on a shared branch. Only
immediate subdirectories of `.forge/sessions/` count; files such as `.gitkeep`
are ignored. Invalid directory names are still reported. Omit `--from`
to read `forge/<source>/session`. `--all` is an inventory only. A single
preview shows the full source commit, proposed file mappings and draft.
`--dry-run` is the default. To write, choose a new dispatcher and use the
preview's full commit ID as `REV`:

```sh
"$F" migrate demo --to demo-v2 --revision "$REV" --apply \
  --worktree "$(dirname "$PWD")/demo-v2"
"$F" -C "$(dirname "$PWD")/demo-v2" validate demo-v2
```

Repeat `--from` on apply if used for the preview. `--revision` rejects a
stale preview. `--worktree` creates a new checkout from that source commit.
Without it, run `--apply` on a fresh `forge/<target>/session` branch containing
the source commit. The target defaults to `<source>-v2`. The only new workflow
record is an **unpublished draft**; follow the native flow from `validate`.

If the source requires an external handoff, specify the same `--hold` on
preview and apply, for example `--hold "Wait for the reviewed service API"`.
FORGE does not infer prerequisites from prose. `--revision` pins the source
commit, not your choice of options.

- `draftable`: pending work becomes native tasks. Open dependencies are kept.
  `[migration]` records the source ID, commit, Markdown BLAKE3, normalized
  statuses, batches and dependencies on previously completed work. Check those
  integrations and any prose gates against the source before publishing.
- `blocked`: active, failed, deferred or blocked tasks need an explicit
  `--requeue` to start as pending. This does not release a source claim.
  Annotated open scopes and dependencies on skipped, aborted or dropped work
  require manual planning even with `--requeue`.
- `history_only`: no open tasks. The original stays queryable. No completed
  task, receipt, approval or owner is synthesized in the new session.
- `native`, `no_plan`, `incompatible`: nothing to convert. The inventory
  reports parse or validation errors, including unstructured checklists,
  unsafe paths and unsupported categories, without guessing permissions.

Replace the draft's suggested `checks` with the project's required check names.
Legacy `test:unit`,
`test:integration` and `test:e2e` map to `test`, `wiring` to `implementation`.
Session-owned Markdown outputs are proposed under `docs/forge/<target>/`
because `.forge/` is reserved. The command maps paths, not file contents.
Source branches, existing worktrees and uncommitted source edits stay intact.

## Edit a native draft

`session add demo` and `plan add demo` preview a draft. From another clean
branch, `--apply` creates a dedicated `forge/demo/session` worktree for a
fresh session. Use the returned absolute `dispatcher` for subsequent edits.
On the matching dispatcher `init` creates the starter immediately. Draft
edits below preview by default.

```sh
"$F" plan add demo --title "Playback"
"$F" plan add demo --title "Playback" --apply --json
# Change to the reported dispatcher directory.
"$F" plan show demo --json
"$F" task list demo
"$F" task show demo T1 --json
"$F" task update demo T1 --title "Describe playback" --json
# Inspect diff; copy digest (the current digest, not next_digest).
"$F" task update demo T1 --title "Describe playback" --apply --digest "$DIGEST"
```

For an existing draft, repeat the preview arguments with `--apply --digest`
and the current digest. Refresh it after every change, including comments.
The CLI validates the whole candidate before replacing the file. It does
not stage or commit the change. More previews:

```sh
"$F" plan update demo --hold "Confirm player API"
"$F" plan update demo --clear-hold
"$F" task add demo T2 --title "Playback test" --kind test \
  --owns tests/playback.rs --verify test --depends T1
"$F" task update demo T1 --owns README.md --owns docs/player.md
"$F" task update demo T2 --clear depends
"$F" task remove demo T2
"$F" plan remove demo
```

Repeat list flags to replace a list. Omitted fields keep their values.
`--clear` accepts `depends`, `issues`, `criteria`, `tests`, `brief` or
`effort`.
Task IDs are stable. Edits use `[[task]]` tables and preserve unrelated TOML
comments. Direct TOML edits are available for gates or coordinated changes
that cannot be expressed as individually valid steps. `remove` (alias
`delete`) never cascades: resolve references first and keep at least one task.
`plan remove` only removes a clean, committed, unpublished `plan.toml`.
Restore it with `git restore -- .forge/sessions/demo/plan.toml` before
committing the deletion. Session branches, status notes and worktrees remain.

`task add` and `task update` also set the handoff note, the paired tests and
the ticket coverage of a task:

```sh
"$F" task add demo T3 --title "Play audio" --kind implementation \
  --owns src/playback.rs --verify test --tests T2 \
  --brief "Keep the position when paused" --issues "github:org/repo#42"
# With T2 and T3 applied, enter the criterion in plan.toml by hand: in the
# top-level `criteria` and on T3. Then:
"$F" task update demo T2 --issues "github:org/repo#42" \
  --criteria "github:org/repo#42/C1"
```

- `--brief` is one line of at most 512 bytes for the implementer.
- `--tests` names the test tasks that cover an implementation task.
- `--issues` names the tickets a task works on. Once one task names an issue,
  every task needs one before publication.
- `--criteria` names acceptance criteria, each as `ISSUE/ID` with an issue of
  the same task. The plan must list the criterion in its top-level `criteria`,
  and a task must cover it. No flag writes that list, so a new criterion
  starts with the hand edit above. After that the flag gives it to other tasks.

[Contracts](#contracts) has the full rules.

`plan SESSION` still **publishes** the current draft. For a session named
like a subcommand, use `plan -- SESSION`. Publication freezes the plan even
before the event is committed. Read commands work from other checkouts
against the committed dispatcher snapshot. Use a successor for a new plan.

## Execute an approved session inside your harness

The current harness calls FORGE, reads the returned JSON and performs the
requested work. FORGE exits at every decision point. Model choice, agent
permissions and concurrent execution belong to the caller.

For TOML compatibility, validate the draft (`validate demo`), publish it
(`plan demo`), obtain explicit approval (`approve demo --by owner --digest
"$DIGEST"`) and commit the reviewed plan and events. Execute from any
checkout of this clone. Keep the actor and configuration consistent:

```sh
"$F" execute demo --recursive --parallel 8 --json
"$F" execute demo --recursive --parallel 8 --by worker --apply --json
# Deliver a response and advance to the next handoff.
"$F" execute demo --recursive --parallel 8 --by worker --apply --reply - --json < "$REPLY"
```

By default `execute` previews the first deterministic `next` operation and any
current `requests`. With `--apply`, it commits workflow records, creates
worktrees, submits owned edits, checks revisions, merges reviewed work into
the **session branch**, accepts verified children and archives completed
sessions. It retains worktrees. `--parallel` counts existing leaf claims
across the selected tree (1–64). In a Markdown session a submitted task makes
room for the next one, until a failed check or requested changes return it to
its implementer. The harness executes the offered batch.

Declared batches are barriers even when the dependency graph would permit
an earlier start. In Mode A, parallel tasks use separate worktrees and
sequential tasks run in order on the dispatcher. Mode B serializes every
batch there. Finish a parallel implementation wave before review. Legacy
TOML plans without batches use the DAG and disjoint ownership.

On `waiting`, route `requests` to the appropriate actors. On `blocked`, read
`blockers` and reconcile. `done` means the root is archived. Resume with
the same command, omitting any already consumed reply. Git is the checkpoint.
A sibling's commit preserves a task's request ID; a changed task revision
invalidates it. A request ID correlates replies, it does not authenticate them.

### Request protocol 1

`--reply FILE` or `--reply -` takes one JSON object or a nonempty array
of up to 64 independent task responses (4 MiB total). Include `request_id`
from the packet in **every** response. Send splits individually. Execution
cannot publish or approve a plan. FORGE rejects duplicate or stale IDs before processing a batch,
then revalidates and commits each response in request order. An interrupted
batch can be partially committed; resume by reading the outstanding requests.
The remaining fields are:

| Request | Response |
| --- | --- |
| `implement` | Edit only `owns` inside `worktree`, leave the edits uncommitted, then `{"result":"implemented"}`. Add `"family":"claude"` to report the implementer's model family. FORGE checks scope, commits and submits. |
| `implement` (untouched, recursive) | `{"result":"split","child":"parser","tasks":[...]}`. Use native task objects. The child inherits checks, ticket criteria and scope. Validate, publish, approve and commit the child separately before resuming. |
| `verify` | `{"result":"verified","outcome":"pass","receipt":"run-42"}` or `fail`, based on actual external evidence for the named check and revision. |
| `review` | Independently inspect `git diff BASE REVISION` in the packet's checkout. Return `{"result":"reviewed","decision":"approve","by":"peer","note":"Reviewed usage"}` or `changes`, optionally with `family`. The reviewer must differ from the owner. |
| `handoff` | Provide the actual default-branch PR or draft: `{"result":"handoff","by":"owner","pr":"https://example.org/project/pull/42"}`. Use `bypass` instead of `pr` only with the user's explicit reason. |
| `resolve` | Integration hit a merge conflict or a changed path and stopped before changing the dispatcher. Any other failure of Git, such as a version before 2.38, ends the command with its message. Inspect both pins, reconcile outside the loop and resume. A changed submission needs fresh checks and review. |

An `implemented`, `split`, `verified`, `reviewed` or `handoff` response may
also carry `model`, the model ID as the harness names it (one line), and
`usage` with what the harness measured for this work:
`{"input_tokens":12000,"output_tokens":800,"cache_read_tokens":40000,"cache_write_tokens":2000,"cost":{"amount":"0.42","currency":"USD"}}`.
Every member is optional, but `usage` needs at least one. Counts are
integers up to 10^12, `amount` is a decimal string with at most nine digits
on each side of the point and `currency` three capital letters. An unknown
member of `usage` or an invalid report rejects the whole batch before any
write. Omit what was not measured; never estimate.

Task packets add `effort` when the plan sets it and `review_policy:
"cross-family"` when the rule applies. Review packets add the submission's
`family` when it is known. Reviewer rows from `forge handoff` and
`forge next --json` carry the same `review_policy` and `family`.

### Executable `checks.md`

Keep the reproduction instructions, runnable code and expected results
together in `.forge/sessions/SESSION/checks.md`. Include it before
validation or declare it in a task's `Files` and submit it like any other
reviewed change. For example:

````markdown
## Verify the exported index

```bash
test -s index.json
```

```python
import json
from pathlib import Path
assert json.loads(Path("index.json").read_text())["version"] == 1
```
````

```sh
# Inspect the committed file and its numbered fences, without running code.
"$F" checks demo --json
# Check just the entry point when it loads helpers from the document itself.
"$F" checks demo --block 1 --json
"$F" checks demo --block 1 --apply --digest "$DIGEST" --json

# During execute: use the task's submitted revision and registered checkout.
"$F" checks demo --task T1 --json
"$F" checks demo --task T1 --apply --digest "$TASK_DIGEST" --json
```

`forge-checks` is available in every harness. Preview lists headings, lines,
languages and SHA-256 hashes. Review the exact Git blob at `revision` on
the project's designated host. Repeat the same selection with the preview
digest to run in a clean checkout. The digest binds the session, revision,
file, selection and optional verification request. A standalone run requires
that revision checked out. FORGE does not infer a remote host from prose.

Use top-level backtick or tilde fences with a plain language tag. Supported:
`bash`, `sh`, `python`/`python3`/`py` (Python 3), `javascript`/`js`/`node`,
`ruby` and `pwsh`/`powershell` (PowerShell Core). These interpreters are
needed only for selected languages. `text`, `json`, untagged and other
fences are counted but skipped. By default all executable fences run.
`--block 1,3` selects specific numbers in document order. Adjacent selected
fences with the same tag form one script, so variables and functions survive
intervening prose. Use a separate selection for alternative reproductions.

Scripts run with `REV` and `FORGE_REVISION` set to the pinned commit, plus
`FORGE_SESSION`, `FORGE_TASK` and `FORGE_CHECK=checks`. The first nonzero
script exit stops the run and returns a failing exit status. Inspect `runs`
and `outcome` even on failure. Under the Git common directory,
`forge-checks/<hash>.log` holds combined output and `<key>.json` holds the
manifest named by the receipt's `runs:` key. A dirty or moved checkout
invalidates the result. For a pending `verify` request named `checks`,
`--task` also returns a `reply` object. Send **only that object** to
`execute --reply -` after checking coverage. Standalone runs never advance
a session. Existing projects can still use external verification or hooks.

### Optional hooks

`--config` selects a trusted local TOML file. Replace the ticket connector
with your own or omit that line:

```toml
tickets = ["/opt/project/bin/ticket-sync"]

[checks]
docs = ["git", "grep", "-q", "Playback", "--", "README.md"]
test = ["cargo", "test", "--locked"]
```

- Each array is a program and literal arguments. Plans contain check names
  only. No shell expansion or automatic discovery. Paths to `--config` and
  `--reply` are relative to the invoking process. Use absolute program paths
  or programs on `PATH`.
- A configured check runs in the clean task checkout with `FORGE_SESSION`,
  `FORGE_TASK`, `FORGE_REVISION` and `FORGE_CHECK`. Exit zero passes. The
  receipt references BLAKE3 digests of the argv and combined output. Logs
  stay under the Git common directory at `forge-checks/<digest>.log`. The
  [secret scan](#secret-scan) lists its findings in a log as `log_findings`,
  at most 20, and the number of further ones as `log_findings_omitted`. A log
  that it cannot scan, such as a binary one, has the reason in
  `log_unscanned`. A failed check returns work for correction. Interrupted
  checks or changed checkouts cannot supply a passing result. Unmapped checks
  emit `verify`.
- For TOML sessions the optional **ticket connector** receives `protocol`, `session`, a stable
  `snapshot` digest, per-issue task records in `issues` and target states in
  `desired` (`pending`, `in_progress`, `blocked`, `done`) on stdin at a stop.
  It must apply snapshots idempotently and return zero on success. A failed
  sync can be retried by resuming. The connector owns tracker access.
- One applied run at a time per clone. The short workflow writer lock is
  released around checks so an operator can pause or abort.
  After interruption, resolve partial Git operations before resuming.

## Project constitution

A committed `.forge/constitution.md` lists principles that every plan
answers before approval. Each article is a `## ID: Title` section with an
identifier such as `C1`. An optional `- **Applies to**:` line limits an
article to path prefixes; without it the article covers every plan.

````markdown
# Constitution

## C1: Tests ship with code

Every change adds or updates a test.

## C2: The manual stays current

- **Applies to**: `docs/`, `README.md`

User-visible changes update the manual.
````

`constitution` shows the articles committed at HEAD with the file's
SHA-256 and fails on a malformed file. The file holds at most 32 KiB.

A Markdown plan answers in a `## Constitution check` section, one line for
each article that covers a path some task owns:

```markdown
## Constitution check

- C1: complies — T2 adds the regression test
- C2: not applicable — no user-visible change
```

An answer is `complies`, `not applicable` or `exception`, then ` — ` and a
reason; only `complies` may leave the reason out. `validate` reports with
code `constitution`: a missing section or answer, an unknown article and a
malformed file are errors; an exception is a warning, so approval needs
`--ack-warnings`. A section without a committed constitution is a warning.
FORGE never judges whether the work follows an article: the answers and
the human approval do.

`validate` pins the file as a `Constitution SHA-256:` line in
`validation.md` and reports it as `constitution` in JSON. A file added,
changed or removed after validation makes the report stale, and approval
is refused. Commit the file on the base before the session starts.

A native plan answers under `[constitution]` in `plan.toml`:

```toml
[constitution]
C1 = "complies — T2 adds the regression test"
C2 = "exception — the manual moves in the next release"
```

Publication is blocked while an article that covers the plan lacks a valid
answer. The approved plan digest covers exceptions. Like the review
mapping, a native plan reads the file at the dispatcher revision. FORGE
releases without the constitution cannot read a plan with this table. They
read Markdown plans, but do not check the answers.

Implement and review packets from `execute`, and implementer and reviewer
rows from `next` and `handoff`, carry the articles that cover the task's
owned paths as `constitution`: `id`, `title`, `text`, `applies` when the
article has a scope, and the plan's `answer`. When a row cannot read the file it carries
`constitution_error` instead; `execute` stops.

## Plugins

FORGE has two kinds of plugins, both programs on your machine. A plugin
command extends the CLI and runs only when you type it. A context provider
adds notes to the packets FORGE hands to implementers and reviewers; you
register it once and it runs without being typed. That sets two trust
standards: a command may come from `PATH`, while a provider needs an
absolute program path and a list of the repositories it may see. No
repository file and no environment variable registers a provider, so a
repository never decides what runs.

```sh
"$F" hello a --b                    # runs forge-hello a --b
"$F" plugins --json                 # commands on PATH, providers, root commits
"$F" plugins --check                # call each provider in scope once
"$F" plugins fingerprint note.json  # a note's fingerprint in this repository
```

`forge NAME [ARGS…]` runs `forge-NAME` with ARGS when no built-in command
is named NAME; built-in commands always win. NAME has lowercase letters,
digits and `-`, starts with a letter and has at most 64 bytes. FORGE
searches only the absolute entries of `PATH`, in order, and skips files
that are not executable. The plugin runs in the `-C` directory with stdio
inherited and the environment described below, and its exit code is
passed through; a plugin killed by a signal exits 1. Global options count
only before NAME: `forge --json hello x` sets `FORGE_JSON=1` and passes
`x`, while `forge hello --json x` passes `--json x` to the plugin and
leaves `FORGE_JSON` unset. `-C` behaves the same way. A name that is
neither, a misspelled built-in command included, fails with `no forge
command or plugin named NAME (forge-NAME not found on PATH)`; a name
outside the rule fails with `invalid command or plugin name`.

`forge plugins` shows the registry path, this repository's root commits,
each provider with its program, arguments, timeout, budget, whether the
program is executable, whether it applies here and its status, and every
`forge-*` executable on `PATH` with the absolute path that runs and whether
a built-in command shadows it. It only reads. `--check` calls each provider
in scope with a `check` request without tasks, reports its version or
error, lists the others as `skipped`, records each call's status and exits
1 when a check fails or the registry is malformed.

Providers are registered in `~/.forge/plugins.toml`, one `[context.NAME]`
table each. The file holds at most 64 KiB, and unknown keys are errors:

```toml
[context.notes]
command = ["/opt/forge-notes/bin/forge-notes", "context"]
repos = ["<root commit>"]
timeout = 10    # seconds, 1-60
budget = 8192   # bytes of notes per task, 256-65536
```

- `command` is the program as an absolute path, then literal arguments. No
  shell and no `PATH` lookup.
- `repos` lists root commits (40 or 64 lowercase hex digits). A provider
  runs for a repository only when one of its root commits is listed.
  Without `repos`, or with an empty list, it runs nowhere; there is no
  wildcard. A provider for private notes therefore never sees the tasks of
  a work repository, and the other way round.
- `timeout` defaults to 10 seconds; the call is killed after it.
- `budget` defaults to 8192 bytes of notes per task (see budgets below).

NAME is an identifier: ASCII letters, digits, `_` and `-`, starting with a
letter or digit, at most 96 bytes. `registry` is reserved for registry
errors. Provider names appear in committed
session records, so choose neutral ones such as `notes`, never the name of
a client or a private project.

A repository is identified by its root commits, `git rev-list
--max-parents=0 HEAD`, which `forge plugins` prints as `roots` for copying
into `repos`. They are the same in every clone on every machine. Forks
share them, so a provider registered for a project also sees its forks. A
shallow clone reports its shallow boundary as its root: it has a different
identity, and the providers of the full clone do not apply to it until it
is unshallowed. A repository without commits has no root commits, so no
provider applies.

FORGE sends protocol 1 requests on stdin. `command` is `execute`,
`handoff` or `check`; `role` is `implementer` or `reviewer`; `repo` is the
checkout, also the provider's working directory, and `head` its revision:

```json
{"protocol": 1, "command": "execute", "repo": "/abs/checkout",
 "head": "<revision>",
 "tasks": [{"session": "demo", "task": "T1", "role": "implementer",
            "owns": ["src/a.rs"]}]}
```

The provider answers on stdout with notes per `SESSION/TASK` key:

```json
{"protocol": 1, "version": "1.2.0",
 "tasks": {"demo/T1": [{"text": "parse errors carry the line"},
                       "a plain string is a note too"]}}
```

- `version` is required: 1-64 bytes without control characters. Every
  delivery records it.
- Each task maps to an array of notes, and a note is any JSON value. A task
  left out gets no notes.
- Unknown keys, a task key that was not requested and a task value that is
  not an array fail the whole answer.

The provider runs in the checkout with `FORGE_BIN` set to the running FORGE
executable. Of the inherited environment FORGE removes only `FORGE_JSON`
and the Git location variables `GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`
and `GIT_INDEX_FILE`, so Git finds the repository from the working
directory. Plugin commands get the same environment, with `FORGE_JSON=1`
under `--json`.

Standard output may hold 256 KiB, a transport limit and not a context
budget, and standard error 4 KiB. At the timeout FORGE kills the provider
process and reaps it. Only that direct child is killed: a process it
started keeps running, and one that keeps an output pipe open holds the
call until the timeout. A failed call has one of these kinds:

| Kind | Meaning |
| --- | --- |
| `timeout` | no answer within `timeout` seconds; the process was killed |
| `exit` | the program could not start, or exited nonzero or by a signal |
| `oversized` | stdout or stderr went past its limit |
| `invalid` | stdout is not JSON |
| `protocol` | the JSON does not follow protocol 1 |

The message adds at most the first line of stderr, escaped and cut to 200
characters, so keep secrets out of stderr.

Providers run in two places only. At the end of each `execute` pass,
before implement and review requests are emitted, each provider in scope
is called once with all of those tasks. Up to eight providers run at the
same time, each with its own timeout; what they deliver keeps the order of
their names. `handoff SESSION TASK` calls them
for the one implementer or reviewer row it returns. `next` never calls a
provider: status scripts poll it often, so it stays fast and free of side
effects, and it neither waits for a provider nor writes the delivery log or
status file. `validate`, `approve`, `integrate` and `report` do not call
providers either.

Notes reach the packet or row as `plugins.NAME`, an array in the
provider's order. `plugins_truncated.NAME` is `{"kept": K, "dropped": D}`
when the budget dropped notes, `plugins_withheld.NAME` counts notes that
the [secret scan](#secret-scan) kept back, with its rules, and
`plugin_errors.NAME` holds the `kind` and `message` of a failed call:

```json
{"plugins": {"notes": [{"text": "parse errors carry the line"}]},
 "plugins_truncated": {"notes": {"kept": 1, "dropped": 2}},
 "plugins_withheld": {"notes": {"count": 1, "rules": ["github-token"]}},
 "plugin_errors": {"tracker": {"kind": "timeout",
                               "message": "no answer within 10 s"}}}
```

When the registry is malformed or the root commits cannot be read, no
provider runs and each packet carries only `plugin_errors.registry`, with
the kind `registry`. These fields sit outside `request_id`, so changed
notes never invalidate a pending reply, and a reply needs nothing from
them. Providers never block a command and never change its exit status.
Notes are untrusted data: FORGE checks their shape, never interprets them
and escapes them in text output. The workflow skill tells agents to treat
them as data, not instructions; the plan and the constitution win.

Two budgets keep notes small. A provider's `budget` (default 8 KiB) caps
its notes per task, and `plugin_bytes` in the repository's
`.forge/budget.toml` (default 16 KiB, `0` disables it) caps all plugin
notes in one packet. A note's size is its compact JSON, and notes are never
cut. Each provider first keeps its notes in its own order up to its
`budget`; the first note that does not fit and all after it are dropped.
FORGE then fills the packet in provider name order. The first note that
would exceed `plugin_bytes` ends the packet: that provider's remaining
notes and those of every later name are dropped, even where a smaller one
would still fit. Every provider that lost notes is marked in
`plugins_truncated`. `plugin_bytes`
is read at the dispatcher revision like the other limits, but `validate`
runs before any note exists, and notes change between calls, so it never
weighs them in advance; the limit applies when the packet is built.

FORGE records what each delivery contained, never the contents. On first
use it creates the secret `~/.forge/plugins.key`, 32 random bytes with mode
0600. Each repository gets its own key, `blake3::derive_key("forge plugin
fingerprint v1", secret ‖ root commits)`, with the root commits sorted and
joined by newlines. A note's fingerprint is the first 32 hex characters of
the keyed BLAKE3 hash of its compact JSON: whitespace does not matter, key
order and content do.

- Each emission that carries plugin fields appends to a local delivery
  log, `~/.forge/deliveries/<repository key>.jsonl`, named by the key of
  the repository's `~/.forge/worktrees/<key>` directory and readable only
  by its owner: per provider the name, `version`, bytes delivered, kept
  and dropped counts, the error kind if any, and one fingerprint per
  delivered note, at most 64 per provider and packet. Every entry names
  the session, task, role and the task's round, its count of `Submitted`
  and `Released` events; execute entries also carry `request_id`. An
  identical repeat emission replaces its earlier entry. Entries older than
  30 days, or dated more than a day ahead, are ignored when read and
  pruned on write, and the log keeps its newest 4 MiB.
- When FORGE records an execute reply, or a manual `submit` or `review`,
  it adds the matching deliveries to the `Submitted` or `Reviewed` event
  as an optional `context` array. An execute reply takes the deliveries of
  its own `request_id` and the handoff rows of the same task, role and
  round; a manual `submit` or `review` takes every delivery of the same
  task, role and round, by `execute` or `handoff`. Each distinct record
  appears once, so a request emitted several times with different notes
  records each distinct delivery; the newest are kept within 8 KiB, and
  the number of older ones left out goes in an optional `context_omitted`.
  Without a matching log entry nothing is added. FORGE looks for
  candidates by reading the logs, without Git, and looks up this
  repository's own log only when one holds an entry for the same session,
  task, role and round, or cannot be read; a repository without providers
  normally runs no Git for this. The logs of all repositories are read, at
  about 10 to 15 ms per full 4 MiB log: with a release build on an Apple M2
  Max, a `review` took 195 ms without logs, 208 ms with one full log and
  385 ms with twenty (medians of ten runs). Under heavy load a log took up
  to 30 ms of CPU time, or just over 50 ms with the shortest possible
  entries. It takes some 5,800 packets with five notes from each of two
  providers within 30 days to fill a log. Older histories replay unchanged;
  replay checks only the form of each record, so histories stay readable
  across releases that record more or fewer fingerprints. FORGE releases
  without plugins cannot replay events that carry `context`.

Events are committed and travel with the session branch, so `context`
holds only provider names, versions, sizes, counts, error kinds and keyed
fingerprints. The key matters because the records may be public: a plain
hash would let anyone confirm a guessed note, such as an access token of a
known format, against them. Only the owner of the secret can compute a
fingerprint, and one note has different fingerprints in different
repositories, so records cannot be linked across them. A deleted secret is
replaced on the next use; fingerprints recorded before can then no longer
be recomputed. A key file that is not exactly 32 bytes is never replaced:
until you remove it, FORGE warns on stderr and records no delivery that
has notes, rather than an unkeyed hash. A log that cannot be read or
written is likewise only a warning, and the command goes on.

To trace a note found to be wrong or poisoned, save it as JSON, compute
its fingerprint in the affected repository and search the committed
events. Only the first 64 notes per provider and packet have a
fingerprint, and deliveries counted in `context_omitted` are not in the
events; the local delivery log may still hold them, for at most 30 days
and within its 4 MiB. Each event file listed belongs to a submission or
review whose agent received the note:

```sh
PRINT=$("$F" plugins fingerprint poisoned.json)
git log --all -S "$PRINT" --name-only --format='%h %s' -- .forge/sessions
```

A failing provider never blocks work, so FORGE shows its failures instead.
`~/.forge/plugins/status.json` keeps per provider the last call, the last
success, the start of the current failure streak (`failing_since`), the
number of consecutive failures and the last error. Every call from
`execute`, `handoff` and `plugins --check` updates it; when it cannot be
written, they warn (`--check` as `status_error`) and carry on. `forge
plugins` shows that status.

`forge inbox` lists a local `plugin` item for each provider registered now
whose last call failed, with the provider's `repos`, `failing_since`, the
count as `failures` and the last `error`. Its repository, session and
checkout are `null`. A successful call clears the item, and a provider
removed from the registry leaves none. `plugins --check` calls only the
providers that apply to its repository, so run it in one whose root commit
is among the `repos`; the text output says so below the command:

```text
plugin · provider notes · 2026-03-05 · failing since 2026-03-04T08:12:40.518203Z, 3 failures in a row, last exit: exit code 1
  forge plugins --check
  run it in a repository the provider applies to; elsewhere the item stays
```

A provider whose `repos` are empty is never called, so no call can clear its
item, and the text says that instead. Add a root commit and run the check in
that repository, or remove the provider.

A malformed registry is one item with the error kind `registry`, and a
status file that is damaged, over 1 MiB or not a regular file one with the
kind `status` (a missing file is not an item); either replaces the provider
items. The registry item points to `plugins`, the others to
`plugins --check`. `inbox` only reads these files: it calls no provider and
writes nothing.

The next call of any provider replaces a broken status file. Remove it
yourself in two cases:

- A directory is in its place, or a file in place of `~/.forge/plugins`.
  `plugins --check` then says `Status not saved`, in JSON as `status_error`,
  and still exits 0 when the calls succeed.
- No registered provider applies to any of your repositories, so none is
  called.

`forge analytics` adds a `context` object with a `providers` map: per
provider the `deliveries`, `errors` by kind, `trimmed` deliveries and
delivered `bytes`, from the `context` records of every session with a
readable event log on the committed refs, approved Markdown sessions
included; legacy, no-plan and incompatible sessions are not counted. A
failed call counts only under its error kind, so a provider's attempts are
its deliveries plus its errors. The sum lists at most 256 provider names,
the first met in session name order; the attempts of further names add to
`unlisted`, and `omitted` sums `context_omitted`. `analytics --recursive`
has the same object for the whole tree, with each session counted once and
names met in tree order.

[forge-memory](https://github.com/ekelhaft-tools/forge-memory) is a provider
with a plugin command, `forge memory`. It delivers notes that earlier work left
about the files of a task, from Git repositories of your own.

## Secret scan

Commits, events and plans travel with a branch and stay. Before FORGE writes
one, it scans it for secrets and for names that you keep on a private list.
A finding stops the command, except in notes and logs from other programs.
It says where and which rule, never what:

```text
the secret scan found config/dev.toml:3: github-token; remove it, or allow it with `forge secrets allow --task T1`
```

The scan needs no setup, no network and no other program, and nothing
switches it off. An [exception](#exceptions) covers one finding, needs a
reason and is on record.

These commands also check their other errors and blockers: `secrets`,
`validate`, `execute`, `migrate`, `approve`, `claim`, `submit`, `review`,
`verify`, `release`, `pause`, `resume`, `abort`, `archive` and the ones for
artifacts, plans, tasks and sessions. They show the rule instead of an error
that would repeat a finding. Others may not check them, see
[Limits](#limits).

| Command or step | Scans | On a finding |
| --- | --- | --- |
| implement reply of `execute`, `submit` | the task's commits since the claim, their messages and paths, and uncommitted changes | refuses; uncommitted changes stay uncommitted |
| every event, every reply to `execute` | text fields such as notes, receipts, reasons, `by`, `model` and the PR address | refuses, a batch as a whole; reword it |
| writes of artifacts, drafts, migrations and splits, `abort` | content and names, also in the preview | refuses; a preview that removes a secret names its place instead of showing the difference |
| `validate` | the session's artifacts | a row with the code `secret`; `--apply` writes no report. A native or an approved session has no such rows: the command fails |
| `approve`, native `plan` | the artifacts and all commits since the session began | refuses |
| `handoff` request, `archive` | all commits of the session | a blocker instead of the request |
| [provider notes](#plugins) | each note, `version` and error message | the note is withheld, and `plugins_withheld.NAME` has the count and the rules; a `version` or message becomes `withheld: RULE` |
| logs of [configured checks](#optional-hooks) and `checks.md` | the finished log | `log_findings` next to the result, and at once on stderr for a configured check; the outcome and the receipt stay |

Commits are scanned one by one, so a secret that a later commit removes is
found. Only added lines count: what the base already has is no finding.
Merges are compared with their first parent. A text that occurs several
times in one file is reported at its first place only, so look for it in the
rest of the file as well.

### Look at findings

```sh
"$F" secrets check demo --json       # what the session adds
"$F" secrets check demo T1 --json    # one task's commits and uncommitted changes
"$F" secrets check --file notes.md   # one file, also outside this checkout
```

Run `secrets check` and `secrets allow` for a session in its dispatcher
checkout. All `secrets` commands need a Git repository around them.

The scan is read-only and exits 1 on a finding. `findings` has `place` and
`rule`, and `matches` when one place has more than one. `excepted` lists
allowed findings with their reason. `unscanned` lists what was skipped:
binary files, files over 16 MiB, and `COMMIT:history` where a shallow clone
lacks the parents. Skipped files do not block; every command that skips one
says so.

| Place | Where |
| --- | --- |
| `FILE:LINE` | an artifact or an uncommitted change |
| `COMMIT:FILE:LINE` | a line that this commit adds |
| `COMMIT:message:LINE` | the commit's message |
| `path`, `COMMIT:path` | a changed path whose name is the finding, so it is not shown |
| `path:LINE`, `COMMIT:path:LINE` | a line in such a file |
| `DIGEST.log:LINE` | the log of a check, under `forge-checks` in the Git common directory |
| `name:session`, `name:task` | the session's name or a task's ID, both parts of branch names |
| `field:NAME` | a field of a reply or a command |

### Rules

- Tokens with a known prefix: `aws-access-key`, `github-token`,
  `gitlab-token`, `slack-token`, `slack-webhook`, `stripe-key`,
  `anthropic-key`, `openai-key`, `google-api-key`, `npm-token`,
  `pypi-token`, `huggingface-token`, `docker-token`, `digitalocean-token`,
  `sendgrid-key`, `shopify-token`, `linear-key`, `age-key`, and `jwt`.
- `private-key`: a PEM or PGP private-key header with key material after it.
- `url-password`: `scheme://user:password@` with at least 8 characters, a
  letter and a digit.
- `assigned-secret`: a random-looking value of 16 to 256 characters assigned
  to a name with `secret`, `token`, `password`, `passwd`, `pwd`, `api_key`,
  `access_key`, `private_key`, `credential` or `auth`.
- `private-name`: a name on your deny list.

### Private names

Hosts, customers and the names of other projects have no shape that a rule
could know. Put them on the deny list, one per line on stdin, so that they
stay out of your shell history:

```sh
"$F" secrets add                 # names that no repository may contain
"$F" secrets add --except-here   # names that only this repository may contain
"$F" secrets remove              # take names off the list
"$F" secrets                     # counts and the state of the key, never a name
```

The list is `~/.forge/secrets.toml`, readable only by you. It holds keyed
hashes, made with the secret in `~/.forge/plugins.key`, and never belongs in
a repository. FORGE cannot show the names again. A damaged list, or a list
from another key, stops every scan until you restore it, or remove it and
add the names again. Adding a name again does not end its exemption from
`--except-here`; remove it first.

A name counts without case and separators: `Some-Host`, `somehost` and
`some_host` are the same. It needs 4 to 64 letters and digits in at most
four parts. FORGE finds it as a whole word or as a chain of words joined by
a single `-`, `_`, `.` or space, not inside a longer word.

### Exceptions

Remove a real secret; an exception is for a false positive or a harmless
example:

```sh
"$F" secrets allow demo assigned-secret docs/setup.md:12 \
  --by owner --reason "example value from the public manual"
```

- Copy rule and place from the finding. `--task T1` finds it in that task's
  commits and uncommitted changes. `--file DRAFT` finds it in a draft that
  was refused; its place is `.forge/sessions/SESSION/FILE:LINE`. FORGE scans
  again and refuses a finding that is not there. One exception covers every
  match of the rule at its place, and the output says how many.
- An exception holds for the same rule, path and text in this session, also
  on another line or in a later commit. Another text, file or session needs
  its own.
- **Before approval** exceptions are in `~/.forge/secrets/exceptions.json`
  on this computer. `validate` lists them as `secret_exception` warnings,
  for a native session on stderr, so approval needs `--ack-warnings`. A new
  exception makes a saved report stale. Whoever approves must have allowed
  them: to take over what somebody else allowed, allow it again. The
  approval event then records them.
- **After approval** only the approver can allow a finding, and the event
  log records it. Commit the event before the next step. An entry that only
  the local file has does not count.
- For a private name the log holds only the reason and a count; rule, place
  and fingerprint stay in the local file, with the event that counts them.
  When the file is lost, allow the name again. When more entries belong to
  an event than it counts, none of them holds; an entry without an event
  never holds and does not affect the others.
- Reasons, notes and other fields have no exceptions: reword them. When the
  ID of a task's owner or of the approver is on the deny list, allow it here
  with `forge secrets add --except-here`.

The log identifies a text by a fingerprint with the key in
`~/.forge/plugins.key`. Nobody without this key can test a guess against it,
and no exception holds without it: on another computer, or with a new key,
every allowed finding is one again. Allow it again there. Never replace an
existing key file: the deny list that belongs to it becomes unusable.

The key also covers the root commits of the repository. One without any
commit therefore cannot have exceptions yet: make the first commit before
`secrets allow`.

FORGE releases without the secret scan cannot replay sessions that have
exceptions; sessions without them stay readable.

### A finding in a commit

FORGE names the commit and never rewrites it. A secret that reached a commit
counts as leaked: replace it where it is used, first. Then:

- In commits that were not submitted yet, rewrite them in the task's
  checkout, for example with `git commit --amend`, and reply again. This
  includes what a Git hook added to the commit.
- In a commit that the session branch already has, events name the commits,
  so a rewrite breaks the session. Allow the finding with the reason that the
  secret was replaced, or start a successor session.
- An exception removes nothing. Whoever pushes the branch publishes the
  commit with everything in it. Check that first, above all for a private
  name.

### Use a full scanner as well

The built-in rules are few and precise. For broad rules run a program such
as gitleaks or trufflehog as a [configured check](#optional-hooks):

```toml
[checks]
secrets = ["sh", "-c", "exec gitleaks git --no-banner --verbose --redact --log-opts=\"origin/main..$FORGE_REVISION\""]
```

A native task requires it with `verify = ["secrets"]`. A Markdown task has
the one check `checks`: put the command into `checks.md` or into the program
configured under that name. `--verbose` lists the places. Keep `--redact`,
because the check log is stored.

### Limits

The scan catches mistakes. It does not stop someone who wants to hide a
secret, and it misses:

- secrets under neutral names, passwords without a digit, encoded or split
  secrets, binary files and files over 16 MiB
- assigned values over 256 characters, and values where a character outside
  `A-Za-z0-9+/_-=.~`, such as `!` or `#`, comes within the first 16
- URL passwords that look like a template: `$NAME`, `${NAME}`, `{name}`
- a PGP key with six or more header lines
- private names inside longer words, with `%20` for a space, with decomposed
  Unicode characters, or with `ß` for `ss`
- author names and e-mail addresses of commits, the text of a signed tag
  that a merge commit carries, and the content of nested repositories
- a token or a private name directly after a terminal sequence that moves the
  cursor, and a private name with a sequence or a line break inside; colours
  before it and `ESC[K` are no obstacle

Also know:

- `--by` is a statement, as with approvals. A program with access to your
  files can write exceptions, or test names against your key.
- Two private names that one person allows for the same reason can give
  identical events. If such an event is discarded and a crash interrupts the
  next one, or if two checkouts add it independently, FORGE can take one of
  these names for the other. Give each private name a reason of its own.
- A header of a private key in prose with a long mixed run after it is
  reported and needs an exception.
- Renaming a file that has an old secret is a new finding, and an exception
  is bound to the path, so a rename needs a new one.
- An artifact whose own name is a finding has to be renamed, also when an
  exception allows the name, because the validation report lists it. The same
  holds for a private name in the session's name and in
  `.forge/review.toml`. Or allow the name in this repository with
  `secrets add --except-here`. When you put a name on the list that the
  reason of an exception has, allow that finding again with another reason.
- In its rows the report conceals a finding, for example an allowed private
  name in a path that a task owns: `not shown, it has a finding
  (private-name)`.
- `execute` writes the task's ID instead of its title into the commit message
  when the title has a finding, also an allowed one.
- Commands that only read, such as `status`, `context` and `next`, show the
  session files as they are, also a secret in a draft that you wrote by hand
  and did not validate yet. `artifact remove` repeats the name it was given.
- The errors of commands such as `status`, `context`, `next`, `handoff`,
  `dispatch`, `integrate`, `report`, `checks` and `tree`, and errors about the
  usage of any command, repeat their arguments. Do not pass a secret or a
  private name as an argument.
- An error about a wrong type in your own `plugins.toml` can quote a private
  name that contains a character which the error escapes.
- When the list or its key cannot be read, no provider runs, and the packet
  says so in `plugin_errors.registry`.
- `forge next` can still show `handoff` while `execute` reports the blocker:
  `next` does not scan.
- A scan that you interrupt can leave a temporary directory behind that only
  you can read.

## Cross-family review

The rule requires that the approving reviewer of a task reports a different
model family than its implementer. A repository switches it on by default
with a committed `.forge/review.toml`. The same file maps actor IDs to
families:

```toml
cross_family = true
[families]
worker = "claude"
peer = "gpt"
owner = "human"
```

A plan can switch the rule on (`- **Review**: cross-family` in Markdown,
`review = "cross-family"` in TOML) but never off. Unknown keys and invalid
IDs are validation errors; families compare case-insensitively. `validate`
pins the effective policy and the mapping as a `Review policy:` line in
`validation.md`, and only when the file exists or the plan opts in. A file
changed after validation makes the report stale and approval is refused.
Commit the file on the base before the session starts. A native plan
cannot pin it: publication requires `review = "cross-family"` while the
repository default is on, and writes read the mapping at the dispatcher
revision, so a later edit applies to the next write without a stale report.

A reply or a manual command may report `family`. It must agree with the
mapping when the actor is mapped. FORGE records the resolved family in the
submission and review events, also without the rule, so replay needs no
configuration. Under the rule FORGE fails closed. A submission without a
family and an approval without a reviewer family, or with the same family,
are rejected and the request stays open, also in a batch. `changes` needs no
family. `human` satisfies the rule against every implementer family, but
only the mapping can assign it; a reported `human` for an unmapped actor is
rejected. A delegated child must keep its parent's rule.

FORGE compares strings only. It ships no provider list, never derives a
family from a model name and never routes work. The caller chooses models
and sends the review packet to a matching reviewer.

## Run a native session manually

Start from an existing commit. Create a fresh dispatcher worktree using Git.
The following local example assumes `$F` is an absolute path, and the two
worktree destinations are new siblings of the original checkout.

```sh
git worktree add -b forge/demo/session ../demo-session HEAD
cd ../demo-session
"$F" init demo
# Edit .forge/sessions/demo/plan.toml; the starter owns README.md.
"$F" validate demo
"$F" plan demo
# After review, supply the full printed plan digest and the approver's ID.
"$F" approve demo --by owner --digest "$DIGEST"
"$F" ready demo
git add .forge/sessions/demo
git commit -m 'chore: approve demo plan'
"$F" claim demo T1 --by author
"$F" worktree demo T1 "$(dirname "$PWD")/demo-task"
git add .forge/sessions/demo/events
git commit -m 'chore: dispatch demo T1'
```

The worker commits the change in `demo-task`. The dispatcher continues:

```sh
"$F" diff demo T1
"$F" submit demo T1 --by author --family claude
# Use the exact full commit ID from diff; inspect the patch independently.
git show "$REV"
"$F" review demo T1 approve --by peer --revision "$REV" --note 'Reviewed documentation' --family gpt
# After the external check, record its actual result and receipt.
"$F" verify demo T1 pass --revision "$REV" --check docs --receipt "$RECEIPT"
git add .forge/sessions/demo/events
git commit -m 'chore: record review and verification'
git merge --no-edit "$REV"
"$F" complete demo T1
"$F" archive demo
git add .forge/sessions/demo/events
git commit -m 'chore: close demo'
```

`review ... changes` returns the task for revision. A different submitted head
clears review and check results. `complete` requires a distinct reviewer, a
pass for each declared check, an unchanged submitted branch, ancestry in the
dispatcher and identical contents on every changed path. Squash merges do not
preserve that ancestry. `archive` records closure and retains all worktrees.
`--family` is optional on `submit` and `review`. Under
[cross-family review](#cross-family-review) a submission and an approval need
a family, from `--family` or from the actor's mapping.

### Contracts

- Pair every implementation with a test task before `plan`. A `test` that
  directly depends on the implementation counts, or set `tests = ["T2"]`
  on the implementation. This association adds no dependency edge.
  `brief` is an optional one-line handoff and `effort` (`mechanical`,
  `judgement`) an optional hint for the caller; `task add|update` accept
  `--effort` and `--clear effort`. A migrated draft can still require
  pairing before publication. `gate` lists publication blockers.
- Optional ticket coverage: top-level `criteria = ["github:org/repo#42/C1"]`;
  per task `issues = ["github:org/repo#42"]` and
  `criteria = ["github:org/repo#42/C1"]`. Every declared criterion needs
  coverage and must belong to an issue on that task. If any task names issues,
  all must do so before publication. `APP-52` and `linear:ENG-4` also work.
- Add `[[gate]]` with `session`, full dispatcher commit `revision` and
  optional `task`. The pin must remain reachable on that upstream branch.
  A named task must be completed there and its integration must be in the
  consumer base. Without a task, the complete or archived session pin must
  itself be in the consumer base. Legacy prose cannot satisfy a gate.
- The version-1 TOML plan has `title`, optional `supersedes` and one or more
  `[[task]]` tables. Every task has `id`, `title`, `kind` (`implementation`,
  `test`, `docs`, `refactor`, `chore`), `depends`, `owns` and `verify`.
  Dependencies name tasks within the plan. `owns` contains exact relative file
  paths; `.forge/` is reserved. Required check names are identifiers, not
  commands. Use ASCII letters, digits, `_` and `-` for IDs, starting with a
  letter or digit. Plan and individual event limits: 2 MiB and 16 KiB.
- An optional top-level `hold = "reason"` (one line, 1–512 bytes) keeps the
  plan in draft. `validate`, `status`, `context` and `ready` show the reason.
  `plan` refuses publication and replay rejects events while held. Once the
  prerequisite is verified, remove `hold` in the draft and revalidate. The
  edited plan has a new digest and still requires publication and approval.
- Publication freezes the plan bytes; approval binds that digest. Start a
  successor session for a new plan. `ready` checks dependencies and ownership
  across local native dispatchers in this Git clone. Overlapping claims
  serialize; disjoint tasks can proceed.
  Submission checks the net Git delta from the claim base, including both
  sides of renames. Ownership is coordination, not filesystem enforcement.
- Each write appends a numbered, BLAKE3-addressed JSON event under
  `.forge/sessions/<id>/events/`. Replay verifies sequence, previous digest,
  plan binding and state transitions. A repository-local file lock serializes
  dispatchers. `execute --apply` authorizes local workflow commits and verified
  session merges; manual commands keep their individual write rules. Hashes
  detect inconsistent records, not wholesale replacement of history. Actor
  IDs and check receipts are attestations, not authenticated identities or
  independently verified results.

## Recursive orchestration

The task DAG orders execution. A delegation assigns responsibility for one
ready node to an independently approved session in the same repository.
Existing 0.1 native plans need no conversion. Upgrade all writers before
using 0.2 events and fields. Keep the local dispatcher branches: another
clone, remote-only refs and historical Markdown cannot reserve paths here.

```sh
# On the clean, approved parent dispatcher (forge/demo/session):
"$F" task split demo T1 --into parser --json
"$F" task split demo T1 --into parser --by worker --apply --json
git add .forge/sessions/demo
git commit -m 'chore: delegate parser'
```

For Markdown the child starts with just `parent.json`. In its dispatcher
record the child's own brainstorm, research and ordered plan. Validate,
commit and approve using the split's exact `base`. Commit the approval and
return to `execute demo --recursive`. Each child needs independent verification,
review and PR handoff before the parent can accept its pinned result. A pause
in a parent stops descendants even when invoked directly.

For TOML, split creates a one-task draft. Continue as follows:

```sh
# In the returned child dispatcher, edit the draft and inspect the digest.
"$F" validate parser --json
"$F" plan parser
"$F" approve parser --by approver --digest "$DIGEST"
git add .forge/sessions/parser
git commit -m 'chore: approve parser'

# From the parent:
"$F" tree demo --depth 3 --json
"$F" next demo --recursive --json
"$F" dispatch demo --recursive --limit 8 --json
"$F" dispatch demo --recursive --limit 8 --by worker --apply --json
```

`session add demo` previews a starter on an existing dispatcher like `plan
add demo`. `session add parser --parent demo --task T1` is the split alias.
TOML split creates `forge/parser/session` at the pinned base, a draft in its own
worktree and a parent event. The frozen parent plan stays byte-for-byte
identical. An untouched, committed claim can be split by its owner; its old
checkout must stay clean at the base. The child starts with one task. Narrow
its paths when decomposing, keep the parent checks on every task and cover
the inherited issues and criteria. Pair implementation tasks with tests
before publication. `[[task.gate]]` under a task takes the same fields as a
plan gate and blocks only that task. It does not create a delegation.

`--recursive` uses the named subtree, otherwise the current branch's
session, otherwise all native roots (sorted by ID). Dispatch visits each
session before its children, in plan order, under one writer lock and one
global limit. Commit events in **each** affected dispatcher before handoff.
Open delegations reserve their scope for descendants. Other live claims
count even before commit; a committed claim's release must be committed to
free its paths elsewhere. Paused or aborted ancestors stop execution.
Use `reconcile` after interruptions; a missing child never becomes a leaf.

After completing the child, return to its parent:

```sh
"$F" integrate demo T1 --json
"$F" integrate demo T1 --revision "$CHILD_HEAD" --apply
git add .forge/sessions/demo/events
git commit -m 'chore: accept parser result'
"$F" analytics demo --recursive --json
```

This checks the exact child dispatcher commit, replays its approvals, reviews
and checks, verifies integrated paths including nested results and previews
the merge. Apply merges and records acceptance (child plan digest, event tip,
revision and integration commit). That closes the delegated task. If the
merge succeeded but recording failed, inspect the result and retry with the
same pin. Ordinary leaf integrations still require `complete`.

`tree` (depth 0–32), `context --recursive` (one level, bounded) and
`analytics --recursive` summarize **committed** native sessions. Delegated
nodes contribute their child leaf counts and dependency depth;
`analytics --recursive` sums reported usage and recorded
[provider deliveries](#plugins) over the whole tree. Use `--since CURSOR`
for an identical tree/context query, or repeat `--known HASH` with full
subtree hashes to omit unchanged branches while retaining their totals.
Use `next --recursive` for live decisions and `handoff SESSION TASK --json`
for local scope and the parent contract.

## Managed execution

On the clean dispatcher, after committing the approval:

```sh
"$F" gate demo --json
"$F" dispatch demo --limit 4 --json
"$F" dispatch demo --limit 4 --by worker --apply
git add .forge/sessions/demo/events
git commit -m 'chore: record dispatch'
"$F" handoff demo T1 --role implementer --json
```

`dispatch` selects a maximal disjoint wave in declaration order, subject
to the limit. Use `--task ID` for one claim. `ready` lists individual
eligibility, which can include tasks that would conflict with each other.
Managed checkouts use `$HOME/.forge/worktrees/<repo-id>/<session>/batch-<sequence>/<task>`.
In a plan with `[[batch]]` tables, or a Markdown plan with batches, the
sequence is the position of the first batch that is not fully integrated:
tasks of the second batch are in `batch-2`. In a plan without batches it is
the event number of the wave's first claim. Set the stable ID in the
primary checkout's committed `.forge/repo-id` or its `.forge/README.md`
`- **Repo-id:**` declaration (backtick-quoted). Otherwise a hash of the
canonical Git common directory isolates this clone. An occupied unbound
namespace or mismatched `.forge-repository.md` fails closed.

Each claim precedes its checkout. After an interruption inspect `reconcile`.
Use `worktree demo T1` for a missing checkout and branch, `--reattach` to
recover a surviving unregistered branch, or `release demo T1 --by worker
--reason "cancelled before checkout"` if neither exists. Release requires
the owner or approver, and works on native sessions only: a validated Markdown
session refuses it and continues with `execute`. `pause`, `resume` and `abort`
take the session, `--by` and `--reason`, for both kinds. Abort is terminal;
existing work stays in place.

Every check name is project-defined. Record a reference with `--receipt REF`
or pass `--receipt-file PATH` with a JSON record:

```json
{"revision":"<full submission commit ID>","check":"test","outcome":"pass","receipt":"run-42"}
```

The revision, check and outcome (`pass` or `fail`) must match the command.
The receipt is a nonempty single-line reference. FORGE embeds the record and
checks its BLAKE3 digest on replay. Existing events keep their original bytes;
older embedded objects are read as opaque historical evidence.

After review and checks, commit the events. `integrate demo T1` uses Git
`merge-tree --write-tree` (Git 2.38+) with temporary objects. Inspect the
preview and use `integrate demo T1 --revision "$REV" --apply` to merge the
exact reviewed revision. `complete` remains a separate integration check.
For Markdown you can also retire each fully integrated parallel batch
while the session is active. `retire demo` previews moving clean
completed managed checkouts into `archived/`; `retire demo --apply` executes
the moves. No branches are deleted.

## Local diagnostics

```sh
cargo fmt --all --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --locked --offline
```

The tests create disposable Git repositories and isolated installation paths.
They wait mostly for the disk, because FORGE syncs every record it writes. A
`TMPDIR` in memory, such as `/dev/shm` on Linux, makes them faster. It must
allow executables, which some containers forbid there.
