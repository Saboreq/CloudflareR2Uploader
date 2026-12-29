# Milestone 5: Activity and Settings

**Goal:** the Activity page and the settings of 1.x, complete, inside the main window.

## Steps

- [x] Activity: date ranges, filters with the number of errors, search, days with summaries, totals, details, CSV export, clearing with a question, unread count on the tab, and new entries while the page is open.
- [x] The settings as a layer above the page, with all seven sections and every option of 1.x.
- [x] A draft of the settings that needs no window: checks, unsaved changes, bucket profiles and changed credentials, with unit tests.
- [x] Connection test with what was typed, before it is saved.
- [x] Startup entry on save. A failure is reported and the switch goes back.
- [x] Updates section for every state of an update. The work behind it is Milestone 6.
- [x] About section with version, licence, repository, folders and the Slint attribution.
- [x] Applying settings: see "Applying settings" below.
- [x] Self test for both pages, with screenshots in both themes.

## Choices

Activity

- Days and date ranges follow the local time zone. 1.x started a range at midnight UTC.
- Rows and days have the same height, so that the list knows its length and thousands of entries stay fast. The list belongs to the window and is freed with it.
- Entries that arrive while the page is visible do not count as unread. In 1.x they did, until the page was opened again.
- A click or the arrow keys show the details of an entry below the list. "Copy details" copies them as text.
- An empty list says whether nothing matches or nothing has happened yet. Export and Clear are hidden when there is nothing to export or to clear.

Settings

- The Application options that 1.x repeated on the Transfers page are only on the Application page.
- The Connection page also has the bucket name, and the choice of the profile if there is more than one. In 1.x a new profile led to this page, which had no field for its name.
- Choosing a profile here only chooses what is edited. A new profile is in use once it is saved. If the one in use is removed, another one takes its place. In 1.x every edit put the edited profile into use.
- A profile that was not touched cannot block saving, so a new installation can change its theme before a bucket is set up. A problem in a profile that is not selected blocks saving and is marked in the list.
- "Forget credentials" has a button. 1.x had the function, but no way to reach it.
- Editing the connection removes the result of the last test.
- A link expiry that is not in the list, from an edited file, is offered as well and kept.
- A control that gets the keyboard is scrolled into view.
- Save is off while something is wrong, and the section with the problem is marked.
- The dot next to Updates appears only when there is an update. In 1.x it was always there.

## Applying settings

- Only a change of the bucket in use or of its credentials checks the connection and loads the Files page again. The destination on the Upload page always goes back to the settings.
- If the settings cannot be written, the credentials on the disk are left alone too, because they belong to the old settings.
- Turning off "Save credentials" also clears the state "credentials could not be read". Turning it on again would have failed after that.
- Credentials of a removed bucket no longer come back when an unreadable credential file becomes readable.
- A shorter retention removes old entries at once.

## Test by hand

- Export through the Windows dialog, and open the file in a spreadsheet program.
- Start with Windows: turn it on and off, and look at the entry in Task Manager.
- Open logs, data folder and repository.
- The page with a screen reader, and at 125% and 150% scaling.
- Type a new secret, hide the window, open it again, and save.

## Not finished

- The text of a secret inside a field of the window cannot be zeroed, only released. The app's own copies are zeroed.

## After the review

- The startup entry of Windows decides what the switch shows. It is written only if the user changes the switch.
- If the settings could not be read when the app started, the history is not shortened and no update check runs.
- After a save that failed, credentials are written together with the next settings that can be written.
- Saving keeps destination edits on the Upload page, unless one of the destination settings changed.

## State

Ready for testing. The code was tested on Windows in CI with ed879bc (run 52549038508): unit tests and the whole self test.
