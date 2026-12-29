# Milestone 4: Files and inspector

**Goal:** everything the Files page and the inspector of 1.x can do, with a delete question that has the true numbers and previews that leave no memory behind.

## Steps

- [x] List and grid, pages, breadcrumbs, back, up, refresh, filter, sort (list and column headers).
- [x] Selection with mouse, Ctrl, Shift and keyboard; context menu; all shortcuts of the 1.x page.
- [x] New folder, rename, move, delete, download, download and overwrite, copy key, public link, temporary link.
- [x] A bar with progress and Cancel for longer work. Entries in the history. A message that lists what failed.
- [x] Inspector with Overview, Metadata and Sharing; details of a selection of several items.
- [x] Previews: pictures with zoom, text, and PDF pages with previous and next.
- [x] Pictures and PDF pages are decoded in a second process.
- [x] The self test uses all of this and saves screenshots.

## The preview process

The program starts itself with a hidden argument, handled before anything else in `main`. The file goes in over stdin, and pixels come back over stdout (`inspector/worker.rs` describes the format). Nothing is written to disk or to the command line.

It ends when the preview closes or changes, when the window closes, after 20 seconds without an answer, and by itself when the app is gone. For a PDF with several pages it stays, so that turning a page is quick. A picture is at most 1600 pixels long, and a decoder may use at most 512 MB.

## Choices

- One job runs at a time. Browsing goes on meanwhile, and it continues while the window is closed. Closing the window during a job keeps the app in the tray.
- Cancelling during the count asks nothing and deletes nothing.
- A name that is taken is reported in the same dialog, so that the text does not have to be typed again.
- After a rename or a new folder the new item is selected. After "up" and "back" the folder you came from is selected.
- "Download and overwrite…" asks for a file if one object is selected, and otherwise for a folder.
- Closing the question about an existing file stops the download.
- Text previews are lines, not a text field, because one megabyte in a text field is slow. "Copy text" copies all of it.
- "Open" exists only for pictures and PDF files. A copy goes to `PreviewCache`, is kept for one day, and is refused if its name is not that of a picture or a PDF.
- With the inspector closed, nothing is fetched for it. 1.x did that anyway.
- 1.x stored a panel width of 360 but always drew 380. A stored 360 therefore counts as the default of 380.
- As in 1.x, the list does not refresh itself after an upload. F5 does.
- The extra facts from a picture ("From the file") are a chosen list of Exif fields with readable names.
- Creating a folder below a prefix that begins with "/" is refused. 1.x created it in another place.

## To test by hand on Windows

- [ ] PDF previews: several pages, a protected file, a damaged file. Wine has no PDF renderer.
- [ ] No console window appears, and no second process stays in Task Manager after the preview closes or the app is ended by force.
- [ ] The context menu: right click, the menu key and Shift+F10. The shortcuts are aligned on the right.
- [ ] The folder and file dialogs, and "Open" on a picture.
- [ ] Memory after a PDF preview was closed. In Wine the page and its picture previews added about 4 MB, but the PDF renderer does not run there.
- [ ] Narrator reads rows, columns and the state of the selection.

## Not finished

- An exit during a job asks first. A move that is stopped may leave objects in both places.

## After the review

- Selected objects (up to 100) are looked up again before a delete or download is planned, so the question shows current numbers.
- Enter never confirms something that cannot be undone. The button has to be chosen.
- After a job, the list is loaded again only if the same folder is open, and a newer selection stays.
- Moving without changing the folder does nothing, also for keys with unusual spaces or slashes.
- A delete request that was sent is not interrupted. "Cancel" takes effect between batches of 1,000.
- JSON and XML that would grow beyond 8 MB when formatted are shown as they are. The preview process may use 1 GB at most.
- Exiting asks about a running job before anything is stopped.
- Shrunken pictures and pages are smoothed by the app, because the software renderer does not do it.
- Known limit: a folder move that fails halfway leaves copies. The message says so and names both places.

## Measured in CI on Windows

Self test in one process with the fake server: 25 MB with a list, 26 MB with previews including PDF pages, 27 MB after they were closed.

## State

Ready for testing. The code was tested on Windows in CI with ed879bc (run 52549038508): unit tests and the whole self test.
