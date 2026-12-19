## Summary

Briefly describe what changed and why.

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked --all-targets`
- [ ] `python3 tools/check_docs.py`
- [ ] `python3 tools/package.py --output target/candidate`
- [ ] `python3 tools/test_installer.py`

## Safety and hygiene checklist

- [ ] Every `unsafe` block includes a `// SAFETY:` proof.
- [ ] No personal usernames, emails, hostnames, local paths, credentials, or private captures were committed.
- [ ] Shared files (`src/themes/suite.rs`, `src/ui/chrome.rs`, `tools/suite.py`, `tools/check_docs.py`, `tools/crate_notices.py`, `themes/`) stay synced with Hogwatch where applicable (`python3 tools/sync_themes.py ../hogwatch --check`).
- [ ] Security boundaries (OSC 52 gating, close confirmation, cleanup review, and peer-authenticated launch routing) remain intact.
