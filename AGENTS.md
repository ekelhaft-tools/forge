# Working on FORGE

FORGE is a local Rust CLI that hands work between people and coding agents in
Git: one binary, one repository, no service.

| Path | Content |
| --- | --- |
| `src/` | the CLI |
| `tests/` | integration tests against the built binary |
| `adapters/` | the skills that `forge install` ships |
| `.claude/`, `.opencode/` | the adapters installed for this repository, and the `publish-release` skill |
| `.opencode/commands/` | also sources: the binary embeds `forge-context.md` and `forge-execute.md` |
| `site/` | templates of the website, field guide included |
| `tools/` | release and site scripts, Python 3.11+ |

## Build and check

You need Rust 1.95+ and Git 2.38+. A pull request passes all of these:

```sh
cargo build --release --locked
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

A change to the site also passes `python3 tools/check-site.py` on a staged
site, see `docs/release.md`.

The full suite takes minutes, most of them waiting for the disk: FORGE syncs
every record it writes. On Linux, `TMPDIR=/dev/shm cargo test --locked` keeps
the test repositories in memory; the directory must allow executables. While
you work, run the part you touch, such as `cargo test --locked --test inbox` or
`cargo test --locked --test workflow install::`.

## Run FORGE

Use the binary of this checkout. Never call a bare `forge`: other tools use
that name, and an installed FORGE may be older than your change.

```sh
export FORGE_BIN="$PWD/target/release/forge"
"$FORGE_BIN" status
```

## Change something

- Run features and larger changes as a FORGE Markdown session with the
  `forge-workflow` skill. Small fixes may go straight to a branch.
- The owner approves each plan in their own words. A finished plan, a clean
  validation or silence is no approval.
- Every plan answers the articles of `.forge/constitution.md`. No task can own
  a file under `.forge/`; a change there is a pull request of its own.
- After a change to `adapters/`, to one of the two embedded command files or to
  the entries in `src/install.rs`, rebuild and run
  `"$FORGE_BIN" install opencode claude --dry-run --json`. Answer a migration
  request with `template` for each file, so that the installed copies follow.
- Commit messages follow Conventional Commits. Sign every commit.
- A pull request holds one commit with the deliverables, without
  `.forge/sessions/`. `main` takes signed commits by fast-forward only.
- Ask the owner before each push, pull request, merge, release and deployment
  of the site. One yes covers one step.

## Keep private things out

This repository is public. Name no private project, repository, session,
person, host or local path, neither in files nor in commit messages, pull
requests or session records. Ask the owner for the build host and the web host
when you need them, and write them down nowhere. FORGE scans task commits and
session records for secrets and listed names. It does not see fixes made
outside a session, pull request texts, tags or the deployed site.

## Where users read

- `docs/usage.md`: every command, flag and contract. Update it in the same
  change.
- `site/docs/index.html`: the field guide. New commands and workflows get their
  place there in the same change.
- `site/changes.txt`: the changelog, written when a release is prepared.
- `docs/release.md`: how a release is built, signed and published.
