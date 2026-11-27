# AGENTS.md

Guide for coding agents (and people) working on this fork. Read this first,
then [docs/rt-9070xt.md](docs/rt-9070xt.md) for the evidence behind each item.

## What this repository is

VIctory runs an Xbox Series title natively on Windows: the title's x86-64 code
runs in our process; we supply the platform (`victory-hle`), the Direct3D 12
back end (`victory-gpu`) and a recompiler of the console's GPU code to DXIL
(`victory-shader`). This fork is eikkapine/victory-amd plus work on the
title's **own ray tracing** on an AMD RX 9070 XT (RDNA4). The goal is a correct
picture with ray tracing on, **without adding run-time overhead**.

## Rules

1. **No game content, ever** ([docs/asset-policy.md](docs/asset-policy.md)):
   no shaders, dumps, logs, screenshots or names of data in commits, including
   in test fixtures. Logs, dumps and extracted containers stay in the user's
   game folder or cache. `cargo xtask policy --staged` must pass (allowed file
   types, size, no binary or long hex/base64 runs).
2. **No personal paths or names** in code, docs or commits.
3. **Measure before and after.** Every fix here has a measurement; keep it so.
   Prefer a switch (`VICTORY_*`) for behaviour changes so they can be A/B
   tested, and say in its comment what was measured.
4. **Translator output changed => bump `TRANSLATOR_VERSION`**
   (`crates/victory-shader/src/lib.rs`). A new switch that changes translations
   must also be in the shader cache key (`crates/victory-gpu/src/shader_cache.rs`).
5. Diagnostics go behind `#[cfg(feature = "diagnostics")]` (the `diag` build)
   or an off-by-default switch; the release build must not pay for them.

## Map

| Path | What |
|---|---|
| `crates/victory-shader/src/emit/lower.rs` | instruction lowering to DXIL (float edge cases, NaN guard, `v_div_fixup_f32`) |
| `crates/victory-shader/src/emit/intersect.rs`, `src/bvh.rs` | the emulated ray/node test and its CPU reference |
| `crates/victory-shader/src/emit/bitcode/opt.rs` | clean-up passes (the `annotateHandle` rule) |
| `crates/victory-gpu/src/memory.rs` | title memory by address for ray-tracing shaders: arenas, the fault pool, the builder's size slots, the diagnostics trace and slot watch |
| `crates/victory-gpu/src/shader_cache.rs` | shader cache key |
| `crates/victory-gpu/src/pipeline/make.rs` | pipeline building, the compiler-crash guard and `warm-bad.txt` |
| `apps/victory/src/warm.rs` | `victory warm` (pipelines built ahead, `VICTORY_WARM_KEYS`) |
| `scripts/9070xt/` | the test launcher (`launch.cmd`), its run summary, `dump-now.cmd` |
| `scripts/rt-analysis/` | offline analysis of logs, light recordings, dumps; symbol resolution |
| `docs/rt-9070xt.md` | findings with evidence; `docs/fork-ray-tracing.md`: how ray tracing is emulated |

## Build and verify

```
cargo build --release --locked -p victory
cargo build --profile diag -p victory --features diagnostics
cargo test -p victory-shader --lib --locked -- --test-threads=1     # GPU tests run on the host card
cargo test -p victory-gpu --features diagnostics --lib --locked -- memory:: --test-threads=1
cargo clippy -p victory-shader -p victory-gpu --locked
cargo xtask policy --staged
```

The upstream code is not rustfmt-clean; do not reformat files you do not change.
Clippy has seven warnings that predate this fork's work.

## Fixes made here (each proven; see docs/rt-9070xt.md)

1. `v_div_fixup_f32` zero cases (`lower.rs`), GPU test. From LibsMQG.
2. NaN guard on colour exports (`VICTORY_NAN_GUARD`). From LibsMQG.
3. `annotateHandle` block-local (`opt.rs`): AMD's compiler crashed on 42
   ray-tracing pipelines (character `CS_RaytracingResolve`, BVH skinning).
   From LibsMQG d319e9b.
4. Fault pool for ray-tracing pages (`VICTORY_MEMORY_FAULT_MB`, `memory.rs`).
5. Size slots not refreshed from title memory (`VICTORY_BVH_SIZES_KEEP`,
   `memory.rs` `sizes_kept`): the title never reads them on the processor.
6. `VICTORY_RDNA_FLOAT*` / `VICTORY_HOST_RDNA` in the shader cache key;
   `VICTORY_RDNA_FLOAT_COMPUTE` for compute-only A/B tests.
7. From VIctory-BigCheese: `VICTORY_WINDOW_CARD_PERCENT`, mapped windows kept a
   minute, `VICTORY_SKIP_PIPELINES` in every build.

## How to measure (needs the user's own copy of the title)

The launcher (`scripts/9070xt/launch.cmd`, layout in its README) writes a log,
a per-frame CSV and a summary per run, and a line to `test-runs.csv`. Useful
summary lines: `RT refused` (bad pointers per frame by kind), `RT missing`,
`RT pool`, peak VRAM and RAM commit.

| Question | Run | Then |
|---|---|---|
| does a change help the picture? | `launch.cmd probe` before and after, same route | `light.py` on both `-light.csv`; screenshots |
| are the structures intact? | `launch.cmd trace dump`, `dump-now.cmd` in the scene | `walk_rt.py <dump>` |
| who touches the size slots, and from where? | `launch.cmd trace` | `watch_paths.py` + `resolve.ps1` |
| what do the size requests do over time? | `launch.cmd trace` | `trace_sizes.py` |
| which pipelines are on the crash list? | - | `bad_pipelines.py` |

Before judging a picture, the pipeline cache must be warm: `launch.cmd warm`
(or `trace warm` for the diagnostics build) after any translator change or new
executable; in the log, "being made" falls to 0.

## Open problem and next step

Rays leaving a room still follow 150-300 bad pointers a frame (below 4 GiB, or
never committed, often a float's bit pattern). The static structures are
healthy; the per-frame ones are partly overwritten, less since fix 5. The
memory dump cannot answer where the bad pointers enter: top levels and small
buffers held in title buffers' copies are not in it, and some instance records
do not decode with the known layout (see `walk_rt.py`'s caveat).

Next: record, with each page a shader finds missing (`memory.rs`
`take_faults`; the shader side is `Lower::memory` in `lower.rs`), which program
asked, to tell top-level walks from bottom-level walks and from the material
resolve. Keep the record small and only on a miss.

Also open: six graphics pipelines crash AMD's compiler during `victory warm`
(cascade shadows of skinned meshes, breakable glass edges, entity mask,
transmission); no run met them yet.

## Pitfalls

- A washed-out, white picture right after a translator change or with a new
  executable is usually **pipelines not built yet**, not a rendering bug.
- `victory warm` with many processes may report pipelines without a host
  pipeline after a translator change; in one process they are all made.
- `warm-bad.txt` is keyed by the title's shaders, not the translation: a fix
  does not unlist pipelines; retry them with `VICTORY_WARM_KEYS`.
- A `.bat` edited while it runs is read from the changed file; do not change
  the launcher during a run.
- Symbols: resolve offsets against the exact build, with its PDB beside it
  under its own name.
