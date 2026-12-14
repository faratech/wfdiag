# Only a disposable GitHub-hosted runner may change its session's resolution.
# A local inspection is read-only, even if the desktop is too small.
param([switch]$InspectOnly)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
if (-not $InspectOnly -and ($env:GITHUB_ACTIONS -ne "true" -or $env:RUNNER_ENVIRONMENT -ne "github-hosted")) {
    throw "Desktop resizing is restricted to disposable GitHub-hosted machines."
}
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class WfDiagHostedDisplay
{
    // DEVMODEW layout from wingdi.h. These scalar fields have the same
    // offsets on x64 and ARM64. Pass back the complete enumerated mode.
    [StructLayout(LayoutKind.Explicit, Size = 220)]
    public struct Mode
    {
        [FieldOffset(68)] public ushort size;
        [FieldOffset(168)] public uint depth;
        [FieldOffset(172)] public uint width;
        [FieldOffset(176)] public uint height;
    }

    [DllImport("user32.dll", ExactSpelling = true)]
    public static extern bool EnumDisplaySettingsW(IntPtr device, int index, ref Mode mode);
    [DllImport("user32.dll", ExactSpelling = true)]
    public static extern int ChangeDisplaySettingsW(ref Mode mode, uint flags);

    public static Mode Read(int index)
    {
        var mode = new Mode { size = (ushort)Marshal.SizeOf(typeof(Mode)) };
        if (!EnumDisplaySettingsW(IntPtr.Zero, index, ref mode))
            return new Mode();
        return mode;
    }
}
'@

function Test-DesktopSize {
    param($Mode)
    # The largest frame is 1440 x 1000. Reserve space for non-client chrome
    # and the taskbar. Each capture separately measures its actual DPI.
    return $Mode.width -ge 1500 -and $Mode.height -ge 1080
}

$current = [WfDiagHostedDisplay]::Read(-1)
Write-Output "Initial desktop $($current.width) x $($current.height)"
if ($InspectOnly -or (Test-DesktopSize $current)) { return }

$modes = for ($i = 0; ; $i++) {
    $mode = [WfDiagHostedDisplay]::Read($i)
    if ($mode.size -eq 0) { break }
    if ($mode.depth -eq $current.depth -and (Test-DesktopSize $mode)) { $mode }
}
# Prefer 1080p. Only test modes the runner actually advertises, then apply
# dynamically (flags=0) without writing to the desktop profile.
foreach ($mode in @($modes | Sort-Object @{ Expression = { [Math]::Abs(1920 - [int]$_.width) } }, height)) {
    if ([WfDiagHostedDisplay]::ChangeDisplaySettingsW([ref]$mode, 2) -ne 0) { continue }
    if ([WfDiagHostedDisplay]::ChangeDisplaySettingsW([ref]$mode, 0) -ne 0) { continue }
    Start-Sleep -Milliseconds 800
    $observed = [WfDiagHostedDisplay]::Read(-1)
    if (Test-DesktopSize $observed) {
        Write-Output "Verified desktop $($observed.width) x $($observed.height)"
        return
    }
}
throw "The hosted runner could not establish a desktop large enough for the required viewports."
