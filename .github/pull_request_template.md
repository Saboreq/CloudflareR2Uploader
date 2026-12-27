## Summary

Describe the user-visible and architectural changes.

## Testing

- [ ] `cargo fmt`, `cargo clippy` and `cargo test` are clean
- [ ] `build/Build-Release.ps1` completed, if the build, installer or dependencies changed
- [ ] Relevant manual smoke checks completed

## Screenshots

Add before/after screenshots for UI changes, or explain why none apply.

## Security and privacy

- [ ] No credentials, signed URLs, private object data, or local paths were committed
- [ ] Network and filesystem work stays off the UI thread
- [ ] Logs and errors remain sanitized

## Compatibility and hygiene

- [ ] Changes keep the Rust and Slint architecture: `core` and `r2` do not depend on the interface
- [ ] Existing settings, credential, and multipart-state migration readers remain compatible
- [ ] No generated `target`, `bin`, `obj`, `dist`, test-result, or release files are included
