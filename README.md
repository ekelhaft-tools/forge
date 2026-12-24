<p align="center">
  <a href="https://forge.ekelhaft.tools/"><img src=".github/assets/banner.svg" alt="FORGE. Parallel agents, one Git history." width="100%"></a>
</p>

<p align="center">
  <a href="https://forge.ekelhaft.tools/docs/"><b>Field guide</b></a> ·
  <a href="https://forge.ekelhaft.tools/ai-install.txt">Install</a> ·
  <a href="docs/usage.md">CLI manual</a> ·
  <a href="https://forge.ekelhaft.tools/changes.txt">Changelog</a> ·
  <a href="SECURITY.md">Security</a>
</p>

FORGE gives parallel coding agents isolated Git worktrees, exact file scope
and a handoff tied to a Git revision. One local Rust CLI, no service: Git is
the only runtime dependency.

## Why FORGE

One agent in one checkout is easy. Run three at once and they edit the same
files, forget what was agreed and leave you a pile of branches to untangle.

| Without FORGE | With FORGE |
| --- | --- |
| Agents overwrite each other's files. | Each task owns its files and runs in its own worktree. Submissions outside that scope are rejected. |
| Two sessions find out they collide when one of them blocks. | `forge overlaps` shows which open sessions claim the same files before anyone starts. |
| You hunt through repositories for what needs you. | `forge inbox` lists every plan to approve, warning to acknowledge and pull request to open. |
| Context is lost between sessions, models and people. | Any agent picks up a task from a compact brief in Git. |
| Nobody knows which plan was approved. | Approval pins one plan digest on one base commit. |
| Each agent follows its own rules file, and no plan is checked against the project's principles. | A committed constitution lists them; every plan answers each article before approval, and packets carry the articles to implementers and reviewers. |
| Extra context means pasting notes into prompts, or a tool that reads every repository. | Plugins such as [forge-memory](https://github.com/ekelhaft-tools/forge-memory) add context from programs you register, scoped to the repositories you list and kept within a budget. Each delivery is fingerprinted, and a failing plugin never blocks work. |
| A token or a private host name slips into a commit, a review note or the plan. | FORGE scans them before they become permanent, against built-in rules and your private list. A finding names place and rule, never the secret, and an exception needs a reason on record. |
| "Done" means the agent said so. | A task counts once its checks ran on the submitted revision and another reviewer approved it, from another model family if you ask for it. |
| A crash loses the run. | Every decision is a commit. Run the same command again to resume. |
| One more platform to host and trust. | One local binary. No account, no daemon, no telemetry. |

## How a session runs

```mermaid
flowchart LR
  brainstorm --> research --> plan --> validate --> approve{{you approve}}
  approve --> T1["T1 · own worktree"] & T2["T2 · own worktree"]
  T1 & T2 --> review["checks + review"] --> integrate --> pr{{pull request}}
  classDef gate fill:#0d1a14,stroke:#39ff9f,color:#39ff9f
  class approve,pr gate
```

You decide at the gates. Your agent drafts, FORGE records every step on
`forge/<session>/session` and hands out work batch by batch.

## Install

Ask your coding agent to follow <https://forge.ekelhaft.tools/ai-install.txt>.
It picks the binary for your platform, checks its SHA-256 against the site and
the signed Git tag of the release, and previews every adapter file before it
writes one. To build from source instead, use Rust 1.95+:

```sh
cargo build --locked --release
target/release/forge install claude --dry-run   # preview
target/release/forge install claude
```

## Works with

| Agent | `forge install` | Start a session |
| --- | --- | --- |
| OpenCode | `opencode` | `/forge-execute SESSION` |
| Claude Code | `claude` | `/forge-execute SESSION` |
| Codex | `codex` | `$forge-execute SESSION` |
| Cursor | `cursor` | `/forge-execute SESSION` |
| Gemini CLI | `gemini` | `/forge-execute SESSION` |
| Antigravity CLI | `antigravity` | `/forge-execute SESSION` |
| GitHub Copilot | `copilot` | `/forge-execute SESSION` |
| Kiro | `kiro` | `/forge-execute SESSION` |

Every agent gets the same eleven entries and the `forge-workflow` skill.
`forge-execute` and `forge-abort` are marked user-only wherever the agent
supports it, so the model does not start them on its own.

The names of the agents belong to their owners. FORGE is an independent project
and not affiliated with them.

## Example

```sh
forge inbox                                # what waits on you across your repositories
forge next --json                          # what can run now, and what blocks it
forge context playback --task T2           # compact handoff for one task
forge execute playback --recursive --json  # preview the next step of an approved plan
```

## Documentation

- [Field guide](https://forge.ekelhaft.tools/docs/): install, a session end to
  end, plans, checks and FAQ
- [CLI manual](docs/usage.md): every command, flag and contract
- [Design](docs/design.md) and [release process](docs/release.md)
- [Working on FORGE](https://github.com/ekelhaft-tools/forge/blob/main/AGENTS.md):
  build, checks and rules for contributors and their agents
- [Security policy](SECURITY.md)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in FORGE by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
