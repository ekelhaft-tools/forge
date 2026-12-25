# Local release candidate

The Linux builder accepts one trusted Git archive and emits six
executables, the licences of the third-party code in them, that source archive
(gzip), its Git revision and SHA-256 sums.
The CLI has no web or Python dependency. This procedure stages files locally,
signs the sums in a Git tag and then publishes tag and site in that order.

Agents follow the `publish-release` skill in `.claude/skills/`. Only the owner
starts it. It goes through the sections below and stops for the owner's OK
before the tag is pushed, the site is deployed and the GitHub release is created.

## Build

Use an empty private working directory on a Linux x64 host with Git, Rust,
`cargo-zigbuild`, Zig, Python 3.11+, `file`, `gzip` and `sha256sum`. The
initial matrix used Rust 1.100.0, cargo-zigbuild 0.23.0 and Zig 0.15.1.
Provision the targets below in a private toolchain. Cache the locked Cargo
dependencies in advance. Linux targets use the glibc 2.28 baseline. The Windows
ARM64 target needs Zig's explicit `-lunwind` link argument.

```sh
# In the source checkout. Transfer this tar and tools/build-matrix.sh to the builder.
git archive --format=tar HEAD Cargo.toml Cargo.lock README.md LICENSE-MIT \
  LICENSE-APACHE SECURITY.md src adapters .opencode/commands site tests tools \
  docs > "$OUT/forge.tar"
git get-tar-commit-id < "$OUT/forge.tar"
```

The archive holds what builds and tests FORGE and what the site serves. It
leaves out the agent setup of FORGE's own repository (`.claude/`,
`.opencode/skills/`, `.forge/`, `AGENTS.md`, `CLAUDE.md`), the GitHub
templates (`.github/`) and `.gitignore`; the download section on the site says
so.

```sh
# On the builder, in that private directory.
rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
  x86_64-apple-darwin aarch64-apple-darwin \
  x86_64-pc-windows-gnu aarch64-pc-windows-gnullvm
export CARGO_TARGET_DIR="$PWD/target" FORGE_OUT="$PWD/matrix"
export ZIG_GLOBAL_CACHE_DIR="$PWD/zig" XDG_CACHE_HOME="$PWD/cache"
bash build-matrix.sh "$PWD/forge.tar"
```

The output directory must be new. A partial build has no checksum manifest.

Many licences ask for their text beside a binary, so the build adds two files:

- `LICENSES.txt` lists FORGE and every crate that Cargo links for one of the
  targets, with the text of each licence. `tools/licenses.py` reads them from
  Cargo's cache. It adds the licences of what Zig links: its runtime library,
  LLVM's libunwind and the mingw-w64 runtime of the Windows files.
- `LICENSES-rust.html` is the notice that Rust ships for its standard library.

The build fails if a crate has no licence file or one of the other files is
missing. Never leave a crate out to get past that: ask the owner how to add its
licence. `SHA256SUMS`, both guides and the signed tag list the two files, and
the site links them next to the downloads.

Check the source revision against your checkout, then copy `matrix/` back.
Run `python3 tools/smoke.py PATH_TO_BINARY [PATH_TO_STAGED_UPDATE_TXT]` on
each available target. This uses an isolated project and home to check Git,
draft creation, recursive scheduling, caller-driven response batches,
a local ticket fixture, optional self-verification and adapter installation.
Record the runtime and any emulation separately. A format
check, local smoke test or SHA-256 match is not a publisher signature.

Run `python3 tools/check-upgrade.py NEW_BINARY UPDATE_TXT OLD_BINARY...`
with trusted 0.2+ binaries for the same target. Keep the candidate's release
filename. This creates a separate Git project for each old installer, adds
a custom role, nested permissions, a review rule and an unrelated extension,
then verifies discovery, preview, migration and a second install.

## Sign the checksums

The SHA-256 sums on the site catch broken downloads, but not someone who
controls the web server and swaps binaries and sums together. The signed,
annotated tag `vVERSION` in the public GitHub repository carries the same
sums, and both guides tell agents to compare the two. Sign with a key that
GitHub marks as verified: an SSH signing key or a GPG key on the tagger's
account, with the tagger's e-mail address verified there.

```sh
python3 tools/build-site.py target/matrix --tag-message > target/tag.txt
git tag -s -F target/tag.txt "v$VERSION" "$(cat target/matrix/REVISION)"
git verify-tag "v$VERSION"
```

For SSH signatures set `gpg.format ssh` and `user.signingkey`, and point
`gpg.ssh.allowedSignersFile` at a file that lists your public key, or
`git verify-tag` cannot check it. A local tag can still be deleted and
recreated; once pushed, never move it.

## Stage and preview

Use Python 3.11+ from the release checkout. The builder checks the hashes,
executable headers, architectures, embedded version and revision, archive
revision, that every published page and both licence files match the
archive, the expiry of `site/.well-known/security.txt` and the signed tag
before creating a new destination. `--skip-tag` stages without the tag for a
local rehearsal only: agents stop on such a site because the tag is missing.
Start `site/changes.txt` with the actual new version; retain earlier entries.
The builder stamps `/changes.txt`, `/ai-install.txt` and `/update.txt` from
the same release and binds downloads to `/releases/<commit>/`. It copies the
legal notice (`/impressum/`), the privacy notice (`/datenschutz/`,
`/privacy/`), `/.well-known/security.txt` and the licences as
`/LICENSE-MIT.txt` and `/LICENSE-APACHE.txt`. Keep the German and English
privacy notices identical in substance and change them with the hosting. Keep the
update guide's three header lines and `BEGIN SHA256SUMS` / `END SHA256SUMS`
delimiters stable for previous clients. Keep `site/` as templates;
only serve the generated directory.

```sh
python3 tools/build-site.py target/matrix target/site
python3 tools/smoke.py target/matrix/forge-macos-arm64 target/site/update.txt
# Optional UI diagnostics: Python Playwright and Chrome.
python3 tools/check-site.py target/site
python3 -m http.server 8080 --bind 127.0.0.1 --directory target/site
```

The copied prompt points to `https://forge.ekelhaft.tools/ai-install.txt`.
For an offline rehearsal give the agent the local guide and local files
from the matching release directory. No domain configuration is required
for preview.

## Publish

1. Push the tag with `git push origin "v$VERSION"` and check that GitHub shows
   it as verified. The repository must be public, or agents cannot read it.
2. Deploy the generated directory.
3. Follow `/ai-install.txt` once against the live site, including the tag
   comparison.
4. Create a GitHub release for the tag so the version shows on the repository
   page. Use the first entry of the generated `changes.txt` as the notes and
   attach no binaries; downloads stay on the site. The `awk` below joins the
   wrapped lines of each paragraph and list item, so GitHub does not render
   the hard line breaks.

```sh
awk 'NR > 4 && /^(FORGE )?[0-9]+\.[0-9]+\.[0-9]+ — /{exit}
  NR <= 5 {next}
  !NF {if (p != "") print p "\n"; p = ""; next}
  /^- / {p = p (p != "" ? "\n" : "") $0; next}
  {sub(/^ +/, ""); p = p (p != "" ? " " : "") $0}
  END {if (p != "") print p "\n"}' target/site/changes.txt > target/notes.md
printf 'Downloads, checksums and the install guide: https://forge.ekelhaft.tools/\n' \
  >> target/notes.md
gh release create "v$VERSION" --verify-tag --title "$(head -1 target/site/changes.txt)" \
  --notes-file target/notes.md
```
