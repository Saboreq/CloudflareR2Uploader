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
- Changes to the destination on this page last until the app ends or the settings are saved, as before.
- Choosing another bucket while files are uploaded does not redirect them. Files added for the other bucket wait, say so, and start with the next upload. Without a running upload, all queued files go where the page says.
- "If the name exists" can be changed during an upload and applies to the files that follow.
- If the settings could not be read when the app started, they are read again before anything is saved.
- Names that contain Arabic or Hebrew are not split for shortening, but they keep the extension on the right, as in File Explorer.
- The total speed is that of the current file, not an average that includes waiting.

## What to test by hand

1. Upload files and folders by dropping them and with both buttons; pause, resume, cancel with and without keeping parts, retry.
2. Close the window during an upload and open it again from the tray. Exit during an upload of a large file.
3. Dark and light, and File Explorer names in several scripts.
4. Keyboard only: Tab, Enter, Space, Escape in dialogs. Narrator reads the names of buttons and rows.
5. Private memory with the window open and in the tray.

## Not finished

- Settings open with Milestone 5. Until then the app uses the settings and credentials of 1.x.
- Tray notifications, minimising to the tray and the start with Windows follow in Milestone 6.

## Measured in CI on Windows

Release build, not configured, 8 seconds after the start: 3.2 MB of private memory with `--background` and 7.6 MB with the window open. CI fails above 80 MB.
