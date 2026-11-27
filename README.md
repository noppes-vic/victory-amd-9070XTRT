# VIctory AMD 9070XT RT

A fork of [eikkapine/victory-amd](https://github.com/eikkapine/victory-amd)
(itself a fork of [VIctory](https://github.com/Marvisak/VIctory), a
compatibility layer that runs Xbox Series titles natively on Windows from files
you supply yourself), focused on **getting the title's own ray tracing right on
an AMD Radeon RX 9070 XT (RDNA4)**, without adding run-time overhead. Everything
victory-amd does is kept; this fork adds fixes on top and the tools used to
find them.

**For agents and contributors**: start with [AGENTS.md](AGENTS.md): what is
fixed and proven, what is open, how to measure, and the pitfalls.

**This repository contains no game content of any kind**: no executables,
assets, shaders, or data from any title, and no instructions for obtaining
them. You need your own legally obtained copy of a title. See
[docs/asset-policy.md](docs/asset-policy.md). Diagnostic dumps and logs made
with this fork are game-derived and stay in the game folder, never here.

## Status (2026-11-28)

Tested on one PC: RX 9070 XT (driver 32.0.32029.2010), Ryzen 7 5800X3D,
64 GB RAM, Windows 11, Series X profile, 4K output with FSR 4 Performance.

| | |
|---|---|
| Ray tracing off (`launch.cmd nort`) | clean picture, about 22 fps in the first rooms |
| Ray tracing on (`launch.cmd`) | about 11-12 fps; rooms without windows look right; near windows bright speckle and flares remain, worse or better from run to run |
| Memory | about 38 GB private memory and 12 GB of VRAM with ray tracing on |

**What is still wrong with ray tracing** (details and evidence in
[docs/rt-9070xt.md](docs/rt-9070xt.md)): rays that leave a room follow bad
pointers (150-300 pages a frame that are not the title's memory), read zeros or
box bounds as child pointers, and the NaNs and infinities that follow become
the speckle and flares. The static world's structures are healthy; the
structures the title rebuilds every frame are partly overwritten. One cause of
that is fixed (the size slots below, overlap 19.6 % -> 7.3 % of nodes); at
least one more source is not found yet.

## What this fork changes (over victory-amd)

Ray tracing and shaders:

- **Division fix** (from [LibsMQG/hle-d3d12-7900xtx](https://github.com/LibsMQG/hle-d3d12-7900xtx)):
  `v_div_fixup_f32` gave +-infinity instead of 0 for `0 / x` and `x / inf`;
  GPU test cases added.
- **NaN guard** on pixel shaders' colour outputs (`VICTORY_NAN_GUARD`, on;
  from LibsMQG): one bad pixel no longer stays in the title's history.
- **AMD compiler crash on 42 ray-tracing programs** (from LibsMQG d319e9b):
  `annotateHandle` is no longer shared across blocks, which crashed
  `amdxc64.dll` on the `CS_RaytracingResolve` programs of 41 character
  materials and on `bvh_skinning:CSComputeSkinningTreeAnimVelocity`. Rays
  that hit people were never shaded and characters never entered the
  ray-tracing geometry. Translator version 4.
- **Ray-tracing memory found missing**: the lifetime cap of 2,048 pages
  (128 MB) was reached in the first seconds of every run; it is now a pool
  (`VICTORY_MEMORY_FAULT_MB`, 512 MB) whose oldest pages are given back.
  Such pages are read-only to shaders, so the card never holds the only copy.
- **Shader cache key**: `VICTORY_RDNA_FLOAT`, `VICTORY_RDNA_FLOAT_COMPUTE`
  and `VICTORY_HOST_RDNA` change translations and are now part of the key.
- **Compaction size slots** (`VICTORY_BVH_SIZES_KEEP`, on): the slots the
  builder's size program writes are no longer refreshed from title memory
  before each size request. The title never touches them on the processor
  (hardware watchpoints, a whole run); the refresh put old answers back over
  newer ones the card held, and structures were copied over their neighbours.
- **`VICTORY_RDNA_FLOAT_COMPUTE`**: the AMD float shortcuts (legacy multiply,
  max/min, med3, fract) for compute programs alone, to test them against the
  exact console behaviour (`launch.cmd exact`).

Memory and pipelines (from [VIctory-BigCheese](https://github.com/computermakemegta6/VIctory-BigCheese)):

- `VICTORY_WINDOW_CARD_PERCENT`: how full the card may get before buffers the
  CPU fills stay in PC memory (80 unless set). Windows in card memory the CPU
  maps stay a minute instead of being made again.
- `VICTORY_SKIP_PIPELINES` works in every build, not only diagnostics
  (`f16876929fa64f9f` crashes AMD's compiler leaving the prison in BigCheese's
  tests).

Tools:

- `victory warm` takes `VICTORY_WARM_KEYS=<file>` to retry chosen pipelines
  (those the driver's compiler crashed on) in processes of their own.
- Diagnostics: counters of ray-tracing pages found missing and why they were
  refused (in the log's "title memory by address" line); the trace of the
  structure builder's size requests says when each request was submitted; a
  **slot watch** (diagnostics build, `VICTORY_BVH_TRACE=1`): hardware
  watchpoints on the size slots on every thread, logging every read and write
  with the value, the frame, whose code and its call path.
- [scripts/rt-analysis/](scripts/rt-analysis/): offline tools for the logs,
  light recordings and memory dumps (structure walker, size-request timeline,
  slot-watch call paths with symbols, crash-list decoder). See its
  [README](scripts/rt-analysis/README.md).
- [scripts/9070xt/](scripts/9070xt/): the test launcher (`launch.cmd`) with a
  run summary, and `dump-now.cmd` for memory dumps. See its
  [README](scripts/9070xt/README.md).

## Build and run

Requirements: Windows 10/11 x64, an AVX2 CPU, a Direct3D 12 GPU with shader
model 6.6 and mesh shaders (tested: RX 9070 XT), 32 GB RAM (64 GB with ray
tracing), the Rust toolchain pinned in `rust-toolchain.toml`, and the MSVC
build tools. This fork has no release zips: build it.

```
cargo build --release --locked -p victory
cargo build --profile diag -p victory --features diagnostics   # for trace/dump runs
```

Then set up the game folder as [scripts/9070xt/README.md](scripts/9070xt/README.md)
describes (`victory.exe` in a `victory-amd` subfolder, AMD's FidelityFX SDK
DLLs from a victory-amd release in `fidelityfx-sdk`, the launcher beside the
title's executable), translate the shaders once and start `launch.cmd`.

The original installer ([installer/](installer/), victory-amd's `INSTALL.bat`
and `setup.ps1`) still works with a build of this fork placed in its payload
layout; its launchers do not have the ray-tracing switches.

## Credits

- [eikkapine/victory-amd](https://github.com/eikkapine/victory-amd) (the base of this fork)
- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) (original project)
- [LibsMQG/hle-d3d12-7900xtx](https://github.com/LibsMQG/hle-d3d12-7900xtx) (division fix, NaN guard, `annotateHandle` fix)
- [computermakemegta6/VIctory-BigCheese](https://github.com/computermakemegta6/VIctory-BigCheese) (card share of windows, skipped pipelines in every build)
- [DexNom/VIctory](https://github.com/DexNom/VIctory)
- [avatarmanz/VIctory-7900XTX](https://github.com/avatarmanz/VIctory-7900XTX)
- [Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)
- [fxceless/victory-fork](https://github.com/fxceless/victory-fork)

## License

GPL-3.0, see [LICENSE](LICENSE). AMD's FidelityFX SDK DLLs are AMD's,
redistributed by victory-amd's releases under
[AMD's license](third_party/AMD-FidelityFX-SDK-LICENSE.md); this repository
does not contain them. This project is not affiliated with or endorsed by
Microsoft, AMD, or any game publisher. All trademarks belong to their owners.
