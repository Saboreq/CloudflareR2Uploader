# Rust and Slint Proof Stage: Results

**Date:** 2026-12-26
**Code tested:** `bf28cde` (branch `claude/gracious-fermat-fg7uy6`), Release build for `x86_64-pc-windows-msvc`, cross-built in the cloud with Rust 1.100.1 and cargo-xwin 0.25.0
**Baseline:** WPF app, Release build of `3636c40`, with its own data folder

## Gate: PASS, with one check left

- File drop works, using real Windows drag-and-drop with Explorer's file format. A drag that starts in File Explorer itself has not been tried (see Finding 1).
- Private memory is far below the WPF baseline with the window open and in the tray, using the software renderer.

**Renderer:** software. FemtoVG fails the memory gate.

## Memory and startup

Private memory decides. Each value is the median of five readings after two idle minutes; startup is the median of five launches.

| | WPF | Rust, software | Rust, FemtoVG |
|---|---|---|---|
| Private memory, window open | 81.7 MB | **12.9 MB** | 147.4 MB |
| Private memory, in tray | 81.3 MB | **8.1 MB** | 85.2 MB |
| Working set, window open | 143.4 MB | 45.4 MB | 119.8 MB |
| Working set, in tray | 143.1 MB | 40.7 MB | 106.8 MB |
| Startup to window | 1,606 ms | 135 ms | 859 ms |

- The proof app is much smaller than the finished app will be. It does load Tokio and the AWS SDK, but these numbers are a floor, not a forecast.
- After the drop checks below, which include a PDF preview, private memory was 71.9 MB with the software renderer. That is below the WPF baseline measured idle, but the finished app should release PDF resources.

## Checks

| Check | Result |
|---|---|
| All 8 automated tests on Windows | Pass |
| `cargo fmt --check` | Pass |
| `clippy` with warnings as errors | Pass in the cloud for the Windows target; cannot run on this PC (no Windows SDK) |
| Drop one file | Pass |
| Drop three files and a folder | Pass, one batch of 4 |
| Drag over and away | Pass, highlight clears and nothing is added |
| Drop files with Polish, Russian, Chinese, Japanese and Arabic names | Pass; names arrive, but see Finding 2 |
| Drop 400 files | Pass, one batch in order |
| Close to tray, reopen from the icon, drop again | Pass |
| PDF preview | Pass |
| Damaged PDF | Pass, error shown and app keeps running |
| Scrolling 1,000 rows, software renderer | Pass, 115 to 120 frames per second, about 65% of one CPU core while scrolling hard |
| Tray menu **Open** and **Exit** | Not tested; only the left click was |

## Findings to fix

1. **Drops do not report "copy".** winit's drop handler never sets the result, so the source is told that copy, move and link are all allowed. A source that acts on "move" could remove the original files. No file was lost in these checks, but the source was a test helper, not File Explorer. The real app must report copy only, which means using our own `IDropTarget` instead of the winit events. The `file_drop` interface stays the same.
2. **Some Chinese characters are missing** with both renderers, because the fallback font is a Japanese one. Set the fallback fonts for Han text through Slint's `unstable-fontique-012` feature, and check again.
3. **`measure.ps1` finds the wrong window.** winit has a 16 x 16 helper window that counts as visible, so startup would be measured too early and the tray check would fail. Look for a visible window at least 400 pixels wide instead.
4. **The PC cannot build Rust.** The Windows SDK libraries are missing, so each fix needs a cloud build.

## How it was run

- Everything ran on a separate, invisible Windows desktop, so the owner could keep working. On such a desktop there is no real cursor or taskbar, so the drag helper supplied its own mouse messages and the tray click was sent as a message to the tray window.
- PC: Windows 11, 96 DPI. The three memory measurements ran at the same time; the launches took turns. The owner was using the PC, so startup times are approximate.
- Scripts and screenshots are in `artifacts/`, which git ignores.
