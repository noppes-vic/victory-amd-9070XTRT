# Summarises one test run of launch.bat: ray tracing / FSR status from the log,
# frame times from the per-frame CSV, and appends a line to test-runs.csv.
param([string]$Log, [string]$Csv, [string]$Mode, [int]$Code = 0)

function Has([string]$pattern) { [bool](Select-String -LiteralPath $Log -Pattern $pattern -SimpleMatch -Quiet -ErrorAction SilentlyContinue) }

Write-Host "=== Run summary ($Mode) ===" -ForegroundColor Cyan
if (-not (Test-Path -LiteralPath $Log)) { Write-Host "No log written: $Log" -ForegroundColor Red; exit }

# Ray tracing
$rt = "off (not requested)"
if (Has "structure builder runs: all of its programs") { $rt = "ON - builder running" }
elseif (Has "structure builder stays off") { $rt = "FAILED - a builder pipeline did not compile; ambient stand-in used" }
elseif ($Mode -notlike "nort*") { $rt = "requested, but the title never reached the builder (did the world load?)" }
$rtColor = if ($rt -like "ON*") { "Green" } elseif ($rt -like "off*") { "Gray" } else { "Yellow" }
Write-Host ("Ray tracing : " + $rt) -ForegroundColor $rtColor

# FSR / frame generation
$fsr = Select-String -LiteralPath $Log -Pattern "FidelityFX" -SimpleMatch | Select-Object -First 3
if ($fsr) { $fsr | ForEach-Object { Write-Host ("FidelityFX  : " + ($_.Line -replace "\x1b\[[0-9;]*m", "").Trim()) } } else { Write-Host "FidelityFX  : no FidelityFX lines in the log" -ForegroundColor Yellow }

# Compiler crashes caught by the guard
$crashes = @(Select-String -LiteralPath $Log -Pattern "compiler crashed making a pipeline" -SimpleMatch).Count
if ($crashes) { Write-Host "Driver compiler crashes caught: $crashes (those pipelines go to warm-bad.txt)" -ForegroundColor Yellow }

# Ray-tracing data pages: placed after shaders found them missing, and still missing per frame
$plain = (Get-Content -LiteralPath $Log -Raw) -replace "\x1b\[[0-9;]*m", ""
$made = [regex]::Matches($plain, 'faults in all (\d+)') | Select-Object -Last 1
$miss = @([regex]::Matches($plain, '([0-9.]+) pages that had no copy') | ForEach-Object { [double]$_.Groups[1].Value })
if ($made) {
    $avgMiss = if ($miss.Count) { [math]::Round(($miss | Measure-Object -Average).Average, 1) } else { 0 }
    Write-Host ("RT pages    : {0} placed after faults in all; avg {1} pages/frame still missing" -f $made.Groups[1].Value, $avgMiss)
    $pools = [regex]::Matches($plain, 'fault pool (\d+) pages \((\d+) MB\), ([0-9.]+) given back, (\d+) frames without room')
    if ($pools.Count) {
        $last = $pools[$pools.Count - 1]
        $back = [math]::Round((($pools | ForEach-Object { [double]$_.Groups[3].Value }) | Measure-Object -Average).Average, 1)
        $noRoom = ($pools | ForEach-Object { [int]$_.Groups[4].Value } | Measure-Object -Sum).Sum
        $room = if ($noRoom -gt 0) { " - POOL TOO SMALL in $noRoom frames" } else { "" }
        Write-Host ("RT pool     : {0} MB in use at the end; avg {1} pages/frame given back{2}" -f $last.Groups[2].Value, $back, $room)
    }
    # Why pages found missing were not taken: averaged over the run's reports
    $why = [regex]::Matches($plain, 'found missing per frame: ([0-9.]+) taken, ([0-9.]+) in an arena already \(came ([0-9.]+) frames before\), ([0-9.]+) in a buffer copy, ([0-9.]+) refused, ([0-9.]+) left for later')
    if ($why.Count) {
        $avg = { param($g) [math]::Round((($why | ForEach-Object { [double]$_.Groups[$g].Value }) | Measure-Object -Average).Average, 1) }
        Write-Host ("RT missing  : per frame {0} taken, {1} already placed ({2} frames earlier), {3} in buffer copies, {4} refused, {5} left for later" -f (& $avg 1), (& $avg 2), (& $avg 3), (& $avg 4), (& $avg 5), (& $avg 6))
    }
    # Why refused pages were refused (the full log line also has sample addresses)
    $turn = [regex]::Matches($plain, 'turned down per frame: ([0-9.]+) nothing committed .*?, ([0-9.]+) partly committed .*?, ([0-9.]+) committed but not watched .*?, ([0-9.]+) below 4 GiB')
    if ($turn.Count) {
        $avgT = { param($g) [math]::Round((($turn | ForEach-Object { [double]$_.Groups[$g].Value }) | Measure-Object -Average).Average, 1) }
        Write-Host ("RT refused  : per frame {0} nothing committed, {1} partly committed, {2} committed but not watched, {3} below 4 GB" -f (& $avgT 1), (& $avgT 2), (& $avgT 3), (& $avgT 4))
    }
}
$bar = [regex]::Match($plain, 'card memory the CPU maps supported=(true|false)')
if ($bar.Success) {
    if ($bar.Groups[1].Value -eq 'true') { Write-Host "BAR memory  : available (Resizable BAR on)" -ForegroundColor Green }
    else { Write-Host "BAR memory  : NOT available - turn on Resizable BAR / Smart Access Memory in the BIOS" -ForegroundColor Yellow }
}
$total = [regex]::Matches($plain, 'title memory by address: (\d+) pages \((\d+) MB\)') | Select-Object -Last 1
if ($total) { Write-Host ("RT memory   : {0} MB held in all (RAM, and as much on the card)" -f $total.Groups[2].Value) }

# Frame times (world frames only: rows after the first 60 s skip boot/menus/loading)
$fps = ""; $p50 = ""; $p99 = ""; $gpu = ""; $vram = ""; $commit = ""; $frames = 0
if (Test-Path -LiteralPath $Csv) {
    $rows = @(Import-Csv -LiteralPath $Csv)
    $world = @($rows | Where-Object { [double]$_.elapsed_s -ge 60 -and [double]$_.frame_ms -gt 0 })
    if ($world.Count -lt 30) { $world = @($rows | Where-Object { [double]$_.frame_ms -gt 0 }) }
    $frames = $world.Count
    if ($frames -gt 0) {
        $ms = @($world | ForEach-Object { [double]$_.frame_ms } | Sort-Object)
        $avg = ($ms | Measure-Object -Average).Average
        $fps = [math]::Round(1000 / $avg, 1)
        $p50 = [math]::Round($ms[[int][math]::Floor(($frames - 1) * 0.50)], 1)
        $p99 = [math]::Round($ms[[int][math]::Floor(($frames - 1) * 0.99)], 1)
        $gpu = [math]::Round((($world | ForEach-Object { [double]$_.gpu_ms }) | Measure-Object -Average).Average, 1)
        $vram = (($world | ForEach-Object { [double]$_.vram_local_mb }) | Measure-Object -Maximum).Maximum
        $commit = [math]::Round(((($world | ForEach-Object { [double]$_.commit_mb }) | Measure-Object -Maximum).Maximum) / 1024, 1)
        Write-Host ("Frames      : {0} (after 60 s)   avg {1} fps   median {2} ms   1% worst {3} ms" -f $frames, $fps, $p50, $p99)
        Write-Host ("GPU         : avg {0} ms/frame   peak VRAM {1} MB   peak RAM commit {2} GB" -f $gpu, $vram, $commit)
    }
} else { Write-Host "No frame CSV (the run ended before the first frame?)" -ForegroundColor Yellow }

if ($Code -ne 0) {
    Write-Host "victory.exe exited with code $Code. Last log lines:" -ForegroundColor Red
    Get-Content -LiteralPath $Log -Tail 20
    $cl = Join-Path $env:LOCALAPPDATA "victory\data"
    Write-Host "Crash reports, if any: crashes.log under $cl"
}

# One line per run for comparing several
$table = Join-Path (Split-Path -Parent $Log) "test-runs.csv"
[pscustomobject]@{
    run = [IO.Path]::GetFileNameWithoutExtension($Log); mode = $Mode; exit = $Code; ray_tracing = $rt
    frames = $frames; avg_fps = $fps; median_ms = $p50; worst1pct_ms = $p99; gpu_ms = $gpu; peak_vram_mb = $vram; peak_commit_gb = $commit
} | Export-Csv -LiteralPath $table -Append -NoTypeInformation
Write-Host "Added to _victory-logs\test-runs.csv"
