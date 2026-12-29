# Changelog

This project follows the structure of Keep a Changelog and uses Semantic Versioning for release tags.

## Unreleased

### Added

- "Choose folder" on the Upload page: walk through the folders of the bucket, however deep they are, and pick the one files go to, or make a new one inside it.

## 2.0.0

The app is rewritten in Rust with Slint. It upgrades version 1 in place and keeps all data.

### Added

- The upload queue uses all the space on its page, the whole page accepts files, and the options for the destination are out of the way until needed.
- Notifications about finished uploads, failed uploads and connection problems. The settings for them existed, but did nothing.
- A check of licences and known flaws of all dependencies in CI, and the full licence texts in the installer.

### Changed

- .NET, WebView2 and the Visual C++ package are no longer needed. The setup removes the .NET files of version 1.
- PDF previews are shown page by page. Text in them, and in previews of text files, can no longer be selected; a button copies all text of a text file.
- Deleting counts the objects inside folders first, and then asks with the real number and size.
- "Continue the queue while minimised" now does what it says.
- The installed folder no longer contains the README.
- The .NET source code of version 1 is removed. It stays available in the tag `v1.1.0`.
- The version in `Cargo.toml` is the only one. A release tag has to match it.

### Security

- Update manifests are signed and checked with a Rust tool that has the same commands and file format.
- In the release workflow, only the step that creates the GitHub Release receives the token that can write to the repository.

## 1.1.0 and earlier

### Added

- Multi-selection, current-page filtering, stable typed sorting, selection summaries, and Explorer-style browser commands.
- Preflighted bulk file/folder downloads and permanent bulk deletion with overlap deduplication, cancellation, progress, conflict handling, and safe local path mapping.
- Public URL copying, temporary SigV4 download links, Preview and Properties details, and bounded session preview caching.
- Tray-owned application lifetime, close/minimize-to-tray behavior, per-user startup registration, and named-mutex/named-pipe single-instance activation.
- GitHub CI, tagged-release automation, dependency update configuration, repository hygiene, and release documentation.
- A per-user single-EXE Inno Setup installer with desktop/Start menu shortcuts, Windows uninstall registration, in-use file handling, and in-place upgrades.
- Consent-based automatic update checks using a versioned Cloudflare R2 installer plus an HTTPS manifest, size, and SHA-256 verification.
- Reproducible Cloudflare R2 update publishing scripts and manifest schema.

### Changed

- Release packages now include required managed dependencies and WebView2 loader files instead of enforcing an artificial one-executable layout.
- Generated build outputs are no longer tracked.

### Security

- HTML and SVG previews remain source text, XML external entities are disabled, preview downloads are bounded, and signed URLs are not logged or persisted.
