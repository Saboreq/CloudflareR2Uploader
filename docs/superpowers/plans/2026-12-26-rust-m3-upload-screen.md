# Milestone 3: Upload screen and shell

**Goal:** the first version that can be used for real uploads. Executable `CloudflareR2Uploader.exe` from `crates/app`.

## Steps

- [x] Platform: window dialogs, clipboard, opening links and folders, dates and names in the user's language, single instance, startup entry, file drop. Other systems get stand-ins, so that the app can also be built and tried on Linux.
- [x] Theme, icons (made from the geometry in `Themes/Icons.xaml`) and controls. All text has a contrast of at least 4.5:1 on every background it is used on.
- [x] Header: connection, account, bucket. The app name is only in the title bar.
- [x] Upload page: one large drop area while the queue is empty; otherwise a toolbar, the queue with all remaining height, and the totals.
- [x] Questions and messages inside the window; short messages in the corner.
- [x] Close to tray, exit with the question about parts and the 45-second wait.
- [x] A separate test program, and a CI check that the normal one contains nothing of it.
- [x] A self test that uses the real app against a fake R2 server on Windows and saves screenshots in both themes.

## The test program

`CloudflareR2Uploader-test.exe` is built with the feature `test-build`.

| | |
|---|---|
| `R2_TEST_DATA` | Its data folder. Required, so that it can never touch the real one. |
| `R2_TEST_INSTANCE` | Separates this copy from others. |
| `--demo` | Starts its own fake R2 server and writes settings and credentials for it. |
| `--self-test <folder>` | Uses the app by itself and saves screenshots. |

## Choices

- The window is destroyed when it is hidden, and created again from the same state. Questions stay open in between.
- "Cancel all" and exiting ask about uploaded parts only if a large file is being uploaded.
- An answer about an existing object can be used for all other files of the same run. Closing the question stops the queue.
- Changes to the destination on this page last until the app ends or another bucket is chosen, as before.
- Names that contain Arabic or Hebrew are not split for shortening, but they keep the extension on the right, as in File Explorer.
- The total speed is that of the current file, not an average that includes waiting.

## Not finished

- Settings open with Milestone 5. Until then the app uses the settings and credentials of 1.x.
- Tray notifications, minimising to the tray and the start with Windows follow in Milestone 6.
