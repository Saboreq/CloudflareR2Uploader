# Milestone 6: Tray, notifications, single instance, updates and signing tool

**Goal:** the app lives in the tray as 1.x does, tells the user what happened while the window was hidden, and updates itself with the same checks. A Rust tool signs the updates.

## Steps

- [x] Tray menu with all entries of 1.x and the current status. The menu does not change while it is open.
- [x] Minimise to tray, close to tray, start minimised, `--background`. The window opens again where it was.
- [x] "Continue the queue while minimised": hiding pauses, showing resumes only what the app itself paused.
- [x] Notifications for completed and failed uploads, connection errors, updates, and "Still running".
- [x] Changes of the light or dark colours of Windows are followed while the app runs.
- [x] Sign out, shutdown, and an installer that asks the app to close: never held up, and credentials are forgotten if the settings say so. What a crash left behind is removed at the next start.
- [x] Single instance: a second copy never gets lost while the first one starts or ends.
- [x] Updates: check, download, and installation, against a test server in the tests.
- [x] `crates/update-signer`, checked against the .NET tool.
- [x] The proxy settings of Windows, for R2 and for updates.
- [ ] Settings page for updates (`App::refresh_updates` is empty until then).

## Choices

- **Notifications belong to the tray icon** (`Shell_NotifyIcon`), as in 1.x. Windows 10 and 11 show them like any others. They need no Start menu shortcut, no entry in the registry and no further part of Windows in memory, so they work for an installed copy and for a loose one. The newer kind needs an identity that comes from a shortcut or the registry, and its clicks need a COM server to be reliable.
- The icon and its hidden window belong to Slint, which has no notifications. The app finds that window by its class name and listens to it. The names are private to Slint 1.19, so the self test checks on Windows that a notification is accepted, and a wrong name is logged.
- The same window hears about the end of the session and about changed colours. It is a real top-level window, because others do not get these messages.
- One notification per run of the queue. If anything failed, the failure is reported. If R2 could not be reached, that is said instead.
- "Update available" also appears while the window is open, as in 1.x, but now only if tray notifications are on at all.
- "Check for updates" in the tray opens the settings and starts the check. 1.x only opened the settings.
- "Start with Windows" in the tray also changes the saved setting, so that the Settings page shows the same.
- The update address and public key come from `update-source.json` next to the program, as in 1.x. Nothing is compiled in. Without a valid file, updates are off, and a check the user asked for says so.
- Updates are downloaded with the HTTP client of the R2 engine, so there is no second one. The whole milestone makes the Windows release build 227 KB larger (26.1 to 26.3 MB). It follows at most five redirects and refuses every address without HTTPS before it connects.
- The installer is locked and checked before the uploads are stopped, and stays locked until it runs. In 1.x the uploads were stopped first, even if the installer was then refused.
- The app starts the installer directly, without the shell.
- Test servers keep addresses with HTTPS. Only the last step, the connection, goes to a plain server on this PC, and only for host names of running test servers. So the test program checks addresses as strictly as a release.
- The signing tool checks its own signature before it writes the manifest.
- The signing tool ignores spaces at the end of the product name and description of the installer, because Inno Setup adds them. The .NET tool compares them exactly, although `Build-Release.ps1` already trims them.
- **Proxy:** `uploader_platform::proxy::for_url` finds the proxy for one address: first the variables `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, then the setup script or detection of Windows, then the manual settings with their exceptions. The R2 engine gets it as a function, so it stays free of Windows code.
- The proxy is looked up before each request, on a thread that may block. Open connections are kept while the answer stays the same. So a change in Windows applies to the next request.
- Detection gets 3 seconds and a setup script 10. After that the manual settings count, or a direct connection. A failure is remembered for 2 minutes (detection) or 15 seconds (script). A late answer is used from the next request on.
- A setup script gets only the host, not the name of the object.
- This PC itself is never reached through a proxy, and nor is any address without HTTPS.
- A proxy that wants a password gets one only from the address in the variable, such as `http://name:password@proxy:8080`. 1.x set no credentials for proxies either. The app then says that the proxy asks for a password, and does not try again.
- Addresses of proxies are never logged, because they may contain a password.

## What CI should do

1. Before `cargo test`: `Fixtures.exe signing-keys target/exchange/signer`. The test `signing.rs` finds the keys there through `DOTNET_CHECK_DIR`, and does nothing without them.
2. After the tests: `Fixtures.exe verify-signed target/exchange/signer`. This also compares the bytes of the manifest.
3. Start `CloudflareR2Uploader-test.exe --end-session --background` with an empty `R2_TEST_DATA`. It must end by itself with code 0 within 30 seconds, and `credentials.bin` must be gone afterwards.

## To test by hand on Windows

1. **Tray:** right-click the icon. Compare the entries with 1.x. Start an upload and leave the menu open: it must stay open. Open it again: the status is new.
2. **Notification:** start an upload and hide the window. A notification appears when it is done. Click it: the window comes to the front. Repeat with the network turned off, and once without a Start menu shortcut.
3. **Minimise:** move and resize the window, minimise it, and open it from the tray. It must be where it was. Repeat with a maximised window, and with a second screen that is unplugged in between.
4. **Pause:** turn off "Continue the queue while minimised", start a large upload, minimise, wait, and restore.
5. **Colours:** choose the theme "System" and switch Windows between light and dark, with the window open and hidden. The title bar must follow too. Then choose "Dark" and switch again: nothing may change.
6. **Second start:** start the app again while it is hidden, minimised, and behind another window. The first window must come to the front each time. Choose Exit and start it again at once: one copy must be running afterwards.
7. **Start with Windows:** turn it on in the tray, sign out and in. Only the icon appears. Turn it off, and check that the entry in the Task Manager is gone.
8. **Shutdown:** start a large upload and restart Windows. There must be no "This app is preventing shutdown". Start the app, add the same file, and the upload continues.
9. **Forget credentials:** turn on "Forget credentials on exit" and sign out. `credentials.bin` must be gone. Then end the app in the Task Manager while it has credentials, and start it: it asks for them.
10. **Setup by hand:** run the setup while the app is only in the tray. The app must close by itself.
11. **Update:** needs two signed builds and a test channel. Check, download, "Later", then install, once with an upload running. The app must close, and the new version opens by itself.
12. **Signing tool:** sign with a throwaway PFX made by OpenSSL as in `deploy/README.md`, and check the result with the .NET tool.
13. **Proxy:** behind a real proxy, once each with a manual proxy, a setup script and automatic detection: test the connection, upload a file, check for updates. Add the R2 host to the exceptions while the app runs: the next request goes directly. Then use a proxy that needs a password: the app must say so.
14. **Start without a proxy:** with "Automatically detect settings" on, which is the default, the status must change to "Connected" about as fast as with it off.

## Not finished

- The test in CI that drags files with a simulated mouse does not get through on the build machine. It does not hold up the build. Dragging from Explorer has to be tried by hand.
- If a setup script or the settings name several proxies, only the first one is used. There is no switch to the next one when it does not answer.
- SOCKS proxies are not supported. A SOCKS entry in the settings of Windows or in a variable is ignored.
- The app cannot sign in to a proxy with the Windows account.

## After the review

- Installing an update asks about unsaved settings, a job on the Files page and uploads, like an exit does.
- A failed check keeps an update that is known or downloaded.
- Known limit: if the settings cannot be read, "Forget credentials on exit" is not known either and does not happen.

## State

Ready for testing. The code was tested on Windows in CI with ed879bc (run 52549038508): unit tests and the whole self test.
