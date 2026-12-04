## Summary

<!-- What does this PR change, and why? -->

## Verification

<!-- Be explicit about what actually ran vs. what only compiled. -->

- [ ] **Real hardware tested** (list desktop OS + phone model/OS):
- [ ] **Synthetic fixture / unit tests verified**:
- [ ] **Compile-checked only** (if applicable, e.g. cross-target):

## Quality Gate

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] Architectural boundaries respected (platform APIs stay in `crates/video` & `crates/audio`; `pantul-core` has no internal deps; UI thread does no blocking I/O)
