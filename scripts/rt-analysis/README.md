# Ray-tracing analysis tools

Offline scripts used to find what is in [docs/rt-9070xt.md](../../docs/rt-9070xt.md).
Python 3 (standard library only) and Windows PowerShell. Each script prints its
usage when run without arguments; the details are in each file's header.

Everything these scripts read or write (run logs, light recordings, memory
dumps, shader containers, `shader-info` listings) is derived from your copy of
the title. Keep it outside the repository ([docs/asset-policy.md](../../docs/asset-policy.md)).

| Script | Input | What it tells |
|---|---|---|
| `walk_rt.py` | a memory dump (`launch.cmd trace dump`, then `dump-now.cmd`) | per top-level structure: its instances' bottom levels, static or per-frame, walked node by node; how many pointers leave their structure |
| `dumpmem.py` | (library) | reads a dump: pages, arenas, `walked` / `built` / `packed` |
| `trace_sizes.py` | the log of a `trace` run | the builder's compacted-size requests: when submitted, when landed in title memory, what title memory held when copies were recorded |
| `watch_paths.py` + `resolve.ps1` | the log of a `trace` run, the build's `victory.exe` and PDB | who touched the size slots (title or layer code) and by which call path, with function names and source lines |
| `light.py` | `...-light.csv` of `probe` runs | exposure and luminance per run and per time window, to line up runs over the same route |
| `bad_pipelines.py` | the pipeline cache folder, a `shader-info -v` listing | the shaders of the pipelines on the crash list (`warm-bad.txt`) |
| `extract_shaders.py` | the pipeline cache folder, a `shader-info -v` listing, a name pattern | copies the containers runs used whose name matches, for `shader-info --disasm` or `translate --validate --pipelines --list` |

The pipeline cache folder is `<cache dir>\pipelines`
(`%LOCALAPPDATA%\victory\cache\pipelines` unless `VICTORY_CACHE_DIR` is set).
`known-*.bin` there are written by runs with `VICTORY_PIPELINE_BOOK=1`
(set by `launch.cmd`).

## Typical sequences

The size-slot watch (diagnostics build, `launch.cmd trace`):

```
python watch_paths.py <run>.log --offsets offsets.txt
powershell -ExecutionPolicy Bypass -File resolve.ps1 -Exe <repo>\target\diag\victory.exe -OffsFile offsets.txt -Out symbols.txt
python watch_paths.py <run>.log --symbols symbols.txt
```

Resolve against the exact build that made the log: rebuilding changes the
offsets. `resolve.ps1` finds the PDB beside the executable by its own name
(`victory.pdb`), so a renamed copy of the executable resolves nothing.

The structures in a dump:

```
python walk_rt.py <game folder>\_victory-logs\dump
```

Instructions the lighting programs use (to look for float edge cases):

```
victory.exe shader-info -v <game>\shaders.rpf <game>\<title exe> > shader-info.txt
python extract_shaders.py <pipeline cache> shader-info.txt "Raytrac|ScreenProbe|TemporalResolve" <out>
victory.exe shader-info --disasm <out> > disasm.txt
```
