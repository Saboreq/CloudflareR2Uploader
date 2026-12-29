# Rust and Slint Rewrite Design

**Date:** 2026-12-26
**Status:** Draft, waiting for owner approval
**Base commit:** `3636c40` (`main`)
**Target release:** 2.0.0

## Intent

The owner wants Cloudflare R2 Uploader rewritten in Rust because it should be faster and put less load on the PC, and wants a better-looking, better-organised UI. They chose Rust with Slint over a throwaway prototype and over improving the WPF app.

Everything below marked **(call)** is a decision made in this document, not something the owner asked for.

## Goals

1. Everything the current app does still works (see Feature parity).
2. Existing users upgrade in place and keep settings, credentials, history and half-finished uploads.
3. Lower memory use and faster startup than the WPF app, measured rather than assumed.
4. No .NET runtime needed on the user's PC.
5. The UI changes listed under UI.

## Non-goals

- macOS or Linux support.
- New storage features or other S3 providers.
- Restoring the upload queue after a restart. As today, saved parts are reused when the same file is added again with the same destination.
- Faster transfers. Upload speed is mostly set by the user's connection.
- Commercial code signing (Authenticode).

## Anti-goals

The rewrite has failed, even if it runs, if it:

- uses more memory than the WPF app in the same state (measured as in Baseline);
- loses or corrupts any existing user data;
- reports an upload as complete without the size and ETag checks the current app performs;
- weakens the signed-update checks.

## Constraints

- Windows 10 and 11, x64. MIT-licensed public repository.
- Slint 1.19 is used under its Royalty-free Licence 2.0, which allows desktop apps and requires attribution. The `AboutSlint` widget goes on Settings > About. The licence asks for a screen reachable from the top-level menu; Settings is a permanent header button. The "Made with Slint" badge also goes in the README, which is the public page people download from. `THIRD-PARTY-NOTICES.md` records the licence.
- User-data folder, executable name (`CloudflareR2Uploader.exe`), installer `AppId`, install folder, Run-key command, mutex and pipe names all stay the same.

## Baseline

One reading of the installed app, running about two days: 32 MB working set, 60 MB private memory, 40 seconds total CPU. That is already light, so the memory goal is a real risk. Milestone 0 tests it before the bulk of the work.

That installed copy is older than the base commit (its update file has no public key), so it is only a rough guide. The comparison baseline is a Release build of `3636c40`, using separate test data, on the same PC. The deciding number is private memory, the median of five readings after two idle minutes, with the window open and again in the tray. Working set is recorded too, but Windows can trim it, so it does not decide. **(call)**

Size of what is being replaced: about 21,000 lines of C#, 6,000 lines of XAML, 326 test methods.

## Approaches considered

| Approach | Trade-off | Outcome |
|---|---|---|
| **Rust with Slint** | Native, no browser engine, good fit for a custom design. File drop and PDF preview need Windows-specific code. | **Chosen by the owner** |
| Throwaway Rust prototype first | Cheapest way to learn whether Rust pays off, but delays the real work. | Not chosen. Its key questions became Milestone 0. |
| Keep WPF, improve the UI | Least work and risk; keeps the .NET requirement. | Not chosen |
| Rust with Tauri | Easiest styling, but runs WebView2 all the time, which works against the memory goal. | Rejected |

How to get there **(call)**: build the Rust app beside the WPF app on a `rust-slint` branch, and delete the .NET code only after parity is proven. Converting piece by piece inside the WPF app would mean maintaining a C#/Rust bridge that is thrown away at the end.

## Architecture

A Cargo workspace at the repository root:

| Crate | Owns | Replaces |
|---|---|---|
| `crates/core` | Models, settings, migration, paths, formatting, history, resume state, manifest verification. No UI, no network. | `Core` |
| `crates/r2` | R2 client, uploads, queue, browsing, bulk operations, previews, links, retry, friendly errors. | `Infrastructure.R2` |
| `crates/platform` | DPAPI, single instance, startup entry, theme detection, file drop, PDF rendering, updater, installer launch. | `Platform.Windows` |
| `crates/app` | Slint UI, view logic, tray, dialogs, the executable. | `Wpf` |
| `crates/update-signer` | Signing command-line tool. | `UpdateSigner` |

Rules:

- `core` and `r2` never depend on Slint, so they can be tested without a window.
- Slint runs on the main thread. A Tokio runtime runs network and file work. Work reaches the UI only through `slint::invoke_from_event_loop`, and progress updates are limited to about 10 per second per row.
- Every async result carries the profile generation it started with, and is dropped if the user has since switched bucket. This keeps the current `ProfileToken` rule.

Library choices **(call)**:

- **`aws-sdk-s3`** for R2. It covers multipart copy, listing and presigned links. Use path-style addressing, region `auto`, HTTPS only, unsigned payload, SDK retries off (the app has its own), and `request_checksum_calculation = WhenRequired`, so the SDK does not add checksum headers by default.
- **`windows`** crate for DPAPI, RSA verification (CNG), PDF rendering and shell work. This avoids third-party crypto code for the update check.
- **`serde_json`** for data files. Unknown fields in `settings.json` are kept and written back.
- **Slint's own `SystemTrayIcon`, `Tooltip` and `ContextMenuArea`**. The tray element covers the icon, menu and clicks but has no notifications, so `platform` shows those through a Windows API. The method is chosen in Milestone 6.

### File drop

Slint's `DropArea` does not receive files from Explorer on Windows: the 1.19.1 winit backend never forwards them. Its `on_winit_window_event` hook does see every window event, including winit's `DroppedFile`. So:

1. Use `on_winit_window_event` (feature `unstable-winit-030`, so pin Slint to `~1.19`).
2. If Milestone 0 shows that this does not work in practice, register a small native `IDropTarget` on the window handle.

winit reports each file separately and without a position, so the app groups one drop into one batch and treats the whole Upload page as the target.

### PDF preview

`Windows.Data.Pdf` renders one page at a time to an image, with previous/next page buttons. This removes the WebView2 dependency. Text selection inside PDF previews is lost; **Open** still opens the file normally. **(call)**

### Renderer

Milestone 0 compares Slint's software and FemtoVG renderers. Use the software renderer if it draws Polish, Cyrillic, Chinese, Japanese and Arabic file names correctly and scrolling stays smooth; otherwise FemtoVG. When the app is hidden to the tray, the window is destroyed, not only hidden, and preview images are released. **(call)**

## Data compatibility

Everything stays under `%LocalAppData%\CloudflareR2Uploader\`.

| File | Requirement |
|---|---|
| `settings.json` | Same field names and schema version 2. The version 1 to 2 migration is ported. |
| `credentials.bin` | Same DPAPI scope, entropy (`CloudflareR2Uploader.credentials.v1`) and both layouts (`R2CRED1`, `R2CRED2`). |
| `UploadState\*.json` | Same state ID hash and fields, so interrupted uploads resume across the upgrade. |
| `activity.jsonl` | Same fields and enum numbers. |
| `Logs\`, `PreviewCache\`, `Updates\` | Same locations. |
| `WebView2\` | No longer used. Left alone; the user can delete it. |

No file changes format, so going back to the WPF version also works. All replacements stay atomic: write a temporary file, flush, then replace. Secrets are zeroed in memory after use and never logged.

Compatibility is proven with fixture files produced by the current .NET code and checked into the Rust tests. DPAPI output is tied to a Windows user, so fixtures for `credentials.bin` cover the decrypted layout, and one local test encrypts with the .NET code and decrypts with Rust.

## Behaviour that must not change

- Multipart threshold, part size, parallelism and retry settings keep their ranges and defaults (100 MiB, 64 MiB, 4, 5).
- Overwrite policy: ask, overwrite, skip, rename.
- After upload: size check always, ETag check when the setting is on. Failure marks the item failed.
- Pause lets running parts finish. Cancel offers to keep or discard uploaded parts. Exit waits up to 45 seconds for cleanup and stays open if cleanup fails.
- Bulk downloads: three workers, `.r2partial` files, no two objects sharing a path, safe Windows names.
- Preview limits: 1 MiB text, 20 MiB images, 25 MiB PDF. HTML and SVG are shown as source and never run. XML entities stay disabled.
- Updates: manifest signature first, then version, then size and SHA-256; the installer file stays locked from verification to launch; nothing installs without consent.

## Deliberate behaviour changes

These differ from the WPF app **(call)**:

- **Delete confirmation shows the real number.** Today the app asks first, using only the visible selection, and counts the objects inside folders afterwards. The new app counts first, then asks with the true object count and size. Turning off "Ask before deleting objects" still skips the question, as it does now.
- **Settings that do nothing today start working.** "Transfer completed", "Transfer failed" and "Connection errors" are saved but never cause a notification, and "Continue the queue while minimised" is saved but ignored. In the new app, the notifications appear only when the window is hidden or minimised, are grouped per queue run, and never show object names. With "Continue" off, minimising or hiding pauses the queue; showing the window resumes it only if the app itself paused it.

The C# source at the base commit is the reference for anything this document does not describe.

## Feature parity

Parity means every item works in the Rust app:

- **Upload:** drop, browse files or folder, destination prefix, object name, overwrite policy, folder structure, queue controls, per-item controls, reuse of saved parts when a file is added again.
- **Files:** list and grid views, paging, breadcrumbs, back/up/refresh, filter, sort, multi-select, context menu, new folder, rename, move, download, download and overwrite, delete, copy key, public link, temporary link, and all current shortcuts.
- **Inspector:** Overview, Metadata, Sharing; image zoom and fit; text and PDF preview.
- **Activity:** date range, category filters, search, summary, details, CSV export, clear, retention.
- **Settings:** every existing page and option.
- **System:** tray menu and notifications, close/minimise to tray, start with Windows, `--background` and `--show`, single instance, dark/light/system theme, updates.
- **Accessibility:** full keyboard use, visible focus, screen-reader names for controls. Status is never shown by colour alone.

## UI

The current look stays: dark navy surfaces, purple accent, Inter font, compact rows, light theme. `Images/` and the `Themes/*.xaml` values are the reference. These things change.

**Upload with files queued**

```
[cloud] ● Connected · account · auto             Bucket [storage v]  [Settings]
  Upload    Files    Activity (3)
------------------------------------------------------------------------------
 [+ Files] [+ Folder]   or drop anywhere           To: assets/builds/  [Edit]
------------------------------------------------------------------------------
 Queue 5                                     [Upload all] [Pause] [Cancel all]
  ^ app-1.7.5-win-x64.zip  Uploading  part 12/19  84/148 MB  12 MB/s  5s  || x
    ==============================------------------------
  ! release-notes.md       Failed     503 SlowDown  (red row)        Retry   x
  v installer-banner.png   Completed  412 KB                      Copy link
  (list fills all remaining height; only the list scrolls)
------------------------------------------------------------------------------
 51%  ==============----------  0:11 left     1 done  1 failed  1 active
```

**Upload when empty:** one large, centred drop area with the two browse buttons, and the destination line beneath it. No queue toolbar.

1. The queue gets all remaining height and is the only thing that scrolls.
2. The drop area shrinks to a toolbar once files are queued. The whole Upload page accepts drops and highlights while files are dragged over it.
3. Destination options collapse to one line. **Edit** opens prefix, overwrite policy and folder structure. The object name field appears only when exactly one file is queued.
4. Buttons that cannot be used are hidden, not greyed out. Retry failed and Clear completed appear when there is something to retry or clear.
5. Failed rows are tinted red, and the totals use status colours next to their words.
6. File names use the available width and shorten in the middle, so the extension stays visible.
7. Section headings go from 10 to 11 px and use a lighter grey. Every text and button pair meets 4.5:1 contrast; the purple button colour is darkened slightly, because white on `#8B5CF6` is 4.23:1; `#7C4DEB`, already in the palette, gives 5.1:1.
8. The app name is no longer repeated under the title bar. The connection status takes its place.

Files, Activity and Settings keep their layout and receive items 6 and 7.

## Milestones

Each one ends in something that runs and can be checked.

0. **Prove the risky parts.** A small Slint app with the real theme, a 1,000-row list, Explorer file drop, tray icon, a PDF page and mixed-script names. Measure against the WPF app on the same PC: memory with the window open, memory in the tray, and time to first window.
   **Gate:** file drop works, and private memory is no higher than the WPF baseline both with the window open and in the tray. If either fails, stop and bring the numbers to the owner.
1. **Core and data:** models, settings, credentials, history, resume state, fixtures.
2. **R2 engine:** uploads, queue, browsing, bulk operations, links, previews.
3. **Upload screen and shell:** the first version usable for real uploads.
4. **Files and Inspector.**
5. **Activity, Settings, dialogs.**
6. **Tray, startup, single instance, updater, signing tool.**
7. **Installer, CI, docs, parity check, removal of the .NET code, 2.0.0.**

## Testing

- Port the existing test cases that cover `core`, `r2`, `platform` and the signer. Tests that only cover WPF views are replaced by tests of the Rust view logic.
- Transfer tests run against a local fake S3 server, including failures, retries, mismatched ETags and cancellation.
- The signer and verifier are checked against manifests signed by the current .NET tool, and the .NET verifier is checked against manifests signed by the Rust tool.
- A manual pass against a dedicated test bucket, never the owner's real one, before 2.0.0.
- CI on Windows runs `cargo fmt --check`, `clippy` with warnings as errors, tests, a dependency licence and advisory check (`cargo deny`), and the installer build. Existing PowerShell release-security tests are kept and adapted.

## Release and upgrade

- The installer keeps its `AppId`, silent-update parameters and restart behaviour, so 1.x installs upgrade in place. It drops the .NET check and removes the old .NET files from the install folder by explicit name.
- The app links the C runtime statically, so no Visual C++ package is needed.
- The update manifest format does not change. 1.1.0 clients that already check for updates can read it.
- **Owner action:** tagged releases need the repository variable `UPDATE_MANIFEST_PUBLIC_KEY`. Only `UPDATE_BASE_URL` and `UPDATE_PREFIX` were visible on 2026-12-26, so a tagged release would currently fail. `deploy/README.md` explains how to create the key.
- `2.0.0-rc.1` ships first. The release workflow marks a version as a prerelease only when it contains a hyphen. After the owner has used it, `2.0.0` is built and the update channel is switched to it.

## Left to the builder

Module layout inside crates, exact Slint component structure, error types, test helpers, animation details, and minor spacing, as long as the rules above hold.
