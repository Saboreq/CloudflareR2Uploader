# Milestone 7: Release

**Goal:** version 2.0.0 can be built, checked, signed and published, and upgrades version 1 in place. The .NET code was removed in a commit of its own: see `2026-12-26-rust-m7-removal.md`.

## Steps

- [x] Setup program: installs the Rust program and its licences, removes the files of 1.0.0 and 1.1.0 by name.
- [x] `build/Build-Release.ps1` builds, checks and packs the Rust program. `deploy/Publish-CloudflareUpdate.ps1` signs with the Rust tool.
- [x] CI and release workflow, `deny.toml`, list and texts of the licences.
- [x] Tests of the release rules and of the release scripts adapted.
- [x] README, changelog, release and update guides.
- [ ] Icon, version and manifest inside the program: `crates/app/build.rs` (drafted as a patch for the lead). Without them the release build stops.
- [ ] `crates/update-signer` (Milestone 6). Without it the build with an update address stops.
- [ ] After the merge: run `build/Write-ThirdPartyNotices.ps1` again, because other milestones add packages.
- [ ] New screenshots in place of `docs/images/cloudflare-r2-uploader.png` and `Images/`, from the CI artifact.
- [ ] First run of both workflows on Windows.
- [ ] Parity check by a person on Windows, then the removal.

## Names other parts rely on

| Name | Meaning |
|---|---|
| `UPDATE_BASE_URL`, `UPDATE_PREFIX`, `UPDATE_MANIFEST_PUBLIC_KEY` | Repository variables. Only `release.yml` reads them. |
| `-UpdateBaseUrl`, `-UpdatePrefix`, `-UpdateManifestPublicKey`, `-RequireSignedUpdate` | Parameters of `Build-Release.ps1`. The first and third default to `CLOUDFLARE_R2_UPDATER_BASE_URL` and `CLOUDFLARE_R2_UPDATER_MANIFEST_PUBLIC_KEY`, as before. |
| `update-source.json` | Beside the program, with `manifestUrl` and `manifestPublicKey`, as in 1.x. The app reads it when it runs; nothing about updates is compiled in. No file means no updates. |
| `<base>/<prefix>/manifest.json` | The manifest address the build writes into that file. |
| `crates/update-signer/Cargo.toml` | A workspace member with exactly one program. Commands, options, output and exit codes as in the .NET tool. |
| `/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /UPDATE=1` | How the updater starts the setup. `/UPDATE=1` opens the app again with `--show`. |

## Choices

- **The version is the one in `Cargo.toml`.** The program compares it with the update manifest, so a build under any other number would be wrong. A tag that differs stops the build. CI builds carry the same number, but have no update address.
- **Old files are removed after the new program is in place**, not before, so a setup that fails early leaves a complete version 1. It happens only where version 1 is found. The names come from installing the published 1.0.0 and 1.1.0; a build of the last .NET code has the same files.
- **The README and the screenshot are no longer installed.** The licences are, with their full texts.
- **The setup contains exactly the expected files.** The build stops if there is one more or one less.
- **Static C runtime:** `.cargo/config.toml` asks for it, and `build/PeImports.ps1` proves it: it reads the import and delay-import tables of the finished program and stops at `VCRUNTIME`, `MSVCP`, `ucrtbase` or `api-ms-win-crt-*`. No `dumpbin` needed.
- **Cargo names the program it built.** The scripts read the path from Cargo's messages. The security tests use the same way to put a watcher in front of the real signing tool.
- **Signing stays on the owner's PC.** The release workflow builds and creates the GitHub Release, and never sees the private key.
- **Allowed actions are the same three as before.** Rust comes with the Windows and Linux runners. `cargo-deny` is downloaded by version and SHA-256.
- **No Cargo cache.** The value of a caching action could not be checked with `gh api` from here. A cache would also be one more way into a release build.
- **`release.yml` gives the write token only to its last step**, and Git no longer keeps it in the checkout. About 300 packages run code while they are compiled.
- **The tests of the release rules stay in .NET**, as a small test project that needs nothing from `src`. Its assembly is also the stand-in for a setup program in the PowerShell tests.
- **`chrono` is on the ignore list of `deny.toml`** (RUSTSEC-2026-0543: no longer maintained, no known flaw). Slint 1.19 uses it too, so replacing our own use would not remove it.

## Going back to version 1

Run the setup of 1.1.0. It installs into the same folder and reads the same data. It needs the .NET 10 Desktop Runtime. `LICENSE` and two files in `licenses` stay behind and do no harm. Running the setup of version 2 later works again.

## What to test by hand on Windows

- [ ] Upgrade from 1.1.0 while it runs in the tray, by double-clicking the setup, and once through **Download and install** in 1.1.0.
- [ ] After it: settings, credentials, history, an unfinished upload, desktop and Start menu entries, start with Windows.
- [ ] The install folder has none of the old files, and a file you put there yourself is still there.
- [ ] A PC without .NET and without the Visual C++ package.
- [ ] Back to 1.1.0, and forward again.
- [ ] Uninstall: the data stays.
- [ ] Properties of the program show the version and icon; sharp text after moving the window between screens with different scaling.

## Steps for the owner, in this order

1. Merge, and wait until **CI** is green on `main`. Take the setup from the artifact `cloudflare-r2-uploader-windows` and go through the list above. This build has no update address.
2. Create the signing key on your own PC, outside the repository: the two `openssl` commands in `deploy/README.md`. Keep the PFX and its password in two safe places. Without them, installed copies can no longer be updated.
3. Print the public key with `export-public-key` (same guide), and save it under **GitHub > Settings > Secrets and variables > Actions > Variables** as `UPDATE_MANIFEST_PUBLIC_KEY`.
4. On the same page, check `UPDATE_BASE_URL` and `UPDATE_PREFIX`. Together they have to give the address version 1 already uses: `https://downloads.saboreq.xyz/cloudflare-r2-uploader/manifest.json`. Otherwise people with version 1 never see the update.
5. Check the update channel: the bucket exists, the domain is connected, and `*/manifest.json` is not cached.
6. Test real uploads, downloads, moving and deleting with a separate test bucket and a key that can reach only that bucket.
7. Test the whole update with another prefix, so that nobody is offered anything:
   1. Run `deploy/Publish-CloudflareUpdate.ps1` with `Version = '2.0.0-rc.1'` and `Prefix = 'cloudflare-r2-uploader-test'`.
   2. Install 1.1.0, change `manifestUrl` in its `update-source.json` to the test address, and update from inside the app.
8. Publish the release candidate: `git tag v2.0.0-rc.1`, `git push origin v2.0.0-rc.1`. The workflow creates a GitHub prerelease. Do **not** publish it to the update channel: that would offer it to everyone.
9. Use it for a while. Confirm parity with the list in the design.
10. Have the .NET code removed as `2026-12-26-rust-m7-removal.md` describes, with green CI.
11. Set `version = "2.0.0"` in `Cargo.toml`, update `Cargo.lock` and `CHANGELOG.md`, merge, and push the tag `v2.0.0`.
12. Download the setup from the GitHub Release and publish exactly that file with `Publish-CloudflareUpdate.ps1 -SkipBuild -InstallerPath <file>`. From then on, 1.x and the release candidate offer 2.0.0.

## Known limits

- 1.0.0 was a 32-bit setup, so its uninstaller (`unins000.exe` and `.dat`) stays in the folder after an upgrade, also from 1.0.0 to 1.1.0. Windows uses the right one.
- Uninstalling leaves the "start with Windows" entry, as in version 1.
- Twelve packages contain no licence file. `licenses/Rust-packages.txt` lists them with the licence they state.
- Text in the preview of a text file cannot be selected with the mouse, as it could in version 1. The list draws only the visible lines, which keeps large files fast. The copy button takes all of the text.
- A panic in the app's own code (callbacks, timers, tasks, uploads) is logged and becomes a message, and the app goes on. A panic inside Slint, its window library or a system library still ends the app, because nothing says in what state they would be. Unfinished uploads can be continued after the next start, as after a power cut.

## After the comparison with version 1

- A file that is tried again keeps its object key and its bucket profile. If the bucket name of that profile was corrected in the settings, the new name is used. Files for another profile are uploaded in a run of their own after the current one.
- Copies made for "Open" are deleted when the app ends, or at the next start if they were still open then. They take at most 100 MB next to the newest one.
- The keys of the whole window (Alt+U, Alt+B, Alt+A, Alt+O, Alt+D, Alt+P, Ctrl+comma, and Ctrl+O and Ctrl+Shift+O on the Upload page) are read from the window's own events, so they do not depend on the focus. They do nothing behind a question or the settings.

## State

Ready for testing. With 74ed3a8 all runs on Windows were green: CI 52555095742 and Rust 52555095714. The first one installed the published versions 1.0.0 and 1.1.0, upgraded both, went back to 1.1.0 and forward again, upgraded while version 1 was running, updated with `/UPDATE=1`, closed a running version 2, and uninstalled. The data stayed the same byte for byte in every upgrade, and all buckets were there at the end.

Steps 2 to 4 of the owner's list are done. Still open:

- By hand: the look of the tray menu, Narrator, a real sign-out of Windows, a PC without .NET, and moving the window between screens with different scaling.
- Steps 5 to 12 of the owner's list. The real update address was not tested.

The .NET code is removed (step 10), before the release candidate instead of after it, as the owner decided. The owner also decided to release 2.0.0 on GitHub at once, without the release candidate of steps 7 to 9. The update channel still offers 1.1.0 until step 12.

### Tested on the owner's PC with 473c8a5

- Upgrade from 1.1.0 while it ran in the tray: settings, credentials, shortcuts and the startup entry stayed, and the old files are gone. The first start removed history older than the 30 days in the settings.
- Real buckets, reading only: connecting, changing the bucket, the list of files, and the details of an object.
- Real drag and drop: one file, files with a folder, names in several scripts, a PDF, 400 files at once, a cancelled drag, and again after the window was hidden and reopened.
- Tray icon: left-click, tooltip, "Still running", finished, failed and offline notifications, and a click on them. The taskbar was a stand-in, so the menu itself did not open.
- The messages of a sign-out during an upload of 60 MB: the app ended at once, and after a restart it went on with part 5 of 12.
- Shortcuts, AltGr with a Polish keyboard, Retry after a change of the bucket, and the "To:" line.
- A separate real bucket, `r2-uploader-test`, with a key for that bucket only: uploads in one piece and in parts, a name with Polish letters, "Keep both", the text preview, a download that is the same byte for byte, rename (also to a taken name), a new folder, move, a temporary link, delete with Cancel and with confirmation, and deleting a folder with 7 objects. An upload of 60 MB went on with part 7 of 12 after the messages of a sign-out. The bucket was empty at the end.
- Not a fault of the app: "Progress was not saved" (os error 32) appeared while the test script itself had the progress files open. It did not appear in the run that left them alone. Another program that holds these files could cause the same; the upload still finishes, but temporary files stay behind.
