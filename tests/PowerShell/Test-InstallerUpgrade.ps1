# Installs the published version 1, upgrades it with a new setup, goes back, and uninstalls.
#
# This uses the real install folder, data folder and AppId, so it runs only on a build machine. Nothing here
# contacts R2 or the update server: every endpoint in the test data is this machine, and update checks are off.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$Setup,
    [Parameter(Mandatory)]
    [string]$ExpectedVersion
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This test replaces the installed app and its data. It runs only on a GitHub build machine.'
}

$repositoryRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$installFolder = Join-Path $env:LOCALAPPDATA 'Programs\CloudflareR2Uploader'
$dataFolder = Join-Path $env:LOCALAPPDATA 'CloudflareR2Uploader'
$program = Join-Path $installFolder 'CloudflareR2Uploader.exe'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{C6995E9D-C62B-4904-A43A-C51A87EBF8AE}_is1'
$ownFile = Join-Path $installFolder 'my own notes.txt'
$work = Join-Path ([IO.Path]::GetTempPath()) "upgrade-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null

$published = @{
    '1.0.0' = '096620d12b1a7fef7eb1f762b747cb240da63eda3c46665079a2fa3f87147bed'
    '1.1.0' = 'a5b846f7d1ef6b5d6282c65e2d7764ab0d6b9cc8c10363fdb458455e2d1c66f1'
}

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
    Write-Host "ok: $Message"
}

function Get-PublishedSetup([string]$Version) {
    $path = Join-Path $work "CloudflareR2Uploader-v$Version-Setup.exe"
    if (-not (Test-Path -LiteralPath $path)) {
        $url = "https://github.com/Saboreq/CloudflareR2Uploader/releases/download/v$Version/$(Split-Path $path -Leaf)"
        # Without limits a stalled connection waits for as long as the job may run.
        $limits = @{ ConnectionTimeoutSeconds = 20; OperationTimeoutSeconds = 20 }
        for ($attempt = 1; ; $attempt++) {
            Write-Host "downloading setup $Version, attempt $attempt"
            try { Invoke-WebRequest -Uri $url -OutFile $path @limits; break }
            catch {
                Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
                if ($attempt -eq 4) { throw }
                Write-Host "that failed: $($_.Exception.Message)"
                Start-Sleep -Seconds (5 * $attempt)
            }
        }
    }
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($hash -ne $published[$Version]) { throw "The published setup $Version has another checksum." }
    return $path
}

function Install([string]$Path, [string[]]$More = @()) {
    $log = Join-Path $work "setup-$([guid]::NewGuid().ToString('N')).log"
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/LOG=`"$log`"") + $More
    Write-Host "running $(Split-Path $Path -Leaf) $More"
    $process = Start-Process -FilePath $Path -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(120000)) { $process.Kill(); throw "The setup did not end. $(Get-Content $log -Raw)" }
    if ($process.ExitCode) { throw "The setup ended with code $($process.ExitCode). $(Get-Content $log -Raw)" }
}

function Get-DataHash {
    $files = Get-ChildItem -LiteralPath $dataFolder -Recurse -File |
        Where-Object { $_.FullName -notmatch '\\Logs\\' } | Sort-Object FullName
    return ($files | ForEach-Object { "$($_.FullName) $((Get-FileHash -LiteralPath $_.FullName).Hash)" }) -join "`n"
}

function Get-RunningApp {
    return @(Get-Process CloudflareR2Uploader -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $program })
}

function Wait-Until([scriptblock]$Condition, [string]$Message, [int]$Seconds = 30) {
    $end = [DateTime]::UtcNow.AddSeconds($Seconds)
    while (-not (& $Condition)) {
        if ([DateTime]::UtcNow -gt $end) { throw "This did not happen in $Seconds seconds: $Message" }
        Start-Sleep -Milliseconds 200
    }
    Write-Host "ok: $Message"
}

# The names the setup removes, read from its source. Runtime folders are part of the names.
$script = Get-Content (Join-Path $repositoryRoot 'installer\CloudflareR2Uploader.iss') -Raw
$oldFiles = @([regex]::Matches($script, "RemoveOldFile\('([^']+)'\)") | ForEach-Object { $_.Groups[1].Value })
Assert ($oldFiles.Count -ge 28) "the setup names $($oldFiles.Count) files of version 1"

function Assert-Version2([string]$Situation) {
    Assert (Test-Path -LiteralPath $program) "$Situation`: the program is there"
    $version = (Get-Item -LiteralPath $program).VersionInfo
    Assert ($version.ProductVersion -eq $ExpectedVersion) "$Situation`: it is version $($version.ProductVersion)"
    $left = @($oldFiles | Where-Object { Test-Path -LiteralPath (Join-Path $installFolder $_) })
    Assert ($left.Count -eq 0) "$Situation`: no file of version 1 is left $($left -join ', ')"
    Assert ((Get-Content -LiteralPath $ownFile -Raw) -eq 'mine') "$Situation`: a file of the user is untouched"
    $shell = New-Object -ComObject WScript.Shell
    foreach ($folder in "$([Environment]::GetFolderPath('Programs'))\Cloudflare R2 Uploader", [Environment]::GetFolderPath('Desktop')) {
        $link = Join-Path $folder 'Cloudflare R2 Uploader.lnk'
        Assert (Test-Path -LiteralPath $link) "$Situation`: the shortcut $link exists"
        Assert ($shell.CreateShortcut($link).TargetPath -eq $program) "$Situation`: it starts the program"
    }
    Assert ((Get-ItemProperty $uninstallKey).DisplayVersion -eq $ExpectedVersion) "$Situation`: Windows lists this version"
}

# Not MainWindowHandle: the window library has another window without a title, which Windows calls visible.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TestWindow {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string type, string title);
    [DllImport("user32.dll")]
    static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    public static bool IsOpen(string title, int process) {
        IntPtr window = IntPtr.Zero;
        while ((window = FindWindowExW(IntPtr.Zero, window, null, title)) != IntPtr.Zero) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == process && IsWindowVisible(window)) return true;
        }
        return false;
    }
}
'@

function Uninstall {
    $command = (Get-ItemProperty $uninstallKey).UninstallString.Trim('"')
    $process = Start-Process -FilePath $command -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru
    $process.WaitForExit(60000) | Out-Null
    # The uninstaller continues in a copy of itself.
    Wait-Until { -not (Test-Path -LiteralPath $program) } 'the program is gone'
}

if ((Test-Path $installFolder) -or (Test-Path $dataFolder)) { throw 'This machine already has the app or its data.' }

# The setups of version 1 look for the .NET desktop runtime here. The one of setup-dotnet is not registered.
$runtimeKey = 'HKLM:\SOFTWARE\WOW6432Node\dotnet\Setup\InstalledVersions\x64\sharedfx\Microsoft.WindowsDesktop.App'
if (-not (Test-Path $runtimeKey)) { New-Item $runtimeKey -Force | Out-Null }
if (-not ((Get-Item $runtimeKey).Property -match '^10\.')) {
    New-ItemProperty $runtimeKey -Name '10.0.0' -Value 1 -PropertyType DWord | Out-Null
}

# Data of version 1, written by its own code. Only the encryption belongs to the user of this machine.
$fixtures = Join-Path $repositoryRoot 'crates\core\tests\fixtures'
New-Item -ItemType Directory (Join-Path $dataFolder 'UploadState') -Force | Out-Null
$settings = Get-Content (Join-Path $fixtures 'settings-v2.json') -Raw | ConvertFrom-Json
foreach ($bucket in $settings.BucketProfiles) { $bucket.CustomEndpoint = 'https://127.0.0.1:9' }
$settings.CustomEndpoint = 'https://127.0.0.1:9'
$settings.CheckForUpdatesAutomatically = $false
$settings.CloseToTray = $true
# The test data has it on, and then neither version opens a window, not even with --show.
$settings.StartMinimized = $false
$settings.ForgetCredentialsOnExit = $false
$settings | ConvertTo-Json -Depth 10 | Set-Content (Join-Path $dataFolder 'settings.json')
Copy-Item (Join-Path $fixtures 'activity.jsonl') $dataFolder
Copy-Item (Join-Path $fixtures 'state\*.json') (Join-Path $dataFolder 'UploadState')
$credentials = [Security.Cryptography.ProtectedData]::Protect(
    [IO.File]::ReadAllBytes((Join-Path $fixtures 'credentials-profiles.plain')),
    [Text.Encoding]::UTF8.GetBytes('CloudflareR2Uploader.credentials.v1'),
    [Security.Cryptography.DataProtectionScope]::CurrentUser)
[IO.File]::WriteAllBytes((Join-Path $dataFolder 'credentials.bin'), $credentials)
$before = Get-DataHash
Assert (($before -split "`n").Count -eq 4) 'the data folder holds settings, credentials, history and an unfinished upload'

foreach ($old in '1.0.0', '1.1.0') {
    Install (Get-PublishedSetup $old)
    Assert (Test-Path -LiteralPath $program) "version $old is installed"
    [IO.File]::WriteAllText($ownFile, 'mine')
    Install $Setup
    Assert-Version2 "upgrade from $old"
    Assert ((Get-DataHash) -eq $before) "upgrade from $old`: the data is the same byte for byte"
    Assert (@(Get-RunningApp).Count -eq 0) "upgrade from $old`: a silent setup starts nothing"
}

# Back to version 1 and forward again.
Install (Get-PublishedSetup '1.1.0')
Assert (Test-Path -LiteralPath (Join-Path $installFolder 'CloudflareR2Uploader.dll')) 'version 1.1.0 is back'
Install $Setup
Assert-Version2 'forward again'
Assert ((Get-DataHash) -eq $before) 'forward again: the data is the same byte for byte'

# An upgrade while version 1 runs in the tray. It needs the .NET desktop runtime, which the build machine has.
Install (Get-PublishedSetup '1.1.0')
$running = Start-Process -FilePath $program -ArgumentList '--background' -PassThru
Start-Sleep 8
if ($running.HasExited) {
    Write-Host "SKIPPED: version 1.1.0 does not run on this machine (code $($running.ExitCode))."
}
else {
    Install $Setup
    Wait-Until { $running.HasExited } 'version 1.1.0 was closed by the setup'
}
Install $Setup
Assert-Version2 'upgrade while version 1 runs'

# The way the app updates itself.
Install $Setup @('/UPDATE=1')
Assert-Version2 'update'
Wait-Until { @(Get-RunningApp).Count -eq 1 } 'an update starts the app again'
$app = @(Get-RunningApp)[0]
$commandLine = (Get-CimInstance Win32_Process -Filter "ProcessId=$($app.Id)").CommandLine
Assert ($commandLine -match '--show\s*$') "it was started with --show: $commandLine"
Wait-Until { [TestWindow]::IsOpen("Cloudflare R2 Uploader $ExpectedVersion", $app.Id) } 'its window is open'

# A setup that a person starts closes the running version 2, also from the tray.
Install $Setup
Wait-Until { $app.HasExited } 'the setup closed version 2'
$now = Get-Content (Join-Path $dataFolder 'settings.json') -Raw | ConvertFrom-Json
Assert (@($now.BucketProfiles).Count -eq @($settings.BucketProfiles).Count) 'version 2 kept all buckets'

$data = Get-DataHash
Uninstall
Assert ((Get-DataHash) -eq $data) 'the data stays after the uninstall'
Assert (Test-Path -LiteralPath $ownFile) 'so does the file of the user'
Wait-Until { -not (Test-Path $uninstallKey) } 'Windows does not list the app any more'
Write-Host 'Everything worked.'
