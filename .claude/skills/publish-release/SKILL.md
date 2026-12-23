---
name: publish-release
description: Release a FORGE version step by step from docs/release.md, with a stop for the owner before anything becomes public.
argument-hint: '<version>'
disable-model-invocation: true
---

Release version: `$ARGUMENTS`. Ask for it if it is missing.

`docs/release.md` is the procedure. Read it in full first and take every
command from there. This skill adds the order, the questions and the stops.

Starting this skill is no OK. At each stop, ask and wait for the owner's answer;
silence is none. One OK covers one step: an OK for the tag is none for the site.
When a command fails, a result looks wrong or this skill and the document
disagree, stop and report it. Do not repair a release on the way.

## 1. Check that the version is ready

Fetch, then work from a clean checkout of `origin/main`. Check:

- `Cargo.toml` and the first line of `site/changes.txt` name the version, and
  no tag `vVERSION` exists here or on GitHub. A local tag of an earlier attempt
  that was never pushed may be deleted with the owner's OK.
- The changelog covers what changed since the last tag. It says what an older
  release cannot read (article C5 of `.forge/constitution.md`).
- The field guide covers the new commands and workflows.
- Format, lints and tests pass, as listed in `AGENTS.md`.

Report what is missing. Preparation is a pull request of its own.

## 2. Ask for the hosts

Ask the owner for the build host, the web host, how to reach both, how the site
is deployed and brought back, and where the toolchain and earlier releases are.
Never write the answers into files, commits, tags, release notes or artifacts.

## 3. Build and check

Follow "Build". Compare the source revision with your checkout before you copy
the matrix back. Run the smoke check on every target you can reach. The upgrade
check needs the staged `update.txt` and follows in step 4.

## 4. Sign and stage

Follow "Sign the checksums" and create the tag locally. Then follow "Stage and
preview", without `--skip-tag`. With the staged `update.txt` run the smoke check
again and the upgrade check on every target you can reach, then the site checks.
Note for steps 3 and 4 what ran on which system, was emulated or did not run.

## 5. Stop: push the tag

Show the owner the tag name, the revision, the checksums, the output of
`git verify-tag`, and the results of steps 1, 3 and 4 with everything that did
not run. Say that a pushed tag is never moved or deleted. Ask for the OK.

Then follow item 1 of "Publish": push the tag and check that GitHub shows it as
verified and that the repository is public.

## 6. Stop: deploy the site

Show the staged revision, the results of the site checks or that they did not
run, which release is live now and how it comes back. Ask for the OK.

Then follow items 2 and 3 of "Publish": deploy the staged directory, keep the
previous one, and follow `/ai-install.txt` once against the live site. If that
fails, tell the owner and offer to bring the previous site back.

## 7. Stop: create the GitHub release

Generate the notes with the `awk` and `printf` commands of "Publish", without
the `gh release create` at the end of that block. Show the title and the full
notes. Ask for the OK.

Then create the release, without binaries, and open it once to check it.

## 8. Report

Name the version, revision, tag, live site and GitHub release, what was checked
and what was not. Leave staged files and earlier releases in place.
