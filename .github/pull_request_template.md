## What and why

<!-- What changes, and what problem it solves. Link an issue if there is one. -->

## Checks

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets --locked -- -D warnings`
- [ ] `cargo test --locked`
- [ ] `docs/usage.md` and the field guide (`site/docs/`) match the change
- [ ] For site changes: `python3 tools/check-site.py` on a staged site
