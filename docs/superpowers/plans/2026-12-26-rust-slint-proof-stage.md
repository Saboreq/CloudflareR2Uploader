# Rust and Slint Rewrite: Proof Stage Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a small Rust and Slint app that proves Explorer file drop works and that memory use is no higher than the current WPF app, before the full rewrite starts.

**Architecture:** One crate, `crates/proof`, in a new Cargo workspace beside the .NET solution. File drop and PDF rendering are separate modules so they can move into the real app later; the rest is disposable. A PowerShell script measures the proof app and a Release build of the WPF app in the same way.

**Tech Stack:** Rust 1.99 (MSVC), Slint ~1.19, windows 0.62, Tokio, aws-sdk-s3, PowerShell 7.

**Spec:** `docs/superpowers/specs/2026-12-26-rust-slint-rewrite-design.md` (this plan covers Milestone 0; see Roadmap for the rest)

## Global Constraints

- Work on branch `rust-slint`. Do not change any file under `src/`, `tests/`, `tools/`, `build/`, `installer/`, `deploy/` or `.github/`.
- Windows x64 only. The C runtime is linked statically (`+crt-static`).
- Slint is pinned to `~1.19` with feature `unstable-winit-030`. Use `windows` 0.62, the version Slint itself uses.
- The proof app and the WPF baseline never read or write `%LocalAppData%\CloudflareR2Uploader`, never use real credentials, and never contact R2.
- Never stop or replace the installed `CloudflareR2Uploader.exe` that may be running. Stop only processes the script started, by process ID.
- Memory metric: private memory, median of five readings after two idle minutes.
- The main thread must stay a COM single-threaded apartment: winit panics otherwise. WinRT work runs on worker threads.
- **Gate:** file drop works, and private memory is no higher than the WPF baseline both with the window open and in the tray. If either fails, stop and bring the numbers to the owner.

## Where the work runs

The owner wants the code written in a cloud session and tested on their Windows PC. The cloud machine runs Linux, so it cannot run anything that needs Windows.

| Cloud (Linux) | Owner's PC (Windows) |
|---|---|
| Tasks 1 to 4: all code and `measure.ps1`, one commit per task | Task 1 Step 8, Task 2 Step 6, Task 3 Steps 4 and 5 |
| Tests for `rows` and `file_drop`; `cargo fmt --check` | All 8 tests, `clippy`, Release build |
| Type-check for Windows, tests included: `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`, or the `x86_64-pc-windows-gnu` target if `cargo-xwin` cannot run there | Task 4 Steps 3 to 5 and all of Task 5 |

- Windows-only code sits behind `cfg(windows)`, with `windows` as a Windows-only dependency, so the other tests also run on Linux.
- The cloud session leaves the PC steps unticked and never reports a Windows result it did not see. It does not write the results file.
- If a PC step fails, the fix is made in the cloud branch and tested here again.

## Review Focus

1. The window is closed to the tray and reopened, then files are dropped: the drop still works. (Task 2)
2. Several hundred files, or files mixed with folders, are dropped at once: they arrive as one batch, in order, with nothing lost. (Task 2)
3. Files are dragged over the window and away again: the highlight clears and nothing is added. (Task 2)
4. A damaged or empty file named `.pdf` is previewed: an error is shown and the app keeps running. (Task 3)
5. A PDF page number past the end is requested: an error, not a crash. (Task 3)

## Files

| File | Purpose |
|---|---|
| `Cargo.toml`, `Cargo.lock` | Workspace and release profile |
| `.cargo/config.toml` | Static C runtime |
| `.gitignore` | Add `/target/` |
| `crates/proof/Cargo.toml`, `build.rs` | Crate and Slint compilation |
| `crates/proof/ui/main.slint` | Window, 1,000-row list, theme, tray |
| `crates/proof/src/main.rs` | Startup, window and tray lifetime |
| `crates/proof/src/rows.rs` | Sample rows |
| `crates/proof/src/file_drop.rs` | Explorer drops grouped into batches |
| `crates/proof/src/pdf.rs` | PDF page to image |
| `crates/proof/src/net.rs` | Loads the real network stack so memory is compared fairly |
| `crates/proof/measure.ps1` | Memory and startup measurement |
| `docs/superpowers/plans/2026-12-26-rust-slint-proof-results.md` | Numbers and the gate decision |

---

### Task 1: Workspace, window, list and tray

**Files:** Create `Cargo.toml`, `.cargo/config.toml`, `crates/proof/{Cargo.toml,build.rs,ui/main.slint,src/main.rs,src/rows.rs}`. Modify `.gitignore`.

**Interfaces:**
- Produces: `rows::sample_rows(count: usize) -> Vec<RowData>`, where the Slint struct is `RowData { name: string, kind: string, size: string, modified: string }`.
- Produces: Slint components `MainWindow inherits Window` with `in property <[RowData]> rows`, `in property <bool> drag-over`, `in property <string> status`, `in property <image> preview`; and `ProofTray inherits SystemTrayIcon` with `callback open()` and `callback exit()`.
- Produces: `struct App` in `main.rs` owning `Option<MainWindow>` and the row model, with `fn show_window(self: &Rc<Self>)` and `fn close_to_tray(&self)`.

- [x] **Step 1: Create the branch**

Run: `git switch -c rust-slint`

- [x] **Step 2: Create the workspace and crate**

Release profile: `opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true`. `.cargo/config.toml` sets `rustflags = ["-C", "target-feature=+crt-static"]` for `x86_64-pc-windows-msvc`. `main.rs` uses `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`. The binary is named `r2-proof`, so it cannot be confused with the installed app.

- [x] **Step 3: Write the failing test** in `rows.rs`

```rust
#[test]
fn sample_rows_cover_every_script() {
    let rows = sample_rows(1000);
    assert_eq!(rows.len(), 1000);
    for name in ["zażółć-gęślą-jaźń.txt", "отчёт-2026.pdf", "报告-最终版.docx",
                 "レポート.xlsx", "تقرير.pdf", "app-1.7.5-win-x64.zip"] {
        assert!(rows.iter().any(|r| r.name == name), "missing {name}");
    }
}
```

- [x] **Step 4: Run it and see it fail**

Run: `cargo test -p r2-proof rows`
Expected: does not compile, `sample_rows` not found.

- [x] **Step 5: Implement `sample_rows`** and run the test again. Expected: PASS. The six names come first, so they are visible without scrolling; the rest are generated.

- [x] **Step 6: Build the UI in `main.slint`**

Window 1280 x 840, minimum 1040 x 660, title `R2 proof`. Import and embed the four Inter files from `src/CloudflareR2Uploader.Wpf/Resources/Fonts/`. Colours: background `#08090E`, surface `#101119`, border `#292B38`, text `#F4F5F8`, secondary `#A8ACBA`, accent `#7C4DEB`, accent wash `#1C1733`. Rows are 30 px high in a `ListView`. When `drag-over` is true, the window shows a 2 px accent border and accent-wash background. `status` appears in a bottom bar and `preview` in a right-hand panel 380 px wide, hidden while the image is empty. The tray icon uses `app.ico` converted to an embedded PNG under `crates/proof/ui/`; its menu has **Open** and **Exit**, and a left click opens.

- [x] **Step 7: Implement the window lifetime in `main.rs`**

Closing the window calls `close_to_tray`, which hides it and drops the `MainWindow` instance and its preview image. `show_window` creates a new instance from the kept row model. Use `slint::run_event_loop_until_quit()`; **Exit** calls `slint::quit_event_loop()`.

- [ ] **Step 8: Check it by hand**

Run: `cargo run -p r2-proof --release`
Expected: the list shows; closing leaves the tray icon; left-clicking it reopens the window; **Exit** ends the process.

- [x] **Step 9: Commit** with message `feat: add Rust and Slint proof window with tray`

---

### Task 2: Explorer file drop

**Files:** Create `crates/proof/src/file_drop.rs`. Modify `main.rs`.

**Interfaces:**
- Consumes: `MainWindow`, `App::show_window` from Task 1.
- Produces:

```rust
#[derive(Debug, PartialEq)]
pub enum DropSignal { DragEntered, DragLeft }

#[derive(Default)]
pub struct DropCollector { /* private */ }
impl DropCollector {
    pub fn on_event(&mut self, event: &WindowEvent) -> Option<DropSignal>;
    pub fn take_batch(&mut self) -> Vec<PathBuf>;
}

pub fn install(
    window: &slint::Window,
    on_signal: impl Fn(DropSignal) + 'static,
    on_batch: impl Fn(Vec<PathBuf>) + 'static,
);
```

- [x] **Step 1: Write the failing tests** in `file_drop.rs`

```rust
#[test]
fn one_drop_of_many_files_is_one_ordered_batch() {
    let mut c = DropCollector::default();
    let paths: Vec<PathBuf> = (0..500).map(|i| format!(r"C:\d\{i}.bin").into()).collect();
    for p in &paths { c.on_event(&WindowEvent::DroppedFile(p.clone())); }
    assert_eq!(c.take_batch(), paths);
    assert!(c.take_batch().is_empty());
}

#[test]
fn hovering_many_files_signals_once() {
    let mut c = DropCollector::default();
    assert_eq!(c.on_event(&WindowEvent::HoveredFile("a".into())), Some(DropSignal::DragEntered));
    assert_eq!(c.on_event(&WindowEvent::HoveredFile("b".into())), None);
}

#[test]
fn leaving_without_dropping_clears_and_adds_nothing() {
    let mut c = DropCollector::default();
    c.on_event(&WindowEvent::HoveredFile("a".into()));
    assert_eq!(c.on_event(&WindowEvent::HoveredFileCancelled), Some(DropSignal::DragLeft));
    assert!(c.take_batch().is_empty());
}

#[test]
fn dropping_clears_the_highlight_once() {
    let mut c = DropCollector::default();
    c.on_event(&WindowEvent::HoveredFile("a".into()));
    assert_eq!(c.on_event(&WindowEvent::DroppedFile("a".into())), Some(DropSignal::DragLeft));
    assert_eq!(c.on_event(&WindowEvent::DroppedFile("b".into())), None);
}
```

- [x] **Step 2: Run them and see them fail**

Run: `cargo test -p r2-proof file_drop`
Expected: does not compile, `DropCollector` not found.

- [x] **Step 3: Implement `DropCollector` and `install`**

`install` uses `WinitWindowAccessor::on_winit_window_event` and always returns `EventResult::Propagate`. On the first `DroppedFile` of a batch it schedules one `slint::Timer::single_shot` of zero duration, which calls `take_batch` and passes the result to `on_batch`. Paths stay `PathBuf`; convert to text only for display.

- [x] **Step 4: Run the tests.** Expected: 4 passed.

- [x] **Step 5: Connect it**

`show_window` calls `install` for every new `MainWindow`. Signals set `drag-over`. A batch adds rows at the top and sets `status` to `Dropped N items`.

- [ ] **Step 6: Check it with real Explorer drags**

Run: `cargo run -p r2-proof --release`, then confirm each:
1. One file: added, `Dropped 1 items`.
2. Three files and a folder together: `Dropped 4 items`.
3. Drag over the window and away: highlight appears, then clears; nothing added.
4. Close to tray, reopen, drop again: still works.
5. The names in Task 1 Step 3, as real files: added with correct names.

If 1, 2 or 4 fails, replace `install` with a native `IDropTarget` behind the same signature, and repeat this step.

- [x] **Step 7: Commit** with message `feat: accept Explorer file drops in the proof app`

---

### Task 3: PDF page preview

**Files:** Create `crates/proof/src/pdf.rs`. Modify `main.rs`.

**Interfaces:**
- Produces:

```rust
pub struct RenderedPage { pub width: u32, pub height: u32, pub rgba: Vec<u8>, pub page_count: u32 }
/// Blocking. Call from a worker thread only. `page` is zero-based.
pub fn render_page(path: &Path, page: u32, target_width: u32) -> Result<RenderedPage, PdfError>;
pub enum PdfError { Unreadable(String), NoSuchPage { page: u32, page_count: u32 } }
```

- [ ] **Step 1: Write the failing tests** in `pdf.rs`, with a test helper `minimal_pdf(pages: usize) -> Vec<u8>` that writes a valid blank PDF with correct cross-reference offsets. Test files go in `std::env::temp_dir()` under a unique name.

```rust
#[test]
fn renders_requested_page_at_target_width() {
    let file = temp_pdf(&minimal_pdf(2));
    let page = render_page(file.path(), 1, 360).unwrap();
    assert_eq!((page.width, page.page_count), (360, 2));
    assert_eq!(page.rgba.len(), (page.width * page.height * 4) as usize);
}

#[test]
fn page_past_the_end_is_an_error() {
    let file = temp_pdf(&minimal_pdf(2));
    assert!(matches!(render_page(file.path(), 2, 360),
        Err(PdfError::NoSuchPage { page: 2, page_count: 2 })));
}

#[test]
fn damaged_and_empty_files_are_errors() {
    for bytes in [&b"not a pdf"[..], &b""[..]] {
        let file = temp_pdf(bytes);
        assert!(matches!(render_page(file.path(), 0, 360), Err(PdfError::Unreadable(_))));
    }
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p r2-proof pdf`
Expected: does not compile, `render_page` not found.

- [ ] **Step 3: Implement `render_page`** with `Windows.Data.Pdf` (`PdfDocument`, `PdfPage::RenderWithOptionsToStreamAsync`, `DestinationWidth = target_width`), then decode the PNG stream with the `image` crate, PNG feature only. Read the file into memory first so it is not left locked.

- [ ] **Step 4: Run the tests.** Expected: 3 passed.

- [ ] **Step 5: Connect it.** Dropping a single `.pdf` renders page 1 at 360 px on a worker thread and shows it in the preview panel through `slint::invoke_from_event_loop`. An error goes to `status`. Check with one real PDF and one text file renamed to `.pdf`.

- [ ] **Step 6: Commit** with message `feat: preview PDF pages without WebView2`

---

### Task 4: Fair measurement against the WPF app

**Files:** Create `crates/proof/src/net.rs`, `crates/proof/measure.ps1`. Modify `main.rs`.

**Interfaces:**
- Produces: `net::warm_up()`, which starts a two-worker Tokio runtime kept for the life of the process, builds an `aws-sdk-s3` client with made-up credentials, and sends one list request to `https://127.0.0.1:1`, ignoring the failure.
- Produces: `measure.ps1 -Executable <path> -Label <text> [-Environment <hashtable>]`, printing one JSON object: `label`, `startupMs`, `openPrivateMB`, `openWorkingSetMB`, `trayPrivateMB`, `trayWorkingSetMB`.

- [ ] **Step 1: Implement `net::warm_up`** and call it at startup. Without it, the proof app would look lighter than the finished app can be. Client settings: region `auto`, path-style addressing, retries off, `request_checksum_calculation = WhenRequired`.

- [ ] **Step 2: Write `measure.ps1`**

It starts the executable and records the time until a visible main window exists. After two idle minutes it takes five readings, one second apart, of `PrivateMemorySize64` and `WorkingSet64`, and uses the medians. It then calls `CloseMainWindow()` (both apps close to the tray), waits two more minutes and reads again. Startup is the median of five separate launches after one warm-up launch. It stops only processes it started, by process ID, in a `finally` block.

- [ ] **Step 3: Build the WPF baseline in a separate copy**

Export `3636c40` with `git archive` to `artifacts/baseline/` (ignored by git). In that copy only, change two lines, because .NET ignores the `LOCALAPPDATA` variable: `AppPaths.Root` returns `artifacts/baseline/data`, and `App.xaml.cs` uses `new SingleInstanceCoordinator("proof-baseline")`, so it neither touches the owner's data nor meets the installed app.

Run: `dotnet publish artifacts/baseline/src/CloudflareR2Uploader.Wpf -c Release -r win-x64 --self-contained false -o artifacts/baseline/out`
Expected: success, and the first run creates files only under `artifacts/baseline/data`.

- [ ] **Step 4: Measure all three at the same time**

Run `measure.ps1` in parallel for the WPF baseline, the proof app with `SLINT_BACKEND=winit-software`, and the proof app with `SLINT_BACKEND=winit-femtovg`. Memory readings of idle apps do not affect each other. Run the startup timings one after another. Leave the PC otherwise idle.
Expected: three complete JSON objects.

- [ ] **Step 5: Check text and scrolling for both renderers**

Take a screenshot of the first rows: all six names must be readable, with no empty boxes and Arabic joined and right to left. Then scroll for 10 seconds with `SLINT_DEBUG_PERFORMANCE=refresh_lazy,console`. Smooth means at least 50 frames per second on average.

- [ ] **Step 6: Commit** with message `test: measure the proof app against the WPF baseline`

---

### Task 5: Results and gate decision

**Files:** Create `docs/superpowers/plans/2026-12-26-rust-slint-proof-results.md`.

- [ ] **Step 1: Run the full checks**

Run: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
Expected: all pass, 8 tests.

- [ ] **Step 2: Write the results**: the numbers for all three runs, the five drop checks, the PDF checks, the text and scrolling checks, the PC and Windows version, and the exact commands.

- [ ] **Step 3: Choose the renderer.** Software if it passes both checks in Task 4 Step 5; otherwise FemtoVG. The gate applies to the chosen one.

- [ ] **Step 4: State the gate result as PASS or FAIL**, commit with message `docs: record Rust and Slint proof results`, and give the owner the numbers. On FAIL, stop. On PASS, write the Milestone 1 plan.

---

## Roadmap after a PASS

Each milestone gets its own detailed plan when the one before it is finished, because the results change the next one's details.

| # | Milestone | Works at the end | Needs |
|---|---|---|---|
| 1 | Core and data | Rust reads and writes every existing settings, credential, history and resume file, proven with files made by the .NET app. Rust checks join CI. | 0 |
| 2 | R2 engine | Uploads, downloads, browsing, bulk actions, links and previews pass against a local fake S3 server. | 1 |
| 3 | Upload screen and shell | Real uploads work with the new Upload design. `crates/proof` is removed; its drop code moves to `platform`. | 2 |
| 4 | Files and Inspector | Browsing, list and grid views, all file actions, previews. | 3 |
| 5 | Activity, Settings, dialogs | Every page and option, both themes, About with Slint attribution. | 3 |
| 6 | System | Tray menu, notifications, startup entry, single instance, signed updates, signing tool. | 5 |
| 7 | Release | Installer, docs, full parity check, .NET code removed, `2.0.0-rc.1`. | 4, 6 |

Milestones 4 and 5 do not depend on each other.
