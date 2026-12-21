# FORGE

FORGE gives parallel coding agents isolated Git worktrees, exact file scope
and a handoff tied to a Git revision. One local Rust CLI, no service: Git is
the only runtime dependency. It works with OpenCode, Claude Code, Codex,
Cursor, Gemini CLI, Antigravity CLI, GitHub Copilot and Kiro.

## Install

Ask your coding agent to follow <https://forge.ekelhaft.tools/ai-install.txt>.
It picks the binary for your platform, checks its SHA-256 against the site and
the signed Git tag of the release, and previews every adapter file before it
writes one. To build from source instead, use Rust 1.95+:

```sh
cargo build --locked --release
target/release/forge install claude --dry-run   # or opencode, codex, cursor, gemini, antigravity, copilot, kiro
target/release/forge install claude
```

## Example

```sh
forge next --json                          # what can run now, and what blocks it
forge context playback --task T2           # compact handoff for one task
forge execute playback --recursive --json  # preview the next step of an approved plan
```

Inside a harness, the installed `forge-context` and `forge-execute` entries run
these commands for you.

## More

- [Manual](docs/usage.md): sessions, artifacts, checks, migration and updates
- [Design](docs/design.md) and [release process](docs/release.md)
- [Security policy](SECURITY.md)

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in FORGE by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
