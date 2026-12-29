# Milestone 7: Removal of the .NET code

**Done on 2026-12-29**, at the owner's request, in one commit. Version 1 stays available in the tag `v1.1.0`. What differs from the list below:

- The upgrade test in `ci.yml` used `crates/core/tests/dotnet` too. It now takes the data of version 1 from `crates/core/tests/fixtures` and encrypts the credentials itself.
- The test that signs with real certificate files stays. `tests/PowerShell/New-SignerTestKeys.ps1` makes its keys, and `ci.yml` runs it.
- `rust.yml` keeps only the job that uses the real program. Its other job repeated `ci.yml`. Both workflows run for pull requests and `main`, no longer for the branch.
- Dependabot looks for NuGet packages in the folder of the remaining test project, because there is no solution any more.

The plan as it was: one commit, after a person has confirmed parity on Windows. Until then the .NET code is the reference. This list was tried in a separate copy, except for `rust.yml` and the two Rust test files: the tests of the release rules pass afterwards. The Rust program was not built in that copy.

## Move first

The Rust app uses these files:

| From | To |
|---|---|
| `src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-Regular.ttf` | `crates/app/ui/fonts/Inter-Regular.ttf` |
| `src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-Medium.ttf` | `crates/app/ui/fonts/Inter-Medium.ttf` |
| `src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-SemiBold.ttf` | `crates/app/ui/fonts/Inter-SemiBold.ttf` |
| `src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-Bold.ttf` | `crates/app/ui/fonts/Inter-Bold.ttf` |
| `src/CloudflareR2Uploader.Wpf/Resources/Fonts/Inter-LICENSE.txt` | `crates/app/ui/fonts/Inter-LICENSE.txt` |

The icon already has its new place, `installer/app.ico`.

## Remove

- `src/`, everything that is left: `CloudflareR2Uploader.Core`, `CloudflareR2Uploader.Infrastructure.R2`, `CloudflareR2Uploader.Platform.Windows`, `CloudflareR2Uploader.Wpf`
- `tools/CloudflareR2Uploader.UpdateSigner/`
- `tests/CloudflareR2Uploader.Core.Tests/`
- `tests/CloudflareR2Uploader.Infrastructure.Tests/`
- `tests/CloudflareR2Uploader.Platform.Tests/`
- `tests/CloudflareR2Uploader.Wpf.Tests/`
- `tests/CloudflareR2Uploader.UpdateSigner.Tests/SignerCommandTests.cs`
- `tests/Shared/TestSupport.cs`
- `crates/core/tests/dotnet/`
- `CloudflareR2Uploader.sln`
- `docs/WPF_DESIGN_MAPPING.md`

Check before: every case in `SignerCommandTests.cs`, `UpdateServiceTests.cs` and `UpdateManifestSignatureTests.cs` has a Rust test.

## Change

| File | Change |
|---|---|
| `crates/app/ui/main.slint` | The four font imports become `fonts/Inter-….ttf`. |
| `crates/app/src/fonts.rs` | The two paths in the tests become `../ui/fonts/Inter-….ttf`. |
| `build/Build-Release.ps1` | `$interLicense = 'crates\app\ui\fonts\Inter-LICENSE.txt'` |
| `build/Generate-BrandIcon.ps1` | Writes only `installer\app.ico`: drop `$wpfOutputPath`, the copy at the end, and its mention in the last line. |
| `.github/workflows/ci.yml`, `release.yml` | `dotnet test` gets `.\tests\CloudflareR2Uploader.UpdateSigner.Tests` instead of the solution. The step is called "Test the release rules". |
| `.github/workflows/rust.yml` | Drop `setup-dotnet` and the two steps that exchange files with the .NET app, including `DOTNET_CHECK_DIR`. |
| `crates/core/tests/dotnet_files.rs` | Drop `files_for_dotnet_are_written` and what only it uses, and the sentence about `tests/dotnet`. The checks of the fixtures stay. |
| `crates/platform/src/windows/credential_file.rs` | Drop the test `files_are_exchanged_with_dotnet`. |
| `tests/CloudflareR2Uploader.UpdateSigner.Tests/CloudflareR2Uploader.UpdateSigner.Tests.csproj` | Drop the reference to the signing tool and the link to `TestSupport.cs`. |
| `tests/CloudflareR2Uploader.UpdateSigner.Tests/RepositoryPolicyTests.cs` | Drop the test `LiveSourceScan_ExcludesOnlyExactWpfTemporaryProjectArtifacts`, the method `IsExactWpfTemporaryProjectArtifact` with its one other use, `IsLiveSourceFile`, and the `sourceComments` check. |
| `tests/CloudflareR2Uploader.UpdateSigner.Tests/ReleaseConfigurationTests.cs` | Drop the lines that read `Program.cs` of the .NET tool and `SignerCommandTests.cs`. |

If `crates/update-signer` has tests against the .NET tool by then, they go too.

## Keep

- `tests/CloudflareR2Uploader.UpdateSigner.Tests` with its two other files, `build/Tests.props` and `Directory.Build.props`: the tests of the release rules. They need the .NET SDK, but nothing from `src`.
- `tests/PowerShell/Test-UpdateReleaseScripts.ps1`, which uses the assembly of that project as its stand-in for a setup program.
- The `nuget` part of `.github/dependabot.yml`, for those test packages.
- `crates/core/tests/fixtures`: files written by version 1.
- `docs/superpowers` and `.superpowers`: history.
- The names of old files in `installer/CloudflareR2Uploader.iss`: people upgrade from version 1 for years.

## Afterwards

- `git grep -n "src/CloudflareR2\|CloudflareR2Uploader\.sln"` finds nothing outside `docs/superpowers`, `.superpowers`, and the list of forbidden names in `RepositoryPolicyTests.cs`.
- `cargo test --workspace`, `.\build\Build-Release.ps1` and `.\tests\PowerShell\Test-UpdateReleaseScripts.ps1` pass on Windows.
