# Test launcher for an RX 9070 XT

`launch.cmd` starts the title with victory-amd's RDNA4 settings plus this
fork's ray-tracing switches, writes one log and one per-frame CSV per run, and
prints a summary at the end (ray tracing on or not, FSR, frame times, VRAM and
RAM, the ray-tracing memory counters). Each run adds a line to
`_victory-logs\test-runs.csv`, so runs can be compared.

## Layout

Put these next to the title's executable (`game_scarlett_master.exe`):

```
<game folder>\
  launch.cmd                 this folder's launch.cmd
  dump-now.cmd               this folder's dump-now.cmd (diagnostic dumps only)
  victory-amd\
    victory.exe              target\release\victory.exe
    victory-diag.exe         target\diag\victory.exe (trace and dump runs only)
    launch-summary.ps1       this folder's launch-summary.ps1
  fidelityfx-sdk\            AMD's FidelityFX SDK DLLs (from a victory-amd release zip)
  _victory-logs\             made by the launcher: logs, CSVs, dumps
```

Translate the shaders once (and after a translator change):

```
victory-amd\victory.exe shaders shaders.rpf game_scarlett_master.exe
```

A build copied in as `victory-amd\victory.next.exe` while the game runs is put
in place, and the shaders translated again, at the next start.

## Options (combine them: `launch.cmd fg quality`)

| | |
|---|---|
| *(none)* | ray tracing, FSR 4 Performance |
| `fg` | FSR 4 frame generation |
| `quality` | FSR 4 Quality |
| `nort` | ray tracing off |
| `seriess` | the Series S profile (about 7.6 GB for the title instead of 13.5) |
| `bar` | buffers the CPU fills in card memory (needs Resizable BAR on) |
| `exact` | the AMD float shortcuts off in compute programs (`VICTORY_RDNA_FLOAT_COMPUTE=0`) |
| `probe` | the title's exposure and light, a line a frame (`...-light.csv`) |
| `trace` | the diagnostics build with the structure builder's trace |
| `trace dump` | as `trace`; `dump-now.cmd` then writes the ray-tracing memory to `_victory-logs\dump` |
| `warm` / `trace warm` | build the driver's pipelines earlier runs used, for `victory.exe` / `victory-diag.exe` |

Runs with a changed translation (`exact`) or a new executable (`trace`) need
their pipelines built first (`warm`, or a run or two), or passes are missing
and the picture is washed out until the driver has built them.

`trace` runs also log the size-slot watch (hardware watchpoints on the
structure builder's size slots). The logs, light recordings and dumps are read
by the tools in [../rt-analysis](../rt-analysis/README.md).
