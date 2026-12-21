# Security policy

## Report a vulnerability

Write to **security@ekelhaft.tools**. Please do not open a public issue or
pull request for a security problem. Reports in English or German are welcome.

Include the FORGE version and source revision (`forge --version` and the last
line of `forge --help`), the operating system, the harness you used and the steps to reproduce. A
minimal repository or plan that triggers the problem helps most.

## Supported versions

Only the latest release on <https://forge.ekelhaft.tools/> receives fixes.
Check the version you run against `/changes.txt` there.

## What counts

FORGE lets coding agents run commands in your repositories, so these matter
most:

- a check, hook or connector command that runs although it was not part of the
  reviewed selection, or runs against a different revision than the one shown;
- a write outside the checkout, worktree or adapter paths that the preview
  listed, including through symlinks or crafted session files;
- a plan, event or reply that grants execution rights, approval or task scope
  it should not have;
- `forge update check` accepting a candidate whose name, version, revision or
  SHA-256 does not match the guide;
- a release file whose SHA-256 differs from the signed Git tag of that
  release.

Commands that a project's own `checks.md` or hook configuration contains are
the project's responsibility once you have reviewed and run them.

## Verifying a release

Each release lists its SHA-256 sums on the website and in the signed,
annotated Git tag `vVERSION` of this repository. Both must agree before you run
a downloaded binary. The binaries themselves carry no publisher signature; see
[the install guide](site/ai-install.txt) for what that means on macOS and
Windows.
