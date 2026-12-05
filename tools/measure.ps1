# Measure Tidepool's resource use over a window.
# Reports, per process (engine and window): average CPU (% of the whole
# machine and % of one core), working set, private bytes, and average GPU
# 3D-engine utilisation from Windows' GPU performance counters.
# Usage: powershell -File tools/measure.ps1 [-Seconds 20] [-Ids 1234,5678]
# -Ids picks the processes when more than one Tidepool runs (e.g. a test
# instance beside the everyday one); otherwise the first of each name.
param([int]$Seconds = 20, [string[]]$Names = @("tidepool-engine", "tidepool"), [int[]]$Ids = @())

Add-Type @"
using System; using System.Runtime.InteropServices;
public class Cyc { [DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr h, out ulong c); }
"@
$mhz = (Get-CimInstance Win32_Processor | Select-Object -First 1).MaxClockSpeed
function Get-Cycles($p) { $c = [uint64]0; [Cyc]::QueryProcessCycleTime($p.Handle, [ref]$c) | Out-Null; return $c }
$cores = [Environment]::ProcessorCount
$names = $Names
$procs = @{}
if ($Ids.Count -gt 0) {
    foreach ($id in $Ids) {
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($p) { $procs["$($p.ProcessName) ($id)"] = $p }
    }
} else {
    foreach ($n in $names) {
        $p = Get-Process $n -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($p) { $procs[$n] = $p }
    }
}
if ($procs.Count -eq 0) { throw "no Tidepool processes running" }

$cpu0 = @{}
foreach ($n in $procs.Keys) { $cpu0[$n] = $procs[$n].TotalProcessorTime.TotalMilliseconds }
$cyc0 = @{}
foreach ($n in $procs.Keys) { $cyc0[$n] = Get-Cycles $procs[$n] }
$t0 = Get-Date

# GPU: sample the per-process 3D engine counters once a second.
$gpu = @{}
foreach ($n in $procs.Keys) { $gpu[$n] = New-Object System.Collections.Generic.List[double] }
for ($i = 0; $i -lt $Seconds; $i++) {
    try {
        $samples = (Get-Counter '\GPU Engine(*engtype_3D)\Utilization Percentage' -ErrorAction Stop).CounterSamples
        foreach ($n in $procs.Keys) {
            $id = $procs[$n].Id
            $sum = ($samples | Where-Object { $_.InstanceName -like "pid_${id}_*" } | Measure-Object -Property CookedValue -Sum).Sum
            if ($null -eq $sum) { $sum = 0 }
            $gpu[$n].Add($sum)
        }
    } catch { Start-Sleep -Seconds 1 }
}
$elapsed = ((Get-Date) - $t0).TotalMilliseconds

foreach ($n in $procs.Keys) {
    $p = Get-Process -Id $procs[$n].Id
    $cpuMs = $p.TotalProcessorTime.TotalMilliseconds - $cpu0[$n]
    $oneCore = 100.0 * $cpuMs / $elapsed
    $cyc = (Get-Cycles $procs[$n]) - $cyc0[$n]
    $cycCore = 100.0 * $cyc / ($elapsed / 1000.0 * $mhz * 1e6)
    $gpuAvg = if ($gpu[$n].Count -gt 0) { ($gpu[$n] | Measure-Object -Average).Average } else { [double]::NaN }
    "{0,-24} CPU (cycles) {7,6:N3}% total ({8,5:N2}% of one core) [tick-based: {2,5:N2}% of one core]  RAM {3,6:N1} MB working set, {4,6:N1} MB private  GPU 3D {5,5:N2}%  threads {6}" -f `
        $n, ($oneCore / $cores), $oneCore, ($p.WorkingSet64 / 1MB), ($p.PrivateMemorySize64 / 1MB), $gpuAvg, $p.Threads.Count, ($cycCore / $cores), $cycCore
}
"(window: {0:N1} s, {1} logical cores; cycle % uses the {2} MHz base clock, so it slightly overstates time at boost clocks)" -f ($elapsed / 1000), $cores, $mhz
