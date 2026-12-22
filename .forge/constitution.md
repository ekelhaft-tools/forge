# Constitution

Principles for changes to FORGE. Every plan answers the articles that cover
its files; see "Project constitution" in `docs/usage.md`.

## C1: Tests ship with code

- **Applies to**: `src`

A change in behaviour adds or updates a test that fails without it.

## C2: User-visible changes reach the docs

- **Applies to**: `src`, `adapters`

The change that adds or alters a command, flag, output or skill rule also
updates `docs/usage.md`. New commands and workflows also get their place in the
field guide, `site/docs/index.html`.

## C3: Nothing private enters this repository

The repository is public. Code, docs, tests, commit messages, pull requests
and session records name no private project, repository, session, person, host
or local path. Examples use invented names.

## C4: FORGE stays local

- **Applies to**: `src`, `Cargo.toml`

FORGE itself opens no network connection, runs no daemon, starts no coding
agent and picks no model. It runs other programs only when the user installed,
configured or selected them.

## C5: Recorded history stays readable

- **Applies to**: `src`

Events, digests and request IDs of earlier releases replay unchanged. New
fields are optional, and the changelog says when an older release cannot read
them.
