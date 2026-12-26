#Requires -Version 7.0
<#
.SYNOPSIS
Measures the startup time and memory of an app that closes to the tray.

.DESCRIPTION
Prints one JSON object. Startup is the median of five launches after one warm-up launch. Memory is
the median of five readings after two idle minutes, first with the window open, then in the tray.

Several copies may run at the same time. Launches wait for each other, so that they are timed on an
otherwise idle PC. Only processes started here are ever stopped.

.EXAMPLE
./measure.ps1 -Executable target/release/r2-proof.exe -Label software -Environment @{ SLINT_BACKEND = 'winit-software' }
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $Label,
    [hashtable] $Environment = @{}
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$StartupLaunches = 5
$IdleSeconds = 120
$Readings = 5
$WindowTimeoutSeconds = 60

# Process.MainWindowHandle is not used: it can return the small, always visible helper window that
# winit creates, which appears too early and stays after the app has closed to the tray.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class ProofWindows
{
    private const uint WM_CLOSE = 0x0010;
    private const int MinimumWidth = 400;

    private delegate bool EnumWindowsProc(IntPtr window, IntPtr parameter);

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool EnumWindows(EnumWindowsProc callback, IntPtr parameter);

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);

    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);

    [DllImport("user32.dll")]
    private static extern bool GetWindowRect(IntPtr window, out Rect rect);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);

    // Returns the visible window of the process that is wide enough to be the app's, or zero.
    public static IntPtr Find(int processId)
    {
        IntPtr found = IntPtr.Zero;
        EnumWindows((window, parameter) =>
        {
            uint owner;
            Rect rect;
            GetWindowThreadProcessId(window, out owner);
            if (owner == (uint)processId && IsWindowVisible(window)
                && GetWindowRect(window, out rect) && rect.Right - rect.Left >= MinimumWidth)
            {
                found = window;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static void Close(IntPtr window)
    {
        if (!PostMessageW(window, WM_CLOSE, IntPtr.Zero, IntPtr.Zero)) throw new Win32Exception();
    }
}
'@

$path = (Resolve-Path -LiteralPath $Executable).ProviderPath
$started = [System.Collections.Generic.List[System.Diagnostics.Process]]::new()

function Get-Median([double[]] $Values) {
    $sorted = @($Values | Sort-Object)
    $sorted[[int][math]::Floor($sorted.Count / 2)]
}

# Starts the app and waits for its window. Returns the process and the time that took.
function Start-App {
    $info = [System.Diagnostics.ProcessStartInfo]::new($path)
    $info.UseShellExecute = $false
    $info.WorkingDirectory = Split-Path -Parent $path
    foreach ($name in $Environment.Keys) {
        $info.Environment[$name] = [string] $Environment[$name]
    }

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $process = [System.Diagnostics.Process]::Start($info)
    $started.Add($process)
    while ([ProofWindows]::Find($process.Id) -eq [IntPtr]::Zero) {
        if ($process.HasExited) {
            throw "$Label exited with code $($process.ExitCode) before it showed a window."
        }
        if ($watch.Elapsed.TotalSeconds -gt $WindowTimeoutSeconds) {
            throw "$Label showed no window within $WindowTimeoutSeconds seconds."
        }
        Start-Sleep -Milliseconds 1
    }
    [pscustomobject]@{ Process = $process; Milliseconds = $watch.Elapsed.TotalMilliseconds }
}

function Stop-App([System.Diagnostics.Process] $Process) {
    if (-not $Process.HasExited) {
        Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
        if (-not $Process.WaitForExit(10000)) {
            throw "$Label (process $($Process.Id)) did not stop."
        }
    }
}

# Waits until the app is idle, then returns its median memory use in MB.
function Measure-Memory([System.Diagnostics.Process] $Process) {
    Start-Sleep -Seconds $IdleSeconds
    $private = @()
    $workingSet = @()
    for ($i = 0; $i -lt $Readings; $i++) {
        if ($i -gt 0) { Start-Sleep -Seconds 1 }
        $Process.Refresh()
        if ($Process.HasExited) { throw "$Label exited while its memory was measured." }
        $private += $Process.PrivateMemorySize64
        $workingSet += $Process.WorkingSet64
    }
    [pscustomobject]@{
        PrivateMB    = [math]::Round((Get-Median $private) / 1MB, 1)
        WorkingSetMB = [math]::Round((Get-Median $workingSet) / 1MB, 1)
    }
}

$launchLock = [System.Threading.Mutex]::new($false, 'r2-proof-measure-launch')
$ownsLock = $false
try {
    try { $ownsLock = $launchLock.WaitOne() }
    catch [System.Threading.AbandonedMutexException] { $ownsLock = $true }

    $times = @()
    for ($i = 0; $i -le $StartupLaunches; $i++) {
        $launch = Start-App
        # The first launch only warms up the file cache.
        if ($i -gt 0) { $times += $launch.Milliseconds }
        Start-Sleep -Seconds 2
        Stop-App $launch.Process
    }

    $app = (Start-App).Process
    Start-Sleep -Seconds 5
    $launchLock.ReleaseMutex()
    $ownsLock = $false

    $open = Measure-Memory $app

    $window = [ProofWindows]::Find($app.Id)
    if ($window -eq [IntPtr]::Zero) { throw "$Label has no open window to close." }
    [ProofWindows]::Close($window)
    Start-Sleep -Seconds 5
    if ($app.HasExited) { throw "$Label exited instead of closing to the tray." }
    if ([ProofWindows]::Find($app.Id) -ne [IntPtr]::Zero) { throw "$Label still shows a window after closing." }

    $tray = Measure-Memory $app

    [ordered]@{
        label            = $Label
        startupMs        = [math]::Round((Get-Median $times), 0)
        openPrivateMB    = $open.PrivateMB
        openWorkingSetMB = $open.WorkingSetMB
        trayPrivateMB    = $tray.PrivateMB
        trayWorkingSetMB = $tray.WorkingSetMB
    } | ConvertTo-Json
}
finally {
    if ($ownsLock) { $launchLock.ReleaseMutex() }
    $launchLock.Dispose()
    foreach ($process in $started) {
        try { Stop-App $process } catch { Write-Warning $_ }
    }
}
