# Capture a screenshot of ONE window (by process name) to a PNG.
# Only that window is captured, never the rest of the screen.
# Usage: powershell -File tools/capture-window.ps1 -Process tidepool -Out shot.png
param([string]$Process = "tidepool", [int]$ProcessId = 0, [Parameter(Mandatory = $true)][string]$Out)
Add-Type -ReferencedAssemblies System.Drawing @"
using System; using System.Runtime.InteropServices; using System.Drawing;
public class WinCap {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  public static Bitmap Grab(IntPtr h) {
    RECT r; GetWindowRect(h, out r);
    var bmp = new Bitmap(Math.Max(1, r.R - r.L), Math.Max(1, r.B - r.T));
    using (var g = Graphics.FromImage(bmp)) { var hdc = g.GetHdc(); PrintWindow(h, hdc, 2); g.ReleaseHdc(hdc); }
    return bmp;
  }
}
"@
[WinCap]::SetProcessDPIAware() | Out-Null
$p = if ($ProcessId -ne 0) { Get-Process -Id $ProcessId -ErrorAction Stop } else { Get-Process $Process -ErrorAction Stop | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1 }
if (-not $p) { throw "no window for process $Process" }
$bmp = [WinCap]::Grab($p.MainWindowHandle)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
"saved $($bmp.Width)x$($bmp.Height) to $Out"
