# Releasing

Release tags must be `vMAJOR.MINOR.PATCH` or a strict SemVer prerelease such as `v1.2.3-beta.1`. Release work requires Windows, Rust with the Visual Studio C++ build tools, PowerShell 7+, and Inno Setup 6.7.1. The tests of the release rules also need the .NET 10 SDK. A version with a hyphen becomes a prerelease on GitHub.

## Configure the trusted update source

Before the first signed release, the repository owner must generate a password-protected RSA PFX outside the repository. The private key, PFX, and password must never enter source control, command arguments, logs, packages, workflow secrets, or artifacts. Follow [the update-channel guide](../deploy/README.md) to export the public SPKI with `export-public-key` while the password exists only in `UPDATE_SIGNING_CERTIFICATE_PASSWORD` in the publishing shell.

Store the exported base64 SPKI in the repository variable `UPDATE_MANIFEST_PUBLIC_KEY`. Store the public HTTPS origin in `UPDATE_BASE_URL`; optionally set `UPDATE_PREFIX`. Tagged builds require the URL and public key as a pair and fail closed if either is absent. Ordinary CI supplies neither and performs no publication.

Manifest signing authenticates the manifest and installer digest. It does not replace Authenticode signing of the Windows executable; Authenticode is a separate defense-in-depth option.

## Build and tag

1. Set `version` under `[workspace.package]` in `Cargo.toml`, run `cargo build` so that `Cargo.lock` follows, and move the entries in `CHANGELOG.md` under the new version. The tag has to match this version, otherwise the build stops.
2. If dependencies changed, run `.\build\Write-ThirdPartyNotices.ps1` and read what it changed.
3. Run the same build as the release workflow:

   ```powershell
   .\build\Build-Release.ps1
   ```

4. Try `dist\CloudflareR2Uploader-v<VERSION>-Setup.exe`. `dist` contains exactly one release file. The script itself checks that the setup contains only the program, `LICENSE`, `THIRD-PARTY-NOTICES.md`, the `licenses` folder and, for a build with updates, `update-source.json`. It also stops if the program needs the Visual C++ runtime, or states the wrong version.
5. Merge, wait until CI is green on that commit, then create and push the tag:

   ```powershell
   git tag v1.2.3
   git push origin v1.2.3
   ```

The tagged-release workflow validates the tag, runs the tests, builds and checks the program and the setup, runs the tests of the release rules and the PowerShell release-security harness, and creates a GitHub Release containing only the setup EXE. It never signs or publishes an update: the private key exists only on the publisher's PC.

Verify a downloaded installer on Windows:

```powershell
(Get-FileHash .\CloudflareR2Uploader-v1.2.3-Setup.exe -Algorithm SHA256).Hash.ToLowerInvariant()
```

## Publish the Cloudflare update

Publish the exact reviewed GitHub Release asset with `deploy\Publish-CloudflareUpdate.ps1 -SkipBuild`. Pass the password-protected PFX path and the environment-variable name `UPDATE_SIGNING_CERTIFICATE_PASSWORD`; never pass the password value itself. Use the deployment guide's caller-side `try`/`finally` wrapper because parameter binding occurs before the script body and can otherwise bypass its internal cleanup.

The publisher consumes the named password, validates release notes as at most 8,000 Unicode scalar values, snapshots the installer, signs with the tool in `crates/update-signer`, uploads the installer under a content-addressed `<sha256>-<installer-name>` key, and writes the signed `manifest.json` last. It streams authenticated R2 read-back through exact byte and time limits and performs bounded public HTTPS read-back of both installer and manifest before reporting success. Wrangler remains fixed at `wrangler@4.120.0`.

## Prereleases and the update channel

A build from a tag looks for updates at the address in the repository variables. Everyone who has the app installed is offered whatever version the manifest there names, prereleases included. So do not publish a prerelease to the normal channel. Share it as a GitHub prerelease, and publish only the finished version. People with `2.0.0-rc.1` are then offered `2.0.0`.

Versions 1.0.0 and 1.1.0 check the size and SHA-256 of the setup, but contain no public key and do not check the signature. Their users are protected by HTTPS and by who may write to the bucket until they have version 2.

## Going back to an older version

The app never offers an older version. To withdraw a bad release, publish a corrected higher version. A user can run the setup of an older version by hand; it replaces the program and keeps the data.

## Safe key rotation

First release a transition client that embeds the new public key, but publish its manifest with the old PFX so installed clients can authenticate it. Only after that transition is adopted may the owner change `UPDATE_MANIFEST_PUBLIC_KEY` and sign later manifests with the new PFX. Retain the old key through the transition window and never publish an unsigned fallback.

This planned rotation procedure applies only while the old private key remains controlled and trustworthy. If the PFX or private key is lost or compromised, immediately suspend publication: the compromised key must not sign another manifest, and clients must not trust a release authenticated only by that key. Distribute an independently trusted, manual client release that embeds the new public key through an authenticated channel such as a manually verified GitHub Release. Do not resume publication until users have established trust in that replacement client; never use the compromised PFX as a transition key.

## Failure and recovery

If verification fails after `manifest.json` was uploaded, the release may already be live. Do not retry blindly, overwrite a content-addressed installer, reuse a tag, or publish a different installer under the same version.

Perform the deployment guide's authenticated inspection: download the manifest through authenticated R2 access and a cache-busted public HTTPS request, authenticate both copies with the configured public key, and compare them byte-for-byte. Download the referenced installer through both paths, compare it byte-for-byte with the exact reviewed GitHub Release asset, and run `verify-installer` for each copy. If every check agrees, treat the release as live. Otherwise preserve the evidence, stop publication, correct the channel, and recover with a higher version.
