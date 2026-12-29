# Contributing

Development requires Windows 10 or 11, Git, Rust from [rustup.rs](https://rustup.rs), and the Visual Studio Build Tools with **Desktop development with C++**. `rust-toolchain.toml` names the exact Rust version. Building the setup program and running the security harness also requires PowerShell 7+ and the reviewed Inno Setup 6.7.1 toolchain. The tests of the release rules under `tests` need the .NET 10 SDK; the app itself does not.

The app is written in Rust with Slint. The README lists the crates under `crates`. `core` and `r2` never depend on Slint, so they can be tested without a window.

Run the normal developer checks from the repository root:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Run the same tests, checks, and installer packaging used by CI with:

```powershell
.\build\Build-Release.ps1
```

After adding, removing, or updating a dependency, run `.\build\Write-ThirdPartyNotices.ps1`, which rewrites the list in `THIRD-PARTY-NOTICES.md`, and `cargo deny check` (version 0.22.3). `deny.toml` names the accepted licences. The build stops while the list is out of date.

The release script must remain the canonical packaging entry point. Keep the PowerShell 7 security harness after the build in both workflows, keep workflow permissions least-privilege, and pin external build actions and tools to reviewed immutable versions.

Pull requests should be focused, explain behavior and security impact, and add deterministic tests for changed logic. Include before/after screenshots for visible UI changes. Preserve settings, credential, and multipart-state migration readers when changing current schemas, because they support existing installations. Files written by version 1 are test data in `crates/core/tests/fixtures`.

Never commit R2 credentials, signing private keys or PFX files, signing passwords, signed URLs, bucket data, local settings, logs, preview-cache content, generated manifests, `target`, `bin`, `obj`, `artifacts`, or `dist` output. Use ephemeral keys and synthetic object data in tests. Keep commits reviewable and avoid unrelated formatting or dependency churn.
